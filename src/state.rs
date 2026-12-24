//! 应用状态。

use std::sync::Arc;

use sqlx::sqlite::SqlitePool;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::error::{ApiResult, AppError};
use crate::runtime_config::RuntimeConfig;
use crate::security::{LoginRateLimiter, UploadThrottle};
use crate::settings::Settings;
use crate::view_dedup::ViewDedup;

#[derive(Clone)]
pub struct AppState {
    pub db: SqlitePool,
    pub settings: Arc<Settings>,
    pub runtime: Arc<RuntimeConfig>,
    pub limiter: Arc<LoginRateLimiter>,
    /// 按 IP 汇总的登录失败限流，防止轮换账号绕过单账号限制。
    pub ip_limiter: Arc<LoginRateLimiter>,
    /// 按 IP 的上传频率限制。
    pub upload_throttle: Arc<UploadThrottle>,
    /// 同时执行密码哈希（Argon2id / 旧 PBKDF2 校验）的任务上限，防止匿名并发哈希耗尽 CPU。
    pub password_slots: Arc<Semaphore>,
    /// 全局上传并发闸门，防止并发大文件上传打满磁盘与带宽。
    pub upload_slots: Arc<Semaphore>,
    pub view_dedup: Arc<ViewDedup>,
    /// 进程内指标（只写 data/metrics.json，不提供 HTTP 访问）。
    pub metrics: Arc<crate::metrics::Metrics>,
}

impl AppState {
    pub fn acquire_upload_slot(&self) -> ApiResult<OwnedSemaphorePermit> {
        self.upload_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| {
                AppError::unavailable("上传任务过多，请稍后重试")
                    .with_retry_after(2)
                    .with_error_code("upload_busy")
            })
    }

    /// 按 IP 记录上传尝试；超过每分钟配额返回 429。
    pub async fn check_upload_throttle(&self, ip: &str) -> ApiResult<()> {
        match self.upload_throttle.check(ip).await? {
            Some(seconds) => Err(AppError::rate_limited(format!(
                "上传过于频繁，请 {seconds} 秒后重试"
            ))
            .with_retry_after(seconds.max(1) as u64)
            .with_error_code("upload_rate_limited")),
            None => Ok(()),
        }
    }

    /// 上传前的磁盘水位与媒体目录配额检查；返回媒体目录剩余配额（字节），None 表示不限制。
    pub async fn upload_room(&self) -> ApiResult<Option<u64>> {
        let settings = &self.settings;
        if settings.disk_min_free_mb > 0 {
            let dir = settings.data_dir.clone();
            let available = tokio::task::spawn_blocking(move || crate::fileutil::available_space(&dir))
                .await
                .map_err(|err| {
                    tracing::error!("读取磁盘可用空间任务异常：{err}");
                    AppError::internal("服务器内部错误")
                })?;
            if let Some(free) = available {
                let min_free = settings.disk_min_free_mb.saturating_mul(1024 * 1024);
                if free < min_free {
                    tracing::warn!(
                        "磁盘可用空间低于水位：{} MB < {} MB，拒绝上传",
                        free / (1024 * 1024),
                        settings.disk_min_free_mb
                    );
                    return Err(AppError::new(
                        axum::http::StatusCode::INSUFFICIENT_STORAGE,
                        "磁盘可用空间不足，暂时无法上传",
                    )
                    .with_error_code("insufficient_storage"));
                }
            }
        }
        if settings.media_quota_mb == 0 {
            return Ok(None);
        }
        let dir = settings.media_dir.clone();
        let used = tokio::task::spawn_blocking(move || crate::fileutil::dir_size(&dir))
            .await
            .map_err(|err| {
                tracing::error!("统计媒体目录大小任务异常：{err}");
                AppError::internal("服务器内部错误")
            })?
            .map_err(|err| {
                tracing::error!("统计媒体目录大小失败：{err}");
                AppError::internal("服务器内部错误")
            })?;
        let quota = settings.media_quota_mb.saturating_mul(1024 * 1024);
        if used >= quota {
            tracing::warn!(
                "媒体目录已达配额：{} MB / {} MB，拒绝上传",
                used / (1024 * 1024),
                settings.media_quota_mb
            );
            return Err(AppError::new(
                axum::http::StatusCode::INSUFFICIENT_STORAGE,
                "媒体存储配额已用完，暂时无法上传",
            )
            .with_error_code("storage_quota_exceeded"));
        }
        Ok(Some(quota - used))
    }
}
