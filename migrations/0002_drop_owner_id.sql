-- no-transaction
-- 2.13.0 已移除艺人/专辑的 owner_id 字段与 mine 接口，但旧库 DDL 仍保留该列、
-- 外键与索引。SQLite 的 DROP COLUMN 在列参与外键定义时必然失败，故按官方流程
-- 在关闭外键下重建两张表，使新旧库结构最终与 0001 基线一致。
-- 使用 no-transaction：PRAGMA foreign_keys 只能在事务外切换，脚本自行控制事务。

PRAGMA foreign_keys = OFF;

BEGIN;

CREATE TABLE artists_new (
    id         INTEGER PRIMARY KEY,
    name       TEXT NOT NULL UNIQUE,
    cover_url  TEXT,
    bio        TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
INSERT INTO artists_new (id, name, cover_url, bio, created_at, updated_at)
    SELECT id, name, cover_url, bio, created_at, updated_at FROM artists;
DROP TABLE artists;
ALTER TABLE artists_new RENAME TO artists;
CREATE INDEX IF NOT EXISTS ix_artists_created_at ON artists(created_at);

CREATE TABLE albums_new (
    id           INTEGER PRIMARY KEY,
    artist_id    INTEGER NOT NULL REFERENCES artists(id) ON DELETE CASCADE,
    title        TEXT NOT NULL,
    cover_url    TEXT,
    description  TEXT,
    album_type   TEXT NOT NULL DEFAULT 'album',
    release_year INTEGER,
    release_date TEXT,
    score        REAL,
    view_count   INTEGER NOT NULL DEFAULT 0,
    is_public    INTEGER NOT NULL DEFAULT 1,
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);
INSERT INTO albums_new (id, artist_id, title, cover_url, description, album_type,
                        release_year, release_date, score, view_count, is_public,
                        created_at, updated_at)
    SELECT id, artist_id, title, cover_url, description, album_type,
           release_year, release_date, score, view_count, is_public,
           created_at, updated_at FROM albums;
DROP TABLE albums;
ALTER TABLE albums_new RENAME TO albums;
CREATE INDEX IF NOT EXISTS ix_albums_artist ON albums(artist_id);
CREATE INDEX IF NOT EXISTS ix_albums_title ON albums(title);
CREATE INDEX IF NOT EXISTS ix_albums_created_at ON albums(created_at);
CREATE INDEX IF NOT EXISTS ix_albums_updated_at ON albums(updated_at);

COMMIT;

PRAGMA foreign_keys = ON;
