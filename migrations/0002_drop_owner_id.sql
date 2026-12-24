-- 2.13.0 已移除艺人/专辑的 owner_id 字段与 mine 接口，但旧 DDL 仍保留死列。
-- 先删依赖该列的索引，再删列；新旧库都从 0001 走到这里，结果结构保持一致。

DROP INDEX IF EXISTS ix_artists_owner;
ALTER TABLE artists DROP COLUMN owner_id;
ALTER TABLE albums DROP COLUMN owner_id;
