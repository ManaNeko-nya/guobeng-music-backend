-- 上传幂等：客户端用 Idempotency-Key 重试同一上传时返回首次结果，不重复落盘。
CREATE TABLE IF NOT EXISTS upload_idempotency (
    id           INTEGER PRIMARY KEY,
    user_id      INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    idem_key     TEXT NOT NULL,
    kind         TEXT NOT NULL,
    url          TEXT NOT NULL,
    filename     TEXT NOT NULL,
    size         INTEGER NOT NULL,
    content_type TEXT,
    md5          TEXT NOT NULL,
    created_at   TEXT NOT NULL,
    UNIQUE (user_id, idem_key)
);
CREATE INDEX IF NOT EXISTS ix_upload_idempotency_created ON upload_idempotency(created_at);
