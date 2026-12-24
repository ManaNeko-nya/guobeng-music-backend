//! 进程内指标：定时写入 `data/metrics.json`，**不提供任何 HTTP 接口**。
//!
//! 指标包含请求量、状态码分布、延迟直方图、数据库连接池、存储占用、上传量与密码哈希耗时，
//! 属于运维内部数据；按产品要求只能通过本地文件读取，不对外公开。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::state::AppState;

/// 延迟直方图分桶上界（毫秒）；超过最后一个桶计入 overflow。
const LATENCY_BUCKET_MS: [u64; 12] = [1, 5, 10, 25, 50, 100, 250, 500, 1000, 2500, 5000, 10000];

pub struct Metrics {
    started: Instant,
    started_at: String,
    requests_total: AtomicU64,
    /// 下标 0..5 分别对应 1xx..5xx（0 一般不用，6 为异常状态码）。
    status_classes: [AtomicU64; 7],
    latency_buckets: [AtomicU64; 12],
    latency_overflow: AtomicU64,
    latency_sum_us: AtomicU64,
    uploads_total: AtomicU64,
    upload_bytes_total: AtomicU64,
    password_ops_total: AtomicU64,
    password_ops_sum_us: AtomicU64,
}

impl Default for Metrics {
    fn default() -> Self {
        Self::new()
    }
}

impl Metrics {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
            started_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            requests_total: AtomicU64::new(0),
            status_classes: std::array::from_fn(|_| AtomicU64::new(0)),
            latency_buckets: std::array::from_fn(|_| AtomicU64::new(0)),
            latency_overflow: AtomicU64::new(0),
            latency_sum_us: AtomicU64::new(0),
            uploads_total: AtomicU64::new(0),
            upload_bytes_total: AtomicU64::new(0),
            password_ops_total: AtomicU64::new(0),
            password_ops_sum_us: AtomicU64::new(0),
        }
    }

    pub fn record_request(&self, status: u16, elapsed: Duration) {
        self.requests_total.fetch_add(1, Ordering::Relaxed);
        let class = (status / 100) as usize;
        if class < self.status_classes.len() {
            self.status_classes[class].fetch_add(1, Ordering::Relaxed);
        }
        let ms = elapsed.as_millis() as u64;
        let mut matched = false;
        for (index, upper) in LATENCY_BUCKET_MS.iter().enumerate() {
            if ms <= *upper {
                self.latency_buckets[index].fetch_add(1, Ordering::Relaxed);
                matched = true;
                break;
            }
        }
        if !matched {
            self.latency_overflow.fetch_add(1, Ordering::Relaxed);
        }
        self.latency_sum_us
            .fetch_add(elapsed.as_micros().min(u64::MAX as u128) as u64, Ordering::Relaxed);
    }

    pub fn record_upload(&self, bytes: u64) {
        self.uploads_total.fetch_add(1, Ordering::Relaxed);
        self.upload_bytes_total.fetch_add(bytes, Ordering::Relaxed);
    }

    pub fn record_password_op(&self, elapsed: Duration) {
        self.password_ops_total.fetch_add(1, Ordering::Relaxed);
        self.password_ops_sum_us
            .fetch_add(elapsed.as_micros().min(u64::MAX as u128) as u64, Ordering::Relaxed);
    }

    fn snapshot(&self) -> Value {
        let requests_total = self.requests_total.load(Ordering::Relaxed);
        let latency_sum_us = self.latency_sum_us.load(Ordering::Relaxed);

        let mut status_classes = serde_json::Map::new();
        for (index, name) in ["1xx", "2xx", "3xx", "4xx", "5xx", "6xx"].iter().enumerate() {
            status_classes.insert(
                (*name).to_string(),
                Value::from(self.status_classes[index + 1].load(Ordering::Relaxed)),
            );
        }

        let mut buckets = serde_json::Map::new();
        let mut cumulative = 0u64;
        for (index, upper) in LATENCY_BUCKET_MS.iter().enumerate() {
            cumulative += self.latency_buckets[index].load(Ordering::Relaxed);
            buckets.insert(format!("le_{upper}ms"), Value::from(cumulative));
        }
        let overflow = self.latency_overflow.load(Ordering::Relaxed);
        buckets.insert("le_inf".to_string(), Value::from(cumulative + overflow));

        let password_ops = self.password_ops_total.load(Ordering::Relaxed);
        let password_avg_ms = if password_ops > 0 {
            let sum_us = self.password_ops_sum_us.load(Ordering::Relaxed);
            (sum_us as f64 / password_ops as f64) / 1000.0
        } else {
            0.0
        };

        json!({
            "timestamp": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "version": crate::settings::API_VERSION,
            "api_version": crate::settings::API_VERSION_TAG,
            "started_at": self.started_at,
            "uptime_seconds": self.started.elapsed().as_secs(),
            "requests": {
                "total": requests_total,
                "status_classes": status_classes,
                "latency_ms": {
                    "buckets": buckets,
                    "sum": latency_sum_us as f64 / 1000.0,
                    "count": requests_total,
                },
            },
            "uploads": {
                "total": self.uploads_total.load(Ordering::Relaxed),
                "bytes": self.upload_bytes_total.load(Ordering::Relaxed),
            },
            "password_ops": {
                "total": password_ops,
                "avg_ms": password_avg_ms,
            },
        })
    }
}

/// 写出一次 metrics.json；额外采集数据库连接池与磁盘信息。
pub async fn write_metrics(state: &AppState) -> Result<(), String> {
    let mut value = state.metrics.snapshot();

    let media_dir = state.settings.media_dir.clone();
    let data_dir = state.settings.data_dir.clone();
    let storage = tokio::task::spawn_blocking(move || {
        let media_bytes = crate::fileutil::dir_size(&media_dir).ok();
        let disk_available_bytes = crate::fileutil::available_space(&data_dir);
        (media_bytes, disk_available_bytes)
    })
    .await
    .map_err(|err| format!("采集存储指标失败：{err}"))?;

    if let Some(object) = value.as_object_mut() {
        object.insert(
            "db".to_string(),
            json!({
                "pool_size": state.db.size(),
                "pool_idle": state.db.num_idle(),
                "pool_max": crate::db::MAX_CONNECTIONS,
            }),
        );
        object.insert(
            "storage".to_string(),
            json!({
                "media_bytes": storage.0,
                "media_quota_bytes": quota_bytes(state.settings.media_quota_mb),
                "disk_available_bytes": storage.1,
                "disk_min_free_bytes": quota_bytes(state.settings.disk_min_free_mb),
            }),
        );
        let flags = state.runtime.get();
        object.insert(
            "runtime".to_string(),
            json!({
                "allow_guest": flags.allow_guest,
                "allow_registration": flags.allow_registration,
            }),
        );
    }

    let text = serde_json::to_string_pretty(&value).map_err(|err| format!("序列化指标失败：{err}"))?;
    let path = state.settings.data_dir.join("metrics.json");
    tokio::fs::write(&path, text + "\n")
        .await
        .map_err(|err| format!("写入指标文件失败 {}：{err}", path.display()))?;
    Ok(())
}

fn quota_bytes(mb: u64) -> Option<u64> {
    if mb == 0 {
        None
    } else {
        Some(mb.saturating_mul(1024 * 1024))
    }
}

/// 启动后台指标写入任务；间隔为 0 时不启动。
pub fn spawn_writer(state: AppState) {
    let interval = state.settings.metrics_interval_seconds;
    if interval == 0 {
        tracing::info!("metrics_interval_seconds=0，已关闭 metrics.json 定时输出");
        return;
    }
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(interval));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            if let Err(err) = write_metrics(&state).await {
                tracing::warn!("{err}");
            }
        }
    });
}
