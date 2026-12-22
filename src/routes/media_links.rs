//! 短期媒体链接：带令牌 POST 换取带 exp/sig 的 `/media/*` 链接。

use axum::{extract::State, routing::post, Router};
use serde::{Deserialize, Serialize};

use crate::error::{ok, ApiOk, ApiResult, AppError};
use crate::extract::{ApiJson, ApiPath, OptionalUser};
use crate::media::{
    sign_media_url, AUDIO_LINK_DEFAULT_SECONDS, AUDIO_LINK_EXTRA_SECONDS, IMAGE_LINK_TTL_SECONDS,
};
use crate::services::{visible_media_path, visible_track};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/tracks/{id}/audio-link", post(track_audio_link))
        .route("/media/link", post(media_link))
}

#[derive(Debug, Serialize)]
struct MediaLinkOut {
    url: String,
    expires_in: i64,
}

#[derive(Debug, Deserialize)]
struct MediaLinkRequest {
    path: String,
}

async fn track_audio_link(
    State(state): State<AppState>,
    ApiPath(track_id): ApiPath<i64>,
    OptionalUser(user): OptionalUser,
) -> ApiResult<ApiOk<MediaLinkOut>> {
    let (track, _album) = visible_track(&state.db, track_id, user.as_ref()).await?;
    let Some(audio_url) = track.audio_url else {
        return Err(AppError::not_found("音频不存在"));
    };
    let duration_sec = track.duration_sec;
    if audio_url.starts_with("http://") || audio_url.starts_with("https://") {
        return Ok(ok(MediaLinkOut { url: audio_url, expires_in: 0 }));
    }
    let ttl = match duration_sec {
        Some(value) if value > 0.0 => value.ceil() as i64 + AUDIO_LINK_EXTRA_SECONDS,
        _ => AUDIO_LINK_DEFAULT_SECONDS,
    };
    let Some((url, expires_in)) = sign_media_url(&audio_url, ttl, &state.settings.secret_key)
    else {
        return Err(AppError::not_found("音频不存在"));
    };
    Ok(ok(MediaLinkOut { url, expires_in }))
}

async fn media_link(
    State(state): State<AppState>,
    OptionalUser(user): OptionalUser,
    ApiJson(payload): ApiJson<MediaLinkRequest>,
) -> ApiResult<ApiOk<MediaLinkOut>> {
    let path = payload.path.trim();
    if !path.starts_with("/media/")
        || path.contains("..")
        || path.contains('?')
        || path.contains('#')
    {
        return Err(AppError::validation("body.path", "不是合法的媒体路径"));
    }
    if !visible_media_path(&state.db, path, user.as_ref()).await? {
        return Err(AppError::not_found("媒体不存在"));
    }
    let Some((url, expires_in)) =
        sign_media_url(path, IMAGE_LINK_TTL_SECONDS, &state.settings.secret_key)
    else {
        return Err(AppError::validation("body.path", "不是合法的媒体路径"));
    };
    Ok(ok(MediaLinkOut { url, expires_in }))
}
