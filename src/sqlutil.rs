//! 动态 SQL 参数：条件数量随查询参数变化时按顺序绑定。

use std::time::Duration;

use sqlx::{
    query::{QueryAs, QueryScalar},
    sqlite::SqliteArguments,
    Sqlite, SqlitePool, Transaction,
};

/// 开启写事务：`BEGIN IMMEDIATE` 在事务开始就取写锁，
/// 避免默认 `BEGIN` 的「先读后写」在并发下升级失败（SQLITE_BUSY 立即返回）。
/// 拿锁本身遇到 busy 时最多重试 5 次，采用指数退避并叠加随机抖动，降低高并发写持续撞锁。
pub async fn begin_write(
    db: &SqlitePool,
) -> Result<Transaction<'static, Sqlite>, sqlx::Error> {
    use rand::Rng;
    const MAX_RETRIES: u32 = 5;
    const BASE_MS: u64 = 20;
    const MAX_DELAY_MS: u64 = 500;

    let mut attempt = 0u32;
    loop {
        match db.begin_with("BEGIN IMMEDIATE").await {
            Ok(tx) => return Ok(tx),
            Err(err) if crate::error::is_busy(&err) && attempt < MAX_RETRIES => {
                attempt += 1;
                let exponential =
                    BASE_MS.saturating_mul(1u64 << (attempt - 1)).min(MAX_DELAY_MS);
                let jitter = rand::thread_rng().gen_range(0..=(exponential / 2 + 1));
                tokio::time::sleep(Duration::from_millis(exponential + jitter)).await;
            }
            Err(err) => return Err(err),
        }
    }
}

#[derive(Clone)]
pub enum Param {
    Text(String),
    Int(i64),
    Float(f64),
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
            Param::Float(value) => self.bind(*value),
        }
    }
}

impl<'q, O> Bindable<'q> for QueryScalar<'q, Sqlite, O, SqliteArguments<'q>> {
    fn bind_param(self, param: &Param) -> Self {
        match param {
            Param::Text(value) => self.bind(value.clone()),
            Param::Int(value) => self.bind(*value),
            Param::Float(value) => self.bind(*value),
        }
    }
}

pub fn bind_all<'q, Q: Bindable<'q>>(mut query: Q, params: &[Param]) -> Q {
    for param in params {
        query = query.bind_param(param);
    }
    query
}
