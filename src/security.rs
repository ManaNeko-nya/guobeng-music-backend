//! 安全：Argon2id 密码哈希（兼容旧 PBKDF2 校验与自动升级）、JWT access token、opaque refresh token、登录限流。

use std::sync::OnceLock;

use argon2::{
    password_hash::{phc::PasswordHash, PasswordHasher, PasswordVerifier},
    Argon2,
};
use base64::{engine::general_purpose::STANDARD_NO_PAD, engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use jsonwebtoken::{decode, decode_header, encode, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use pbkdf2::pbkdf2_hmac;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;

use crate::error::{ApiResult, AppError};
use crate::state::AppState;

pub const ARGON2_SCHEME: &str = "argon2id";
/// 旧版 PBKDF2 哈希串的 scheme 字段，仅用于兼容验证与登录后自动升级。
pub const LEGACY_PBKDF2_SCHEME: &str = "pbkdf2_sha256";

/// 新密码统一使用 Argon2id（默认参数 m=19456 KiB, t=2, p=1），输出标准 PHC 字符串。
pub fn hash_password(password: &str) -> Result<String, String> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|err| format!("Argon2id 哈希失败：{err}"))
}

pub fn verify_password(password: &str, stored: &str) -> bool {
    if stored.starts_with("$argon2") {
        let Ok(parsed) = PasswordHash::new(stored) else { return false };
        return Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok();
    }
    verify_legacy_pbkdf2(password, stored)
}

fn verify_legacy_pbkdf2(password: &str, stored: &str) -> bool {
    let mut parts = stored.split('$');
    let (Some(scheme), Some(iterations), Some(salt), Some(expected)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    if scheme != LEGACY_PBKDF2_SCHEME {
        return false;
    }
    let Ok(iterations) = iterations.parse::<u32>() else { return false };
    let (Ok(salt), Ok(expected)) = (
        STANDARD_NO_PAD.decode(salt),
        STANDARD_NO_PAD.decode(expected),
    ) else {
        return false;
    };
    if salt.is_empty() || expected.is_empty() {
        return false;
    }
    let mut actual = vec![0u8; expected.len()];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), &salt, iterations, &mut actual);
    constant_time_eq(&actual, &expected)
}

fn acquire_password_slot(state: &AppState) -> ApiResult<tokio::sync::OwnedSemaphorePermit> {
    state
        .password_slots
        .clone()
        .try_acquire_owned()
        .map_err(|_| AppError::unavailable("服务器繁忙，请稍后重试").with_retry_after(2))
}

pub async fn hash_password_guarded(state: &AppState, password: String) -> ApiResult<String> {
    let started = std::time::Instant::now();
    let _slot = acquire_password_slot(state)?;
    let result = tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|err| {
            tracing::error!("密码哈希任务异常：{err}");
            AppError::internal("密码处理失败")
        })?
        .map_err(|err| {
            tracing::error!("{err}");
            AppError::internal("密码处理失败")
        });
    state.metrics.record_password_op(started.elapsed());
    result
}

pub async fn verify_password_guarded(
    state: &AppState,
    password: String,
    stored: String,
) -> ApiResult<bool> {
    let started = std::time::Instant::now();
    let _slot = acquire_password_slot(state)?;
    let result = tokio::task::spawn_blocking(move || verify_password(&password, &stored))
        .await
        .map_err(|err| {
            tracing::error!("密码校验任务异常：{err}");
            AppError::internal("密码校验失败")
        });
    state.metrics.record_password_op(started.elapsed());
    result
}

/// 等长比较，耗时与差异位置无关。
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

pub fn needs_rehash(stored: &str) -> bool {
    match PasswordHash::new(stored) {
        Ok(parsed) => parsed.algorithm.as_str() != ARGON2_SCHEME,
        Err(_) => true,
    }
}

/// 账号不存在时也做一次等价耗时校验，避免按响应时间枚举用户名。
pub fn dummy_password_hash() -> &'static str {
    static DUMMY: OnceLock<String> = OnceLock::new();
    DUMMY.get_or_init(|| hash_password("timing-equalizer-not-a-real-password").unwrap_or_default())
}

pub fn validate_password_strength(password: &str, min_length: usize) -> Result<(), String> {
    let length = password.chars().count();
    if length < min_length {
        return Err(format!("密码长度至少 {min_length} 位"));
    }
    if length > 128 {
        return Err("密码长度不能超过 128 位".to_string());
    }
    if password.trim() != password {
        return Err("密码首尾不能包含空白字符".to_string());
    }
    let lower = password.chars().any(|c| c.is_lowercase());
    let upper = password.chars().any(|c| c.is_uppercase());
    let digit = password.chars().any(|c| c.is_ascii_digit());
    if [lower, upper, digit].iter().filter(|value| **value).count() < 2 {
        return Err("密码需至少包含字母、数字、大小写中的两类字符".to_string());
    }
    Ok(())
}

// ------------------------------- JWT ---------------------------------

#[derive(Debug, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String,
    pub typ: String,
    pub iat: i64,
    pub nbf: i64,
    pub exp: i64,
    pub jti: String,
}

/// 密钥指纹：放在 JWT header 的 `kid` 中，让验签方能直接定位对应密钥。
pub fn key_id(secret: &str) -> String {
    let digest = Sha256::digest(secret.as_bytes());
    hex(&digest[..8])
}

pub fn create_access_token(user_uuid: &str, secret: &str, ttl: i64) -> (String, i64) {
    let now = chrono::Utc::now().timestamp();
    let mut jti = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut jti);
    let claims = Claims {
        sub: user_uuid.to_string(),
        typ: "access".to_string(),
        iat: now,
        nbf: now,
        exp: now + ttl,
        jti: hex(&jti),
    };
    let mut header = Header::new(Algorithm::HS256);
    header.kid = Some(key_id(secret));
    let Ok(encoding_key) = EncodingKey::from_secret(secret.as_bytes()) else {
        tracing::error!("JWT 签名密钥初始化失败");
        return (String::new(), ttl);
    };
    let token = encode(&header, &claims, &encoding_key).unwrap_or_default();
    (token, ttl)
}

/// 先用主密钥验签；传入旧密钥列表时同时接受轮换过渡期内的旧令牌。
/// 带 `kid` 的令牌优先用匹配密钥，未带 `kid` 的旧令牌逐个尝试。
pub fn decode_access_token(token: &str, primary: &str, previous: &[String]) -> Option<Claims> {
    let header = decode_header(token)
        .map_err(|err| tracing::debug!("JWT 头部解析失败：{err}"))
        .ok()?;
    let mut candidates: Vec<&str> = Vec::with_capacity(previous.len() + 1);
    if let Some(kid) = header.kid.as_deref() {
        if key_id(primary) == kid {
            candidates.push(primary);
        }
        for key in previous {
            if key_id(key) == kid {
                candidates.push(key);
            }
        }
    }
    if candidates.is_empty() {
        candidates.push(primary);
        candidates.extend(previous.iter().map(String::as_str));
    }
    for secret in candidates {
        if let Some(claims) = verify_access_token(token, secret) {
            return Some(claims);
        }
    }
    tracing::debug!("JWT 校验失败：签名不匹配或已过期");
    None
}

fn verify_access_token(token: &str, secret: &str) -> Option<Claims> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.validate_exp = true;
    validation.validate_nbf = true;
    validation.leeway = 0;
    let Ok(decoding_key) = DecodingKey::from_secret(secret.as_bytes()) else {
        return None;
    };
    let data = decode::<Claims>(token, &decoding_key, &validation)
        .map_err(|err| tracing::debug!("JWT 校验失败：{err}"))
        .ok()?;
    if data.claims.typ != "access" {
        return None;
    }
    Some(data.claims)
}

// -------------------------- 刷新令牌（opaque） --------------------------

pub fn generate_refresh_token() -> String {
    let mut raw = [0u8; 48];
    rand::thread_rng().fill_bytes(&mut raw);
    URL_SAFE_NO_PAD.encode(raw)
}

pub fn hash_refresh_token(token: &str) -> String {
    hex(Sha256::digest(token.as_bytes()).as_slice())
}

pub fn hex(raw: &[u8]) -> String {
    let mut text = String::with_capacity(raw.len() * 2);
    for byte in raw {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

// ------------------------------ 登录限流 ------------------------------

/// 限流状态存 SQLite（`rate_limit_failures` / `rate_limit_locks`）：
/// 进程重启不再清零，多实例共享同一数据库时也共享失败计数与锁定状态。
pub struct LoginRateLimiter {
    db: SqlitePool,
    max_attempts: usize,
    window_ms: i64,
    lock_ms: i64,
}

impl LoginRateLimiter {
    pub fn new(db: SqlitePool, max_attempts: usize, window_seconds: i64, lock_seconds: i64) -> Self {
        Self {
            db,
            max_attempts: max_attempts.max(1),
            window_ms: window_seconds.max(1) * 1000,
            lock_ms: lock_seconds.max(1) * 1000,
        }
    }

    fn now_ms() -> i64 {
        chrono::Utc::now().timestamp_millis()
    }

    pub async fn locked_seconds(&self, key: &str) -> Result<i64, sqlx::Error> {
        let now = Self::now_ms();
        let until: Option<i64> =
            sqlx::query_scalar("SELECT locked_until FROM rate_limit_locks WHERE key = ?")
                .bind(key)
                .fetch_optional(&self.db)
                .await?;
        let Some(until) = until else { return Ok(0) };
        if until <= now {
            sqlx::query("DELETE FROM rate_limit_locks WHERE key = ?")
                .bind(key)
                .execute(&self.db)
                .await?;
            return Ok(0);
        }
        Ok((until - now + 999) / 1000)
    }

    pub async fn register_failure(&self, key: &str) -> Result<(), sqlx::Error> {
        let now = Self::now_ms();
        let window_start = now - self.window_ms;
        let mut tx = crate::sqlutil::begin_write(&self.db).await?;
        // 顺带清理全表过期记录，避免键数量无限增长。
        sqlx::query("DELETE FROM rate_limit_failures WHERE occurred_at <= ?")
            .bind(window_start)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM rate_limit_locks WHERE locked_until <= ?")
            .bind(now)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO rate_limit_failures (key, occurred_at) VALUES (?, ?)")
            .bind(key)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM rate_limit_failures WHERE key = ? AND occurred_at > ?",
        )
        .bind(key)
        .bind(window_start)
        .fetch_one(&mut *tx)
        .await?;
        let locked = count >= self.max_attempts as i64;
        if locked {
            sqlx::query(
                "INSERT INTO rate_limit_locks (key, locked_until) VALUES (?, ?)
                 ON CONFLICT(key) DO UPDATE SET locked_until = excluded.locked_until",
            )
            .bind(key)
            .bind(now + self.lock_ms)
            .execute(&mut *tx)
            .await?;
            sqlx::query("DELETE FROM rate_limit_failures WHERE key = ?")
                .bind(key)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        // 日志放在事务外，不占着写锁。
        if locked {
            tracing::warn!("失败次数过多，已临时锁定 key={key}");
        }
        Ok(())
    }

    pub async fn register_success(&self, key: &str) -> Result<(), sqlx::Error> {
        let mut tx = crate::sqlutil::begin_write(&self.db).await?;
        sqlx::query("DELETE FROM rate_limit_failures WHERE key = ?")
            .bind(key)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM rate_limit_locks WHERE key = ?")
            .bind(key)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
}

/// 按 IP 的上传频率限制（滑动窗口，状态存 SQLite `upload_rate_events`）。
/// `max_per_minute = 0` 表示关闭限流。
pub struct UploadThrottle {
    db: SqlitePool,
    max_per_minute: usize,
    window_ms: i64,
}

impl UploadThrottle {
    pub fn new(db: SqlitePool, max_per_minute: usize) -> Self {
        Self {
            db,
            max_per_minute,
            window_ms: 60_000,
        }
    }

    /// 记录一次上传尝试；被限流时返回需要等待的秒数。
    pub async fn check(&self, ip: &str) -> Result<Option<i64>, sqlx::Error> {
        if self.max_per_minute == 0 {
            return Ok(None);
        }
        let now = chrono::Utc::now().timestamp_millis();
        let window_start = now - self.window_ms;
        let mut tx = crate::sqlutil::begin_write(&self.db).await?;
        sqlx::query("DELETE FROM upload_rate_events WHERE occurred_at <= ?")
            .bind(window_start)
            .execute(&mut *tx)
            .await?;
        let (count, oldest): (i64, Option<i64>) = sqlx::query_as(
            "SELECT COUNT(*), MIN(occurred_at) FROM upload_rate_events
             WHERE ip = ? AND occurred_at > ?",
        )
        .bind(ip)
        .bind(window_start)
        .fetch_one(&mut *tx)
        .await?;
        if count >= self.max_per_minute as i64 {
            let oldest = oldest.unwrap_or(now);
            let wait_ms = (oldest + self.window_ms - now).max(1000);
            tx.commit().await?;
            return Ok(Some((wait_ms + 999) / 1000));
        }
        sqlx::query("INSERT INTO upload_rate_events (ip, occurred_at) VALUES (?, ?)")
            .bind(ip)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(None)
    }
}
