//! 备份导出 / 导入（仅命令行维护命令，不提供公开 HTTP 接口）。
//!
//! 备份目录结构：
//! - `music.db`：`VACUUM INTO` 生成的一致性 SQLite 快照；
//! - `media/`：媒体目录的完整副本；
//! - `manifest.json`：格式版本、数据库与每个媒体文件的 SHA-256 与大小。
//!
//! 导入前会先校验 manifest、全部校验和与路径安全，目标目录非空时拒绝覆盖。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sqlx::sqlite::SqlitePool;

use crate::settings::{Settings, API_VERSION, APP_NAME};

const BACKUP_FORMAT: u32 = 1;
const MANIFEST_FILE: &str = "manifest.json";
const DB_FILE: &str = "music.db";

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    format: u32,
    app: String,
    version: String,
    created_at: String,
    database: ManifestFile,
    media: Vec<ManifestMedia>,
    media_total_bytes: u64,
}

#[derive(Debug, Serialize, Deserialize)]
struct ManifestFile {
    file: String,
    size: u64,
    sha256: String,
}

#[derive(Debug, Serialize, Deserialize)]
struct ManifestMedia {
    path: String,
    size: u64,
    sha256: String,
}

#[derive(Debug)]
pub struct BackupReport {
    pub database_bytes: u64,
    pub media_files: usize,
    pub media_bytes: u64,
}

fn safe_join(base: &Path, relative: &str) -> Result<PathBuf, String> {
    crate::media::join_relative(base, relative)
        .ok_or_else(|| format!("备份包含不安全的媒体路径：{relative}"))
}

async fn dir_has_files(path: &Path) -> Result<bool, String> {
    let mut stack = vec![path.to_path_buf()];
    while let Some(current) = stack.pop() {
        let mut entries = match tokio::fs::read_dir(&current).await {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("读取目录失败 {}：{err}", current.display())),
        };
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|err| format!("读取目录失败 {}：{err}", current.display()))?
        {
            let file_type = entry
                .file_type()
                .await
                .map_err(|err| format!("读取文件类型失败：{err}"))?;
            if file_type.is_dir() {
                stack.push(entry.path());
            } else {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

async fn collect_media_files(root: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let mut files = Vec::new();
    if !root.exists() {
        return Ok(files);
    }
    let mut stack = vec![root.to_path_buf()];
    while let Some(current) = stack.pop() {
        let mut entries = tokio::fs::read_dir(&current)
            .await
            .map_err(|err| format!("读取媒体目录失败 {}：{err}", current.display()))?;
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(|err| format!("读取媒体目录失败：{err}"))?
        {
            let file_type = entry
                .file_type()
                .await
                .map_err(|err| format!("读取文件类型失败：{err}"))?;
            if file_type.is_dir() {
                stack.push(entry.path());
            } else if file_type.is_file() {
                let path = entry.path();
                let relative = path
                    .strip_prefix(root)
                    .map_err(|_| "媒体路径超出媒体目录".to_string())?
                    .to_string_lossy()
                    .replace('\\', "/");
                files.push((relative, path));
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

/// 导出一致性备份到 `target`；目标目录必须不存在或为空。
pub async fn export_backup(
    settings: &Settings,
    pool: &SqlitePool,
    target: &Path,
) -> Result<BackupReport, String> {
    if target.exists() {
        if dir_has_files(target).await? {
            return Err(format!("导出目录必须为空：{}", target.display()));
        }
    } else {
        tokio::fs::create_dir_all(target)
            .await
            .map_err(|err| format!("无法创建导出目录 {}：{err}", target.display()))?;
    }

    let db_dest = target.join(DB_FILE);
    if db_dest.exists() {
        return Err(format!("导出目录已存在 {DB_FILE}：{}", target.display()));
    }
    let escaped = db_dest.to_string_lossy().replace('\'', "''");
    sqlx::query(sqlx::AssertSqlSafe(format!("VACUUM INTO '{escaped}'")))
        .execute(pool)
        .await
        .map_err(|err| format!("导出数据库快照失败：{err}"))?;
    let (database_bytes, database_sha) = crate::fileutil::sha256_file(&db_dest)
        .await
        .map_err(|err| format!("计算数据库快照校验和失败：{err}"))?;

    let media_target = target.join("media");
    tokio::fs::create_dir_all(&media_target)
        .await
        .map_err(|err| format!("无法创建备份媒体目录：{err}"))?;

    let mut media = Vec::new();
    let mut media_total_bytes = 0u64;
    for (relative, source) in collect_media_files(&settings.media_dir).await? {
        let dest = safe_join(&media_target, &relative)?;
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|err| format!("无法创建备份目录：{err}"))?;
        }
        tokio::fs::copy(&source, &dest)
            .await
            .map_err(|err| format!("复制媒体文件失败 {}：{err}", source.display()))?;
        let (size, sha256) = crate::fileutil::sha256_file(&dest)
            .await
            .map_err(|err| format!("计算备份媒体校验和失败 {}：{err}", relative))?;
        media_total_bytes = media_total_bytes.saturating_add(size);
        media.push(ManifestMedia {
            path: relative,
            size,
            sha256,
        });
    }

    let manifest = Manifest {
        format: BACKUP_FORMAT,
        app: APP_NAME.to_string(),
        version: API_VERSION.to_string(),
        created_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        database: ManifestFile {
            file: DB_FILE.to_string(),
            size: database_bytes,
            sha256: database_sha,
        },
        media,
        media_total_bytes,
    };
    let media_files = manifest.media.len();
    let manifest_text = serde_json::to_string_pretty(&manifest)
        .map_err(|err| format!("序列化 manifest 失败：{err}"))?;
    tokio::fs::write(target.join(MANIFEST_FILE), manifest_text + "\n")
        .await
        .map_err(|err| format!("写入 manifest.json 失败：{err}"))?;

    Ok(BackupReport {
        database_bytes,
        media_files,
        media_bytes: media_total_bytes,
    })
}

/// 校验备份目录并把内容导入当前实例的 data 目录；目标目录必须为空（无数据库、无媒体文件）。
pub async fn import_backup(settings: &Settings, source: &Path) -> Result<BackupReport, String> {
    let manifest_path = source.join(MANIFEST_FILE);
    let manifest_text = tokio::fs::read_to_string(&manifest_path)
        .await
        .map_err(|err| format!("读取备份清单失败 {}：{err}", manifest_path.display()))?;
    let manifest: Manifest = serde_json::from_str(&manifest_text)
        .map_err(|err| format!("备份清单解析失败：{err}"))?;
    if manifest.format != BACKUP_FORMAT {
        return Err(format!(
            "不支持的备份格式版本：{}（当前支持 {BACKUP_FORMAT}）",
            manifest.format
        ));
    }
    if manifest.database.file != DB_FILE {
        return Err(format!(
            "备份清单中的数据库文件名不合法：{}",
            manifest.database.file
        ));
    }

    if settings.database_path.exists() {
        return Err(format!(
            "目标数据库已存在：{}；导入只允许写入空 data 目录（可用 --data-dir 指定新目录）",
            settings.database_path.display()
        ));
    }
    if dir_has_files(&settings.media_dir).await? {
        return Err(format!(
            "目标媒体目录非空：{}；导入只允许写入空目录",
            settings.media_dir.display()
        ));
    }

    // 先完整校验，再写入任何文件，避免校验失败留下半成品。
    let db_source = source.join(DB_FILE);
    let (database_bytes, database_sha) = crate::fileutil::sha256_file(&db_source)
        .await
        .map_err(|err| format!("读取备份数据库失败 {}：{err}", db_source.display()))?;
    if database_bytes != manifest.database.size || database_sha != manifest.database.sha256 {
        return Err("数据库文件校验和不匹配，备份可能已损坏".to_string());
    }

    let source_media = source.join("media");
    let mut seen: HashSet<String> = HashSet::new();
    let mut planned: Vec<(String, PathBuf, u64)> = Vec::with_capacity(manifest.media.len());
    for item in &manifest.media {
        if !seen.insert(item.path.clone()) {
            return Err(format!("备份清单包含重复媒体路径：{}", item.path));
        }
        let src = safe_join(&source_media, &item.path)?;
        let (size, sha256) = crate::fileutil::sha256_file(&src)
            .await
            .map_err(|err| format!("读取备份媒体失败 {}：{err}", item.path))?;
        if size != item.size || sha256 != item.sha256 {
            return Err(format!("媒体文件校验和不匹配：{}", item.path));
        }
        planned.push((item.path.clone(), src, size));
    }

    let mut media_bytes = 0u64;
    for (relative, src, size) in &planned {
        let dest = safe_join(&settings.media_dir, relative)?;
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|err| format!("无法创建媒体目录：{err}"))?;
        }
        tokio::fs::copy(src, &dest)
            .await
            .map_err(|err| format!("写入媒体文件失败 {}：{err}", relative))?;
        media_bytes = media_bytes.saturating_add(*size);
    }

    if let Some(parent) = settings.database_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|err| format!("无法创建数据目录：{err}"))?;
    }
    tokio::fs::copy(&db_source, &settings.database_path)
        .await
        .map_err(|err| format!("写入数据库文件失败：{err}"))?;

    Ok(BackupReport {
        database_bytes,
        media_files: planned.len(),
        media_bytes,
    })
}
