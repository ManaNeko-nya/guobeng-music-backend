-- 音频内容哈希升级为 SHA-256：新增 tracks.file_sha256 与索引；
-- 旧 file_md5 保留用于兼容已有客户端，去重时同时检查两者。
ALTER TABLE tracks ADD COLUMN file_sha256 TEXT;
CREATE INDEX IF NOT EXISTS ix_tracks_file_sha256 ON tracks(file_sha256);

-- 幂等上传记录同步保存 sha256，重试时返回与首次一致的结果。
ALTER TABLE upload_idempotency ADD COLUMN sha256 TEXT;
