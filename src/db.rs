//! SQLite 连接池与版本化迁移。
//!
//! 全新实现，不兼容旧 Python 库；媒体目录仍沿用 `data/media/{covers,avatars,audio}`。
//! 表结构全部由 `migrations/` 目录管理，启动时通过 `sqlx::migrate!` 自动执行未应用的迁移。

use std::time::Duration;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteSynchronous};

use crate::settings::Settings;

/// 连接池上限，同时用于 metrics.json 的 `db.pool_max`。
pub const MAX_CONNECTIONS: u32 = 8;

pub async fn init(settings: &Settings) -> Result<SqlitePool, String> {
    let options = SqliteConnectOptions::new()
        .filename(&settings.database_path)
        .create_if_missing(true)
    .foreign_keys(true)
    .journal_mode(SqliteJournalMode::Wal)
    .synchronous(SqliteSynchronous::Normal)
    .pragma("temp_store", "MEMORY")
    .busy_timeout(Duration::from_secs(15));

    let pool = SqlitePoolOptions::new()
        .max_connections(MAX_CONNECTIONS)
        // 池满时尽快失败并返回 503，而不是让请求挂 15 秒再超时。
        .acquire_timeout(Duration::from_secs(5))
        .connect_with(options)
        .await
        .map_err(|err| format!("无法打开数据库 {}：{err}", settings.database_path.display()))?;

    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .map_err(|err| format!("数据库迁移失败：{err}"))?;

    Ok(pool)
}
