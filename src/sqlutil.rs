//! 动态 SQL 参数：条件数量随查询参数变化时按顺序绑定。

use std::time::Duration;

use sqlx::{
    query::{QueryAs, QueryScalar},
    sqlite::SqliteArguments,
    Sqlite, SqlitePool, Transaction,
};

/// 开启写事务：`BEGIN IMMEDIATE` 在事务开始就取写锁，
/// 避免默认 `BEGIN` 的「先读后写」在并发下升级失败（SQLITE_BUSY 立即返回）。
/// 拿锁本身遇到 busy 时重试 3 次，每次间隔递增。
pub async fn begin_write(
    db: &SqlitePool,
) -> Result<Transaction<'static, Sqlite>, sqlx::Error> {
    let mut attempt = 0u32;
    loop {
        match db.begin_with("BEGIN IMMEDIATE").await {
            Ok(tx) => return Ok(tx),
            Err(err) if crate::error::is_busy(&err) && attempt < 3 => {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(50 * u64::from(attempt))).await;
            }
            Err(err) => return Err(err),
        }
    }
}

#[derive(Clone)]
pub enum Param {
    Text(String),
    Int(i64),
}

/// `IN (...)` 的占位符串，例如 3 -> "?,?,?"。
pub fn placeholders(count: usize) -> String {
    vec!["?"; count].join(",")
}

/// 可追加绑定的语句类型（`query_as` / `query_scalar` 返回的不是同一个类型）。
pub trait Bindable<'q>: Sized {
    fn bind_param(self, param: &Param) -> Self;
}

impl<'q, O> Bindable<'q> for QueryAs<'q, Sqlite, O, SqliteArguments<'q>> {
    fn bind_param(self, param: &Param) -> Self {
        match param {
            Param::Text(value) => self.bind(value.clone()),
            Param::Int(value) => self.bind(*value),
        }
    }
}

impl<'q, O> Bindable<'q> for QueryScalar<'q, Sqlite, O, SqliteArguments<'q>> {
    fn bind_param(self, param: &Param) -> Self {
        match param {
            Param::Text(value) => self.bind(value.clone()),
            Param::Int(value) => self.bind(*value),
        }
    }
}

pub fn bind_all<'q, Q: Bindable<'q>>(mut query: Q, params: &[Param]) -> Q {
    for param in params {
        query = query.bind_param(param);
    }
    query
}
