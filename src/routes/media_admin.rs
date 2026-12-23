//! 媒体资源清理（仅管理员）：检测并清理无内容引用的媒体资源。

use axum::{extract::State, routing::get, Router};

use crate::dto::{MediaCleanupOut, MediaOrphanScan};
use crate::error::{ok, ApiOk, ApiResult};
use crate::extract::CurrentUser;
use crate::media::{cleanup_orphan_media, scan_orphan_media};
use crate::services::require_admin;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/media/orphans", get(list_orphans).delete(cleanup_orphans))
}

async fn list_orphans(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<ApiOk<MediaOrphanScan>> {
    require_admin(&user)?;
    Ok(ok(scan_orphan_media(&state.settings, &state.db).await?))
}

async fn cleanup_orphans(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<ApiOk<MediaCleanupOut>> {
    require_admin(&user)?;
    let outcome = cleanup_orphan_media(&state.settings, &state.db).await?;
    tracing::info!(
        "清理空引用媒体 files={} records={} freed={} failed={} by={}",
        outcome.deleted_files,
        outcome.deleted_records,
        outcome.freed_bytes,
        outcome.failed.len(),
        user.uuid
    );
    Ok(ok(outcome))
}
