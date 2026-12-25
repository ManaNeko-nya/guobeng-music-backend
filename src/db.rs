//! SQLite 连接池与迁移：表结构由 `migrations/` 管理，启动时自动执行未应用迁移。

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
        // 池满时快速失败并返回 503。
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
