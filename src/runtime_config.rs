//! 运行时可编辑的业务开关（config.json）。
//!
//! 启动后台任务每 1s 读取配置文件并比较内容哈希，内容变化后重新解析；
//! 请求路径只读内存缓存，不做文件 IO。用内容哈希而不是 mtime，避免文件系统
//! 时间戳精度过粗时同一刻度内的修改被静默吞掉。

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::Duration,
};

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

const REFRESH_INTERVAL: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy)]
pub struct Flags {
    pub allow_registration: bool,
    /// 关闭后除登录/注册/刷新以及公开探活 `/health`、`/healthz` 外，所有请求（含媒体与未知路径）都要求令牌。
    pub allow_guest: bool,
}

impl Default for Flags {
    fn default() -> Self {
        Self {
            allow_registration: true,
            allow_guest: true,
        }
    }
}

pub struct RuntimeConfig {
    path: PathBuf,
    cache: RwLock<Cache>,
}

#[derive(Default)]
struct Cache {
    fingerprint: Option<[u8; 32]>,
    flags: Flags,
    saw_error: bool,
}

impl RuntimeConfig {
    pub fn new(path: PathBuf) -> Self {
        let mut cache = Cache::default();
        match read_config(&path) {
            Ok((fingerprint, flags)) => {
                cache.fingerprint = Some(fingerprint);
                cache.flags = flags;
            }
            Err(err) => {
                tracing::error!("{err}");
                cache.saw_error = true;
            }
        }
        Self { path, cache: RwLock::new(cache) }
    }

    /// 请求热路径只读内存，无任何文件系统调用。
    pub fn get(&self) -> Flags {
        self.cache.read().map(|cache| cache.flags).unwrap_or_default()
    }

    /// 启动后台轮询任务；调用方需持有 Arc 以让任务持续运行。
    pub fn start_watch(self: &Arc<Self>) {
        let runtime = Arc::clone(self);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(REFRESH_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                runtime.refresh().await;
            }
        });
    }

    async fn refresh(&self) {
        let path = self.path.clone();
        let result = tokio::task::spawn_blocking(move || read_config(&path)).await;
        let (fingerprint, flags) = match result {
            Ok(Ok(value)) => value,
            Ok(Err(err)) => {
                let Ok(mut cache) = self.cache.write() else { return };
                if !cache.saw_error {
                    cache.saw_error = true;
                    tracing::error!("{err}");
                }
                return;
            }
            Err(err) => {
                let Ok(mut cache) = self.cache.write() else { return };
                if !cache.saw_error {
                    cache.saw_error = true;
                    tracing::error!("配置文件读取任务异常：{err}");
                }
                return;
            }
        };
        if let Ok(cache) = self.cache.read() {
            if cache.fingerprint == Some(fingerprint) && !cache.saw_error {
                return;
            }
        }
        if let Ok(mut cache) = self.cache.write() {
            cache.fingerprint = Some(fingerprint);
            cache.flags = flags;
            cache.saw_error = false;
        }
    }
}

/// 读取配置文件、计算内容哈希并解析业务开关；IO 失败返回 Err（保留上一次有效值）。
fn read_config(path: &Path) -> Result<([u8; 32], Flags), String> {
    let bytes = fs::read(path)
        .map_err(|err| format!("配置文件读取失败 {}：{err}", path.display()))?;
    let digest = Sha256::digest(&bytes);
    let mut fingerprint = [0u8; 32];
    fingerprint.copy_from_slice(&digest);
    let map = match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(map)) => map,
        Ok(_) => {
            tracing::error!("配置文件顶层必须是对象，已退回默认值：{}", path.display());
            Map::new()
        }
        Err(err) => {
            tracing::error!("配置文件解析失败，已退回默认值：{}：{err}", path.display());
            Map::new()
        }
    };
    Ok((fingerprint, parse_flags(&map)))
}

fn parse_flags(map: &Map<String, Value>) -> Flags {
    let mut flags = Flags::default();
    for (key, target) in [
        ("allow_registration", &mut flags.allow_registration),
        ("allow_guest", &mut flags.allow_guest),
    ] {
        match map.get(key) {
            Some(Value::Bool(value)) => *target = *value,
            Some(Value::Null) | None => {}
            Some(other) => tracing::error!("配置项 {key} 必须是 true/false，已忽略：{other}"),
        }
    }
    flags
}
