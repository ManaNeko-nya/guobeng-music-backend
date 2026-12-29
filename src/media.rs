//! 上传落盘与媒体文件管理：扩展名白名单、文件头校验、随机文件名、归属校验。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use axum::extract::multipart::Field;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use sqlx::sqlite::{SqliteConnection, SqlitePool};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use uuid::Uuid;

use crate::dto::{MediaCleanupFailure, MediaCleanupOut, MediaOrphan, MediaOrphanScan};
use crate::error::{ApiResult, AppError};
use crate::models::UserRow;
use crate::settings::{
    Settings, AUDIO_EXTENSIONS, IMAGE_EXTENSIONS, MAX_AUDIO_SIZE, MAX_IMAGE_SIZE,
};
use crate::timeutil::now_text;

pub const KIND_COVER: &str = "cover";
pub const KIND_AVATAR: &str = "avatar";
pub const KIND_AUDIO: &str = "audio";

pub const MEDIA_URL_PREFIX: &str = "/media/";
const MAX_MEDIA_URL_CHARS: usize = 512;

/// 站内媒体路径：`/media/...` 且各段合法（无穿越、查询串、反斜杠、控制字符）。
pub fn is_internal_media_url(value: &str) -> bool {
    if !value.starts_with(MEDIA_URL_PREFIX) {
        return false;
    }
    if value
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
        || value.contains(['\\', '?', '#'])
    {
        return false;
    }
    value
        .split('/')
        .skip(1)
        .all(|part| !part.is_empty() && part != "." && part != ".." && !part.contains(':'))
}

/// 合法外链：http/https 且带主机。
pub fn is_external_media_url(value: &str) -> bool {
    matches!(
        url::Url::parse(value),
        Ok(parsed)
            if matches!(parsed.scheme(), "http" | "https") && parsed.host_str().is_some()
    )
}

/// 封面 / 头像 / 音频地址：仅接受 `/media/...` 站内路径或 http(s) 外链。
pub fn validate_media_url(field: &str, value: &str) -> Result<Option<String>, AppError> {
    let text = value.trim();
    if text.is_empty() {
        return Ok(None);
    }
    if text.chars().count() > MAX_MEDIA_URL_CHARS {
        return Err(AppError::validation(field, "长度不能超过 512 个字符"));
    }
    if text.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return Err(AppError::validation(field, "地址不能包含空白或控制字符"));
    }
    if is_internal_media_url(text) || is_external_media_url(text) {
        Ok(Some(text.to_string()))
    } else {
        Err(AppError::validation(
            field,
            "地址必须是 /media/... 站内路径或有效的 http(s):// 外链",
        ))
    }
}

pub struct SavedUpload {
    pub url: String,
    pub filename: String,
    pub original: String,
    pub size: u64,
    pub content_type: Option<String>,
    pub kind: String,
    pub sha256: String,
    /// 服务端解析出的音频时长（秒）；非音频上传为 None。
    pub duration_sec: Option<f64>,
}

fn kind_dir(kind: &str) -> Option<&'static str> {
    match kind {
        KIND_COVER => Some("covers"),
        KIND_AVATAR => Some("avatars"),
        KIND_AUDIO => Some("audio"),
        _ => None,
    }
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        KIND_COVER => "封面",
        KIND_AVATAR => "头像",
        _ => "音频",
    }
}

fn allowed_extensions(kind: &str) -> &'static [&'static str] {
    if kind == KIND_AUDIO {
        AUDIO_EXTENSIONS
    } else {
        IMAGE_EXTENSIONS
    }
}

fn max_size(kind: &str) -> u64 {
    if kind == KIND_AUDIO {
        MAX_AUDIO_SIZE
    } else {
        MAX_IMAGE_SIZE
    }
}

fn signature_ok(suffix: &str, head: &[u8]) -> bool {
    let at = |start: usize, end: usize| -> &[u8] {
        if head.len() >= end {
            &head[start..end]
        } else {
            &[]
        }
    };
    match suffix {
        "jpg" | "jpeg" => head.starts_with(&[0xff, 0xd8, 0xff]),
        "png" => head.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]),
        "gif" => head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a"),
        "bmp" => head.starts_with(b"BM"),
        "webp" => at(0, 4) == b"RIFF" && at(8, 12) == b"WEBP",
        "mp3" => {
            head.starts_with(b"ID3")
                || at(0, 2) == [0xff, 0xfb]
                || at(0, 2) == [0xff, 0xf3]
                || at(0, 2) == [0xff, 0xf2]
                || at(0, 2) == [0xff, 0xf1]
        }
        "flac" => head.starts_with(b"fLaC"),
        "wav" => at(0, 4) == b"RIFF" && at(8, 12) == b"WAVE",
        "ogg" | "opus" => head.starts_with(b"OggS"),
        "m4a" | "aac" => at(4, 8) == b"ftyp" || at(0, 2) == [0xff, 0xf1] || at(0, 2) == [0xff, 0xf9],
        _ => false,
    }
}

/// 流式保存上传并计算 SHA-256；失败或超过配额（`remaining_quota`）时清理半成品。
pub async fn save_field(
    field: &mut Field<'_>,
    kind: &str,
    settings: &Settings,
    remaining_quota: Option<u64>,
) -> ApiResult<SavedUpload> {
    let dir = kind_dir(kind)
        .ok_or_else(|| AppError::bad_request(format!("不支持的上传类型：{kind}")))?;
    let label = kind_label(kind);

    let original = field.file_name().unwrap_or_default().to_string();
    let suffix = Path::new(&original)
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default();
    let allowed = allowed_extensions(kind);
    if !allowed.contains(&suffix.as_str()) {
        return Err(AppError::bad_request(format!(
            "{label}格式不支持，允许：{}",
            allowed.join(", ")
        )));
    }
    let content_type = field.content_type().map(|value| value.to_string());

    let directory = settings.media_dir.join(dir);
    tokio::fs::create_dir_all(&directory).await?;
    let filename = format!("{}.{suffix}", Uuid::new_v4().simple());
    let dest = directory.join(&filename);
    let size_limit = max_size(kind);
    let quota_limited = matches!(remaining_quota, Some(rest) if rest < size_limit);
    let limit = remaining_quota.map(|rest| rest.min(size_limit)).unwrap_or(size_limit);

    let mut file = tokio::fs::File::create(&dest).await?;
    let mut sha256_hasher = Sha256::new();
    let mut size: u64 = 0;

    loop {
        match field.chunk().await {
            Ok(Some(chunk)) => {
                size += chunk.len() as u64;
                if size > limit {
                    drop(file);
                    let _ = tokio::fs::remove_file(&dest).await;
                    if quota_limited {
                        return Err(AppError::new(
                            axum::http::StatusCode::INSUFFICIENT_STORAGE,
                            "文件超过剩余媒体存储配额",
                        )
                        .with_error_code("storage_quota_exceeded"));
                    }
                    return Err(AppError::bad_request(format!(
                        "文件超过大小限制（最大 {} MB）",
                        size_limit / (1024 * 1024)
                    )));
                }
                sha256_hasher.update(&chunk);
                if let Err(err) = file.write_all(&chunk).await {
                    drop(file);
                    let _ = tokio::fs::remove_file(&dest).await;
                    return Err(AppError::from(err));
                }
            }
            Ok(None) => break,
            Err(err) => {
                drop(file);
                let _ = tokio::fs::remove_file(&dest).await;
                return Err(AppError::bad_request(format!("上传中断：{err}")));
            }
        }
    }
    file.flush().await?;
    drop(file);

    let mut head = [0u8; 12];
    let mut probe = match tokio::fs::File::open(&dest).await {
        Ok(file) => file,
        Err(err) => {
            let _ = tokio::fs::remove_file(&dest).await;
            return Err(AppError::from(err));
        }
    };
    let read = match probe.read(&mut head).await {
        Ok(read) => read,
        Err(err) => {
            let _ = tokio::fs::remove_file(&dest).await;
            return Err(AppError::from(err));
        }
    };
    drop(probe);
    if !signature_ok(&suffix, &head[..read]) {
        let _ = tokio::fs::remove_file(&dest).await;
        return Err(AppError::bad_request(format!("{label}内容与扩展名不符")));
    }

    let sha256: String = sha256_hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let duration_sec = if kind == KIND_AUDIO {
        match crate::audio::probe_audio_duration(&dest).await {
            Ok(seconds) => Some(seconds),
            Err(message) => {
                let _ = tokio::fs::remove_file(&dest).await;
                return Err(AppError::bad_request(format!("无法解析音频时长：{message}")));
            }
        }
    } else {
        None
    };
    tracing::info!("保存上传文件 kind={kind} name={filename} size={size} sha256={sha256}");
    Ok(SavedUpload {
        url: format!("/media/{dir}/{filename}"),
        filename,
        original,
        size,
        content_type,
        kind: kind.to_string(),
        sha256,
        duration_sec,
    })
}

/// 流式计算文件的 SHA-256（供历史音频补算哈希使用）。
pub async fn hash_file_sha256(path: &Path) -> std::io::Result<(u64, String)> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut sha256_hasher = Sha256::new();
    let mut size: u64 = 0;
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).await?;
        if read == 0 {
            break;
        }
        size += read as u64;
        sha256_hasher.update(&buffer[..read]);
    }
    let sha256 = sha256_hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok((size, sha256))
}

#[derive(Debug, Default)]
pub struct HashBackfillSummary {
    pub scanned: i64,
    pub updated: i64,
    pub skipped_external: i64,
    pub skipped_missing: i64,
    pub failed: i64,
}

/// 扫描缺少 `file_sha256` 的本地音频，补算并写回。
pub async fn backfill_track_hashes(
    pool: &SqlitePool,
    settings: &Settings,
) -> Result<HashBackfillSummary, String> {
    let rows: Vec<(i64, Option<String>)> =
        sqlx::query_as("SELECT id, audio_url FROM tracks WHERE file_sha256 IS NULL ORDER BY id")
            .fetch_all(pool)
            .await
            .map_err(|err| format!("读取待补算歌曲失败：{err}"))?;

    let mut summary = HashBackfillSummary::default();
    for (id, audio_url) in rows {
        summary.scanned += 1;
        let Some(url) = audio_url.as_deref() else {
            summary.skipped_external += 1;
            continue;
        };
        if is_external_media_url(url) {
            summary.skipped_external += 1;
            continue;
        }
        let Some(path) = resolve_media_path(settings, url) else {
            summary.skipped_external += 1;
            continue;
        };
        match hash_file_sha256(&path).await {
            Ok((_size, sha256)) => {
                let result = sqlx::query("UPDATE tracks SET file_sha256 = ? WHERE id = ?")
                    .bind(&sha256)
                    .bind(id)
                    .execute(pool)
                    .await;
                match result {
                    Ok(_) => summary.updated += 1,
                    Err(err) => {
                        summary.failed += 1;
                        tracing::warn!("写回哈希失败 track={id}：{err}");
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                summary.skipped_missing += 1;
            }
            Err(err) => {
                summary.failed += 1;
                tracing::warn!("计算音频哈希失败 track={id} path={}：{err}", path.display());
            }
        }
    }
    Ok(summary)
}

/// 把相对路径安全拼到 base 下：拒绝空段、`.`、`..`、反斜杠与盘符。
pub fn join_relative(base: &Path, relative: &str) -> Option<PathBuf> {
    let mut path = base.to_path_buf();
    for part in relative.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return None;
        }
        if part.contains('\\') || part.contains(':') {
            return None;
        }
        path.push(part);
    }
    Some(path)
}

pub fn resolve_media_path(settings: &Settings, relative_url: &str) -> Option<PathBuf> {
    join_relative(&settings.media_dir, relative_url.strip_prefix("/media/")?)
}

/// 登记上传文件的归属；传连接时由调用方负责提交事务。
pub async fn register_upload(
    exec: &mut SqliteConnection,
    upload: &SavedUpload,
    user: &UserRow,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO media_files (url, kind, size, uploader_id, created_at) VALUES (?, ?, ?, ?, ?)",
    )
    .bind(&upload.url)
    .bind(&upload.kind)
    .bind(upload.size as i64)
    .bind(user.id)
    .bind(now_text())
    .execute(&mut *exec)
    .await?;
    Ok(())
}

/// 媒体 URL 是否仍被用户头像、艺人封面、专辑封面或歌曲音频引用。
pub async fn media_referenced(pool: &SqlitePool, url: &str) -> Result<bool, sqlx::Error> {
    let found: i64 = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM users WHERE avatar_url = ?)
             OR EXISTS(SELECT 1 FROM artists WHERE cover_url = ?)
             OR EXISTS(SELECT 1 FROM albums WHERE cover_url = ?)
             OR EXISTS(SELECT 1 FROM tracks WHERE audio_url = ?)",
    )
    .bind(url)
    .bind(url)
    .bind(url)
    .bind(url)
    .fetch_one(pool)
    .await?;
    Ok(found != 0)
}

struct PurgeOutcome {
    file_deleted: bool,
    freed_bytes: i64,
    record_deleted: bool,
}

/// 从磁盘与 `media_files` 中移除一个媒体 URL；文件已不存在时也清理登记行。
async fn purge_media_url(
    settings: &Settings,
    pool: &SqlitePool,
    url: &str,
) -> Result<PurgeOutcome, String> {
    let path =
        resolve_media_path(settings, url).ok_or_else(|| "不是合法的媒体路径".to_string())?;
    let mut file_deleted = false;
    let mut freed_bytes = 0i64;
    match tokio::fs::metadata(&path).await {
        Ok(meta) if meta.is_file() => {
            tokio::fs::remove_file(&path)
                .await
                .map_err(|err| format!("删除文件失败：{err}"))?;
            file_deleted = true;
            freed_bytes = meta.len() as i64;
        }
        Ok(_) => return Err("目标不是普通文件".to_string()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(format!("读取文件状态失败：{err}")),
    }
    let result = sqlx::query("DELETE FROM media_files WHERE url = ?")
        .bind(url)
        .execute(pool)
        .await
        .map_err(|err| format!("清理媒体登记失败：{err}"))?;
    Ok(PurgeOutcome {
        file_deleted,
        freed_bytes,
        record_deleted: result.rows_affected() > 0,
    })
}

/// 删除本地媒体文件：仍被内容引用时跳过；`trusted=true` 仅用于回滚本次刚上传的临时文件。
pub async fn delete_media_file(
    settings: &Settings,
    pool: &SqlitePool,
    relative_url: Option<&String>,
    actor: &UserRow,
    trusted: bool,
) {
    let Some(url) = relative_url else { return };
    if resolve_media_path(settings, url).is_none() {
        return;
    }

    if !trusted {
        let record = sqlx::query_as::<_, crate::models::MediaFileRow>(
            "SELECT url, uploader_id FROM media_files WHERE url = ?",
        )
        .bind(url)
        .fetch_optional(pool)
        .await;
        match record {
            Ok(Some(row)) => {
                if row.uploader_id != Some(actor.id) && !actor.is_admin() {
                    tracing::warn!("拒绝删除他人上传的媒体文件 url={url} actor={}", actor.uuid);
                    return;
                }
            }
            Ok(None) => {
                if !actor.is_admin() {
                    tracing::warn!("拒绝删除来源不明的媒体文件 url={url} actor={}", actor.uuid);
                    return;
                }
            }
            Err(err) => {
                tracing::error!("查询媒体文件归属失败：{err}");
                return;
            }
        }
    }

    match media_referenced(pool, url).await {
        Ok(true) => {
            tracing::info!("媒体仍被引用，跳过删除 url={url}");
            return;
        }
        Ok(false) => {}
        Err(err) => {
            tracing::error!("查询媒体引用失败 url={url}：{err}");
            return;
        }
    }
    if let Err(message) = purge_media_url(settings, pool, url).await {
        tracing::warn!("删除媒体失败 url={url}：{message}");
    }
}

// --------------------------- 空引用媒体清理 ---------------------------

async fn referenced_media_urls(pool: &SqlitePool) -> Result<HashMap<String, i64>, sqlx::Error> {
    let sources = [
        "SELECT avatar_url FROM users WHERE avatar_url LIKE '/media/%'",
        "SELECT cover_url FROM artists WHERE cover_url LIKE '/media/%'",
        "SELECT cover_url FROM albums WHERE cover_url LIKE '/media/%'",
        "SELECT audio_url FROM tracks WHERE audio_url LIKE '/media/%'",
    ];
    let mut map: HashMap<String, i64> = HashMap::new();
    for sql in sources {
        for url in sqlx::query_scalar::<_, String>(sql).fetch_all(pool).await? {
            *map.entry(url).or_insert(0) += 1;
        }
    }
    Ok(map)
}

async fn collect_disk_files(
    base: &Path,
    dir: &Path,
    out: &mut Vec<(String, i64)>,
) -> std::io::Result<()> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let mut entries = match tokio::fs::read_dir(&current).await {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        while let Some(entry) = entries.next_entry().await? {
            let meta = entry.metadata().await?;
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                let path = entry.path();
                let Ok(relative) = path.strip_prefix(base) else {
                    continue;
                };
                let relative = relative.to_string_lossy().replace('\\', "/");
                out.push((format!("/media/{relative}"), meta.len() as i64));
            }
        }
    }
    Ok(())
}

fn orphan_kind(url: &str, recorded: Option<&str>) -> String {
    if let Some(kind) = recorded {
        return kind.to_string();
    }
    match url.strip_prefix("/media/").and_then(|rest| rest.split('/').next()) {
        Some("covers") => KIND_COVER.to_string(),
        Some("avatars") => KIND_AVATAR.to_string(),
        Some("audio") => KIND_AUDIO.to_string(),
        _ => "unknown".to_string(),
    }
}

/// 扫描磁盘与 `media_files`：列出无内容引用的资源，以及被引用但文件缺失的路径。
pub async fn scan_orphan_media(
    settings: &Settings,
    pool: &SqlitePool,
) -> ApiResult<MediaOrphanScan> {
    let referenced = referenced_media_urls(pool).await?;

    let mut disk_entries = Vec::new();
    collect_disk_files(&settings.media_dir, &settings.media_dir, &mut disk_entries)
        .await
        .map_err(|err| AppError::internal(format!("扫描媒体目录失败：{err}")))?;
    let disk: HashMap<String, i64> = disk_entries.into_iter().collect();

    let records = sqlx::query_as::<_, (String, String, Option<i64>)>(
        "SELECT url, kind, size FROM media_files",
    )
    .fetch_all(pool)
    .await?;
    let records: HashMap<String, (String, i64)> = records
        .into_iter()
        .map(|(url, kind, size)| (url, (kind, size.unwrap_or(0))))
        .collect();

    let mut items = Vec::new();
    for (url, size) in &disk {
        if referenced.contains_key(url) {
            continue;
        }
        let recorded = records.get(url).map(|(kind, _)| kind.as_str());
        items.push(MediaOrphan {
            url: url.clone(),
            kind: orphan_kind(url, recorded),
            size: *size,
            exists: true,
            registered: records.contains_key(url),
        });
    }
    for (url, (kind, size)) in &records {
        if referenced.contains_key(url) || disk.contains_key(url) {
            continue;
        }
        items.push(MediaOrphan {
            url: url.clone(),
            kind: kind.clone(),
            size: *size,
            exists: false,
            registered: true,
        });
    }
    items.sort_by(|a, b| a.url.cmp(&b.url));

    let mut dangling: Vec<String> = Vec::new();
    for url in referenced.keys() {
        let exists = match resolve_media_path(settings, url) {
            Some(path) => tokio::fs::metadata(&path)
                .await
                .map(|meta| meta.is_file())
                .unwrap_or(false),
            None => false,
        };
        if !exists {
            dangling.push(url.clone());
        }
    }
    dangling.sort();

    let total_size: i64 = items.iter().filter(|item| item.exists).map(|item| item.size).sum();
    Ok(MediaOrphanScan {
        total: items.len() as i64,
        total_size,
        items,
        dangling,
    })
}

/// 清理所有无内容引用的媒体文件与登记行；被内容引用但文件缺失的只报告不删除。
pub async fn cleanup_orphan_media(
    settings: &Settings,
    pool: &SqlitePool,
) -> ApiResult<MediaCleanupOut> {
    let scan = scan_orphan_media(settings, pool).await?;
    let mut deleted_files = 0i64;
    let mut deleted_records = 0i64;
    let mut freed_bytes = 0i64;
    let mut failed = Vec::new();
    for item in scan.items {
        match purge_media_url(settings, pool, &item.url).await {
            Ok(outcome) => {
                if outcome.file_deleted {
                    deleted_files += 1;
                }
                if outcome.record_deleted {
                    deleted_records += 1;
                }
                freed_bytes += outcome.freed_bytes;
            }
            Err(message) => failed.push(MediaCleanupFailure {
                url: item.url,
                message,
            }),
        }
    }
    Ok(MediaCleanupOut {
        deleted_files,
        deleted_records,
        freed_bytes,
        failed,
    })
}

// --------------------------- 短期签名媒体链接 ---------------------------

type HmacSha256 = Hmac<Sha256>;

/// 图片签名链接有效期。
pub const IMAGE_LINK_TTL_SECONDS: i64 = 600;
/// 音频在歌曲时长之外的缓冲时间。
pub const AUDIO_LINK_EXTRA_SECONDS: i64 = 300;
/// 未知时长时的音频链接有效期。
pub const AUDIO_LINK_DEFAULT_SECONDS: i64 = 600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaLinkError {
    Missing,
    Expired,
    Invalid,
}

fn media_mac(path: &str, exp: i64, secret: &str) -> Option<HmacSha256> {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes()).ok()?;
    mac.update(path.as_bytes());
    mac.update(b"\n");
    mac.update(exp.to_string().as_bytes());
    Some(mac)
}

/// 生成带 `exp` / `sig` 的相对媒体 URL，签名绑定路径与过期时间。
pub fn sign_media_url(path: &str, ttl_seconds: i64, secret: &str) -> Option<(String, i64)> {
    if !is_internal_media_url(path) {
        return None;
    }
    let ttl = ttl_seconds.max(1);
    let exp = chrono::Utc::now().timestamp() + ttl;
    let mac = media_mac(path, exp, secret)?;
    let sig = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    Some((format!("{path}?exp={exp}&sig={sig}"), ttl))
}

/// 校验 `/media/*` 查询串里的 `exp` / `sig`。
pub fn verify_media_query(
    path: &str,
    query: Option<&str>,
    secret: &str,
) -> Result<(), MediaLinkError> {
    let query = query.ok_or(MediaLinkError::Missing)?;
    let mut exp: Option<i64> = None;
    let mut sig: Option<&str> = None;
    for pair in query.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        match key {
            "exp" => exp = value.parse::<i64>().ok(),
            "sig" => sig = Some(value),
            _ => {}
        }
    }
    let (Some(exp), Some(sig)) = (exp, sig) else {
        return Err(MediaLinkError::Missing);
    };
    if exp < chrono::Utc::now().timestamp() {
        return Err(MediaLinkError::Expired);
    }
    let Ok(raw) = URL_SAFE_NO_PAD.decode(sig) else {
        return Err(MediaLinkError::Invalid);
    };
    let mac = media_mac(path, exp, secret).ok_or(MediaLinkError::Invalid)?;
    mac.verify_slice(&raw).map_err(|_| MediaLinkError::Invalid)
}
