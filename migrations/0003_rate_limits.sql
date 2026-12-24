-- 登录 / 注册 / 改密限流状态持久化到 SQLite：
-- 重启不再清零，多实例共享同一数据库时也能共享失败计数与锁定状态。
-- 时间统一存 Unix 毫秒时间戳。

CREATE TABLE IF NOT EXISTS rate_limit_failures (
    id          INTEGER PRIMARY KEY,
    key         TEXT NOT NULL,
    occurred_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_rate_limit_failures_key_time
    ON rate_limit_failures(key, occurred_at);
CREATE INDEX IF NOT EXISTS ix_rate_limit_failures_time
    ON rate_limit_failures(occurred_at);

CREATE TABLE IF NOT EXISTS rate_limit_locks (
    key          TEXT PRIMARY KEY,
    locked_until INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_rate_limit_locks_until
    ON rate_limit_locks(locked_until);
