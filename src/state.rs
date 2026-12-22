//! 应用状态。

use std::sync::Arc;

use sqlx::sqlite::SqlitePool;
use tokio::sync::Semaphore;

use crate::runtime_config::RuntimeConfig;
use crate::security::LoginRateLimiter;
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
    /// 同时执行 PBKDF2 的任务上限，防止匿名并发哈希耗尽 CPU。
    pub password_slots: Arc<Semaphore>,
    pub view_dedup: Arc<ViewDedup>,
}
