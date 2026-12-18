//! 运行时可编辑的业务开关（config.json）。
//!
//! 启动后台任务按文件 mtime 轮询，变化后重新读取；请求路径只读内存缓存，不做文件 IO。

use std::{
    fs,
    path::PathBuf,
    sync::{Arc, RwLock},
    time::{Duration, SystemTime},
};

use serde_json::Value;

use crate::settings::read_config_object;

const REFRESH_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy)]
pub struct Flags {
    pub allow_registration: bool,
    pub allow_user_audio_upload: bool,
    /// 关闭后除登录/注册/刷新外，所有请求（含媒体、/health、/docs）都要求令牌。
    pub allow_guest: bool,
}

impl Default for Flags {
    fn default() -> Self {
        Self {
            allow_registration: true,
            allow_user_audio_upload: true,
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
    mtime: Option<SystemTime>,
    flags: Flags,
    saw_error: bool,
}

impl RuntimeConfig {
    pub fn new(path: PathBuf) -> Self {
        let mut cache = Cache::default();
        match fs::metadata(&path).and_then(|meta| meta.modified()) {
            Ok(mtime) => {
                cache.mtime = Some(mtime);
                cache.flags = parse_flags(&read_config_object(&path));
            }
            Err(err) => {
                tracing::error!("配置文件状态读取失败 {}：{err}", path.display());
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
        let mtime = match tokio::fs::metadata(&self.path).await.and_then(|meta| meta.modified()) {
            Ok(mtime) => mtime,
            Err(err) => {
                let Ok(mut cache) = self.cache.write() else { return };
                if !cache.saw_error {
                    cache.saw_error = true;
                    tracing::error!("配置文件状态读取失败 {}：{err}", self.path.display());
                }
                return;
            }
        };
        if let Ok(cache) = self.cache.read() {
            if cache.mtime == Some(mtime) && !cache.saw_error {
                return;
            }
        }
        let path = self.path.clone();
        let flags = tokio::task::spawn_blocking(move || parse_flags(&read_config_object(&path)))
            .await
            .unwrap_or_default();
        if let Ok(mut cache) = self.cache.write() {
            cache.mtime = Some(mtime);
            cache.flags = flags;
            cache.saw_error = false;
        }
    }
}

fn parse_flags(map: &serde_json::Map<String, Value>) -> Flags {
    let mut flags = Flags::default();
    for (key, target) in [
        ("allow_registration", &mut flags.allow_registration),
        ("allow_user_audio_upload", &mut flags.allow_user_audio_upload),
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
