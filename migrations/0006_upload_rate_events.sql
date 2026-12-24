-- 按 IP 的上传速率限制事件表（滑动窗口）；与登录限流分表，互不影响。
CREATE TABLE IF NOT EXISTS upload_rate_events (
    id          INTEGER PRIMARY KEY,
    ip          TEXT NOT NULL,
    occurred_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_upload_rate_events_ip_time
    ON upload_rate_events(ip, occurred_at);
CREATE INDEX IF NOT EXISTS ix_upload_rate_events_time
    ON upload_rate_events(occurred_at);
