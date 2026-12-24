//! 通用文件上传：封面 / 头像 / 音频。

use axum::{
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, HeaderName},
    routing::post,
    Router,
};
use serde::Deserialize;

use crate::dto::UploadOut;
use crate::error::{ok, ApiResult, AppError};
use crate::extract::{ApiMultipart, ApiQuery, ClientInfo, CurrentUser};
use crate::media::{
    register_upload, resolve_media_path, save_field, SavedUpload, KIND_AUDIO, KIND_AVATAR,
};
use crate::services::require_admin;
use crate::state::AppState;
use crate::timeutil::{now_plus_seconds, now_text};

const IDEMPOTENCY_HEADER: &str = "idempotency-key";
const IDEMPOTENCY_KEY_MAX_CHARS: usize = 128;
const IDEMPOTENCY_RETENTION_SECONDS: i64 = 7 * 24 * 3600;

pub fn router() -> Router<AppState> {
    let limit = crate::settings::MAX_AUDIO_SIZE as usize + 64 * 1024 * 1024;
    Router::new()
        .route("/files/upload", post(upload_file).layer(DefaultBodyLimit::max(limit)))
}

#[derive(Debug, Deserialize, Default)]
struct UploadQuery {
    #[serde(default)]
    kind: Option<String>,
}

#[derive(Debug, sqlx::FromRow)]
struct IdempotentUploadRow {
    url: String,
    filename: String,
    size: i64,
    content_type: Option<String>,
    kind: String,
    md5: String,
    sha256: Option<String>,
}

impl IdempotentUploadRow {
    fn into_out(self) -> UploadOut {
        UploadOut {
            url: self.url,
            filename: self.filename,
            size: self.size.max(0) as u64,
            content_type: self.content_type,
            kind: self.kind,
            md5: self.md5,
            sha256: self.sha256.unwrap_or_default(),
        }
    }
}

fn idempotency_key(headers: &HeaderMap) -> ApiResult<Option<String>> {
    let name = HeaderName::from_static(IDEMPOTENCY_HEADER);
    let Some(value) = headers.get(name) else {
        return Ok(None);
    };
    let text = value
        .to_str()
        .map_err(|_| AppError::validation("header.Idempotency-Key", "不是合法的文本"))?
        .trim();
    if text.is_empty() {
        return Ok(None);
    }
    if text.chars().count() > IDEMPOTENCY_KEY_MAX_CHARS {
        return Err(AppError::validation(
            "header.Idempotency-Key",
            format!("长度不能超过 {IDEMPOTENCY_KEY_MAX_CHARS} 个字符"),
        ));
    }
    Ok(Some(text.to_string()))
}

async fn find_idempotent_upload(
    state: &AppState,
    user_id: i64,
    key: &str,
) -> ApiResult<Option<IdempotentUploadRow>> {
    let row = sqlx::query_as::<_, IdempotentUploadRow>(
        "SELECT url, filename, size, content_type, kind, md5, sha256
         FROM upload_idempotency WHERE user_id = ? AND idem_key = ?",
    )
    .bind(user_id)
    .bind(key)
    .fetch_optional(&state.db)
    .await?;
    Ok(row)
}

async fn discard_unregistered_upload(state: &AppState, upload: &SavedUpload) {
    let Some(path) = resolve_media_path(&state.settings, &upload.url) else {
        return;
    };
    if let Err(err) = tokio::fs::remove_file(&path).await {
        if err.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!("清理上传文件失败 {}：{err}", path.display());
        }
    }
}

fn is_unique_violation(err: &sqlx::Error) -> bool {
    match err {
        sqlx::Error::Database(db) => {
            matches!(db.code().as_deref(), Some("1555" | "2067"))
                || db.message().contains("UNIQUE constraint")
        }
        _ => false,
    }
}

async fn upload_file(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: ClientInfo,
    ApiQuery(query): ApiQuery<UploadQuery>,
    headers: HeaderMap,
    ApiMultipart(mut multipart): ApiMultipart,
) -> ApiResult<crate::error::ApiOk<UploadOut>> {
    let kind = query.kind.unwrap_or_else(|| "cover".to_string());
    if kind != KIND_AVATAR {
        require_admin(&user)?;
    }
    let idem_key = idempotency_key(&headers)?;

    if let Some(key) = idem_key.as_deref() {
        if let Some(record) = find_idempotent_upload(&state, user.id, key).await? {
            return Ok(ok(record.into_out()));
        }
    }

    // 上传频率与并发限制只针对普通用户；admin/root 可能有批量上传需求，直接放行。
    let _upload_slot = if user.is_admin() {
        None
    } else {
        state.check_upload_throttle(&client.ip).await?;
        Some(state.acquire_upload_slot()?)
    };
    let room = state.upload_room().await?;

    let mut saved = None;
    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|err| AppError::bad_request(format!("上传表单解析失败：{err}")))?
    {
        if field.name() == Some("file") && saved.is_none() {
            saved = Some(save_field(&mut field, &kind, &state.settings, room).await?);
        }
    }
    let Some(upload) = saved else {
        return Err(AppError::bad_request("缺少上传文件"));
    };

    // 音频上传前先查重：避免重复上传后在建设歌曲时 409，留下无人引用的孤儿文件。
    // 同时检查 SHA-256（新）与 MD5（旧数据兼容）。
    if upload.kind == KIND_AUDIO {
        let existing = sqlx::query_as::<_, (i64, String)>(
            "SELECT id, title FROM tracks WHERE file_md5 = ? OR file_sha256 = ? LIMIT 1",
        )
        .bind(&upload.md5)
        .bind(&upload.sha256)
        .fetch_optional(&state.db)
        .await?;
        if let Some((id, title)) = existing {
            discard_unregistered_upload(&state, &upload).await;
            return Err(AppError::conflict(format!(
                "相同音频已存在：{title}（歌曲 ID {id}）"
            )));
        }
    }

    let mut tx = crate::sqlutil::begin_write(&state.db).await?;
    if let Err(err) = register_upload(&mut *tx, &upload, &user).await {
        drop(tx);
        discard_unregistered_upload(&state, &upload).await;
        return Err(AppError::from(err));
    }
    if let Some(key) = idem_key.as_deref() {
        let now = now_text();
        let cutoff = now_plus_seconds(-IDEMPOTENCY_RETENTION_SECONDS);
        let insert = async {
            sqlx::query("DELETE FROM upload_idempotency WHERE created_at < ?")
                .bind(&cutoff)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "INSERT INTO upload_idempotency
                 (user_id, idem_key, kind, url, filename, size, content_type, md5, sha256, created_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(user.id)
            .bind(key)
            .bind(&upload.kind)
            .bind(&upload.url)
            .bind(&upload.filename)
            .bind(upload.size as i64)
            .bind(&upload.content_type)
            .bind(&upload.md5)
            .bind(&upload.sha256)
            .bind(&now)
            .execute(&mut *tx)
            .await?;
            Ok::<(), sqlx::Error>(())
        }
        .await;
        if let Err(err) = insert {
            drop(tx);
            discard_unregistered_upload(&state, &upload).await;
            if is_unique_violation(&err) {
                if let Some(record) = find_idempotent_upload(&state, user.id, key).await? {
                    return Ok(ok(record.into_out()));
                }
            }
            return Err(AppError::from(err));
        }
    }
    tx.commit().await?;
    state.metrics.record_upload(upload.size);

    tracing::info!("上传文件 user={} kind={} size={}", user.uuid, upload.kind, upload.size);
    Ok(ok(UploadOut {
        url: upload.url,
        filename: upload.filename,
        size: upload.size,
        content_type: upload.content_type,
        kind: upload.kind,
        md5: upload.md5,
        sha256: upload.sha256,
    }))
}
