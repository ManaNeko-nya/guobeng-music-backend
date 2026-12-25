-- 移除旧客户端兼容用的 MD5 数据与索引；内容哈希统一使用 SHA-256。
DROP INDEX IF EXISTS ix_tracks_file_md5;
ALTER TABLE tracks DROP COLUMN file_md5;
ALTER TABLE upload_idempotency DROP COLUMN md5;
