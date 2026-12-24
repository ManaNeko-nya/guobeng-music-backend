//! 艺人接口：列表/搜索、详情、参与歌曲、创建与维护。

use axum::{
    extract::State,
    routing::get,
    Router,
};
use serde::Deserialize;

use crate::cursor::{self, Cursor, CursorKey, Direction};
use crate::dto::{ArtistBrief, ArtistDetail, Page, TrackWithAlbum};
use crate::error::{ok, ApiResult, AppError};
use crate::extract::{ApiJson, ApiPath, ApiQuery, CurrentUser, OptionalUser, Pagination};
use crate::hydrate;
use crate::media::delete_media_file;
use crate::models::ArtistRow;
use crate::payload::{validate_media_url, ArtistCreate, ArtistUpdate};
use crate::repo::{ARTIST_SELECT, ALBUM_SELECT, TRACK_SELECT};
use crate::services::{artist_or_404, require_admin, visible_album_clause};
use crate::sqlutil::{bind_all, Param};
use crate::state::AppState;
use crate::timeutil::now_text;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/artists", get(list_artists).post(create_artist))
        .route("/artists/{artist_id}", get(get_artist).patch(update_artist).delete(delete_artist))
        .route("/artists/{artist_id}/tracks", get(artist_tracks))
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct ArtistQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub field: Option<String>,
    #[serde(default, rename = "match")]
    pub match_mode: Option<String>,
    #[serde(default)]
    pub sort: Option<String>,
    #[serde(default)]
    pub cursor: Option<String>,
}

fn briefs(rows: &[ArtistRow]) -> Vec<ArtistBrief> {
    rows.iter().map(ArtistBrief::from).collect()
}

/// fuzzy 检索：名称优先、简介其次；低于匹配率下限的直接丢弃。
async fn query_artists_relaxed(
    state: &AppState,
    pagination: Pagination,
    field: Option<crate::search::Field>,
    keyword: &str,
) -> ApiResult<Page<ArtistBrief>> {
    let chars = crate::search::effective_chars(keyword);
    if chars.is_empty() {
        return Ok(Page::new(Vec::new(), 0, pagination.page, pagination.page_size));
    }
    let tokens = crate::search::tokenize(keyword);

    let score = crate::search::artist_score("ar", field, keyword);
    let sql = format!(
        "{ARTIST_SELECT} WHERE ({}) > 0 ORDER BY ar.id DESC LIMIT {}",
        score.expr,
        state.settings.search_max_candidates
    );
    let params: Vec<Param> = score.params.iter().cloned().map(Param::Text).collect();
    let rows = match tokio::time::timeout(
        std::time::Duration::from_secs(5),
        bind_all(sqlx::query_as::<_, ArtistRow>(sqlx::AssertSqlSafe(sql.as_str())), &params).fetch_all(&state.db),
    )
    .await
    {
        Ok(result) => result?,
        Err(_) => {
            tracing::warn!("艺人搜索超时，已返回空页");
            return Ok(Page::new(Vec::new(), 0, pagination.page, pagination.page_size));
        }
    };

    let mut ranked: Vec<(crate::search::Rank, &ArtistRow)> = Vec::new();
    for row in &rows {
        let secondary = row.bio.as_deref().unwrap_or("");
        if let Some(rank) = crate::search::rank(&chars, &tokens, field, &row.name, secondary) {
            ranked.push((rank, row));
        }
    }
    ranked.sort_by(|a, b| a.0.order(&b.0).then(b.1.id.cmp(&a.1.id)));

    let total = ranked.len() as i64;
    let start = pagination.offset().max(0) as usize;
    let items: Vec<ArtistBrief> = ranked
        .iter()
        .skip(start)
        .take(pagination.page_size.max(0) as usize)
        .map(|(_, row)| ArtistBrief::from(*row))
        .collect();
    Ok(Page::new(items, total, pagination.page, pagination.page_size))
}

pub(crate) async fn query_artists(
    state: &AppState,
    pagination: Pagination,
    query: ArtistQuery,
) -> ApiResult<Page<ArtistBrief>> {
    let field = crate::search::parse_field(crate::search::Scope::Artist, query.field.as_deref())?;
    let mode = crate::search::parse_match(query.match_mode.as_deref())?;
    let keyword = query.q.trim().to_string();
    let sort = query.sort.as_deref().unwrap_or("name");

    let cursor = cursor::parse_cursor(query.cursor.as_deref())?;
    let apply_keyword = !keyword.is_empty();
    if apply_keyword && mode == crate::search::MatchMode::Fuzzy {
        if cursor.is_some() {
            return Err(AppError::validation(
                "query.cursor",
                "fuzzy 搜索不支持 cursor 分页，请使用 page 分页",
            ));
        }
        // 空结果就是空结果，不再退回默认列表。
        return query_artists_relaxed(state, pagination, field, &keyword).await;
    }

    let (filter, params) = if apply_keyword {
        let clause = crate::search::artist_clause(field, mode, &keyword);
        (
            format!("WHERE {}", clause.sql),
            clause.params.into_iter().map(Param::Text).collect(),
        )
    } else {
        (String::new(), Vec::new())
    };

    let count_sql = format!("SELECT COUNT(*) FROM artists ar {filter}");
    let total = bind_all(sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(count_sql.as_str())), &params)
        .fetch_one(&state.db)
        .await?;

    let (order, key_expr, direction) = match sort {
        "created_at" => ("ar.created_at DESC, ar.id DESC", "ar.created_at", Direction::Desc),
        "albums" => (
            "album_count DESC, ar.id DESC",
            "(SELECT COUNT(DISTINCT aa.album_id) FROM album_artists aa WHERE aa.artist_id = ar.id)",
            Direction::Desc,
        ),
        _ => ("ar.name ASC, ar.id ASC", "ar.name", Direction::Asc),
    };
    let key_kind = if sort == "albums" { "int" } else { "text" };
    let mut page_sql = format!("{ARTIST_SELECT}");
    let mut where_sql = filter;
    let mut page_params = params;
    let mut has_more = false;
    if let Some(cursor) = cursor.as_ref() {
        cursor.validate_kind(key_kind)?;
        let condition =
            cursor::keyset_condition(key_expr, "ar.id", direction, cursor, &mut page_params)?;
        if where_sql.is_empty() {
            where_sql = format!("WHERE {condition}");
        } else {
            where_sql.push_str(" AND ");
            where_sql.push_str(&condition);
        }
        page_sql.push_str(&format!(" {where_sql} ORDER BY {order} LIMIT ?"));
        page_params.push(Param::Int(pagination.page_size + 1));
    } else {
        page_sql.push_str(&format!(" {where_sql} ORDER BY {order} LIMIT ? OFFSET ?"));
        page_params.push(Param::Int(pagination.page_size + 1));
        page_params.push(Param::Int(pagination.offset()));
    }
    let mut rows = bind_all(sqlx::query_as::<_, ArtistRow>(sqlx::AssertSqlSafe(page_sql.as_str())), &page_params)
        .fetch_all(&state.db)
        .await?;
    if rows.len() as i64 > pagination.page_size {
        rows.truncate(pagination.page_size.max(0) as usize);
        has_more = true;
    }
    let next_cursor = if has_more {
        rows.last().map(|last| {
            let key = match sort {
                "created_at" => CursorKey::Text(last.created_at.clone()),
                "albums" => CursorKey::Int(last.album_count),
                _ => CursorKey::Text(last.name.clone()),
            };
            Cursor::new(last.id, key).encode()
        })
    } else {
        None
    };

    Ok(Page::new(
        briefs(&rows),
        total,
        pagination.page,
        pagination.page_size,
    )
    .with_cursor(next_cursor))
}

async fn list_artists(
    State(state): State<AppState>,
    pagination: Pagination,
    ApiQuery(query): ApiQuery<ArtistQuery>,
) -> ApiResult<crate::error::ApiOk<Page<ArtistBrief>>> {
    Ok(ok(query_artists(&state, pagination, query).await?))
}

async fn artist_albums(
    state: &AppState,
    artist_id: i64,
    user: Option<&crate::models::UserRow>,
) -> ApiResult<Vec<crate::dto::AlbumBrief>> {
    let clause = visible_album_clause("al", user);
    let sql = format!(
        "{ALBUM_SELECT}
         WHERE al.id IN (SELECT album_id FROM album_artists WHERE artist_id = ?)
           AND {}
         ORDER BY al.release_date DESC, al.id DESC",
        clause.sql
    );
    let mut query = sqlx::query_as::<_, crate::models::AlbumRow>(sqlx::AssertSqlSafe(sql.as_str())).bind(artist_id);
    for value in clause.binds {
        query = query.bind(value);
    }
    let rows = query.fetch_all(&state.db).await?;
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let mut albums = hydrate::albums_brief(&state.db, &ids).await?;
    Ok(rows.into_iter().filter_map(|row| albums.remove(&row.id)).collect())
}

async fn get_artist(
    State(state): State<AppState>,
    ApiPath(artist_id): ApiPath<i64>,
    OptionalUser(user): OptionalUser,
) -> ApiResult<crate::error::ApiOk<ArtistDetail>> {
    let artist = artist_or_404(&state.db, artist_id).await?;
    let albums = artist_albums(&state, artist.id, user.as_ref()).await?;
    Ok(ok(ArtistDetail {
        base: ArtistBrief::from(&artist),
        albums,
    }))
}

async fn artist_tracks(
    State(state): State<AppState>,
    ApiPath(artist_id): ApiPath<i64>,
    OptionalUser(user): OptionalUser,
    pagination: Pagination,
    ApiQuery(query): ApiQuery<TrackQuery>,
) -> ApiResult<crate::error::ApiOk<Page<TrackWithAlbum>>> {
    artist_or_404(&state.db, artist_id).await?;
    let clause = visible_album_clause("al", user.as_ref());

    let filter = format!(
        "WHERE {} AND t.id IN (SELECT track_id FROM track_artists WHERE artist_id = ?)",
        clause.sql
    );
    let count_sql = format!("SELECT COUNT(*) FROM tracks t JOIN albums al ON al.id = t.album_id {filter}");
    let mut count_query = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(count_sql.as_str()));
    for value in &clause.binds {
        count_query = count_query.bind(value);
    }
    let total = count_query.bind(artist_id).fetch_one(&state.db).await?;

    let order = if query.sort.as_deref() == Some("title") {
        "t.title ASC, t.id ASC"
    } else {
        "al.release_date DESC, t.order_index ASC, t.id ASC"
    };
    let sql = format!(
        "{TRACK_SELECT} JOIN albums al ON al.id = t.album_id {filter} ORDER BY {order} LIMIT ? OFFSET ?"
    );
    let mut page_query = sqlx::query_as::<_, crate::models::TrackRow>(sqlx::AssertSqlSafe(sql.as_str()));
    for value in &clause.binds {
        page_query = page_query.bind(value);
    }
    let rows = page_query
        .bind(artist_id)
        .bind(pagination.page_size)
        .bind(pagination.offset())
        .fetch_all(&state.db)
        .await?;

    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let mut tracks = hydrate::tracks_with_album(&state.db, &ids).await?;
    let items = ids.iter().filter_map(|id| tracks.remove(id)).collect();
    Ok(ok(Page::new(items, total, pagination.page, pagination.page_size)))
}

#[derive(Debug, Deserialize, Default)]
struct TrackQuery {
    #[serde(default)]
    sort: Option<String>,
}

async fn create_artist(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    ApiJson(payload): ApiJson<ArtistCreate>,
) -> ApiResult<crate::error::ApiOk<ArtistDetail>> {
    require_admin(&user)?;

    let name = payload.name.trim().to_string();
    if name.is_empty() {
        return Err(AppError::bad_request("艺人名称不能为空"));
    }
    if name.chars().count() > 255 {
        return Err(AppError::validation("body.name", "长度不能超过 255 个字符"));
    }
    let exists: Option<i64> = sqlx::query_scalar("SELECT id FROM artists WHERE name = ?")
        .bind(&name)
        .fetch_optional(&state.db)
        .await?;
    if exists.is_some() {
        return Err(AppError::conflict("已存在同名艺人"));
    }

    let cover = match payload.cover_url.as_deref() {
        Some(value) => validate_media_url("body.cover_url", value)?,
        None => None,
    };
    let bio = payload
        .bio
        .as_deref()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let now = now_text();

    let artist_id: i64 = sqlx::query_scalar(
        "INSERT INTO artists (name, cover_url, bio, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?) RETURNING id",
    )
    .bind(&name)
    .bind(&cover)
    .bind(&bio)
    .bind(&now)
    .bind(&now)
    .fetch_one(&state.db)
    .await?;

    let artist = artist_or_404(&state.db, artist_id).await?;
    tracing::info!("创建艺人 id={} name={} by={}", artist.id, artist.name, user.uuid);
    Ok(ok(ArtistDetail {
        base: ArtistBrief::from(&artist),
        albums: Vec::new(),
    }))
}

async fn update_artist(
    State(state): State<AppState>,
    ApiPath(artist_id): ApiPath<i64>,
    CurrentUser(user): CurrentUser,
    ApiJson(payload): ApiJson<ArtistUpdate>,
) -> ApiResult<crate::error::ApiOk<ArtistDetail>> {
    require_admin(&user)?;
    let artist = artist_or_404(&state.db, artist_id).await?;
    let old_cover = artist.cover_url.clone();
    let mut cover_changed = false;

    let mut name = artist.name.clone();
    let mut cover = artist.cover_url.clone();
    let mut bio = artist.bio.clone();

    if let Some(value) = payload.name {
        let value = value.ok_or_else(|| AppError::bad_request("艺人名称不能为空"))?;
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err(AppError::bad_request("艺人名称不能为空"));
        }
        if trimmed.chars().count() > 255 {
            return Err(AppError::validation("body.name", "长度不能超过 255 个字符"));
        }
        let clash: Option<i64> =
            sqlx::query_scalar("SELECT id FROM artists WHERE name = ? AND id != ?")
                .bind(trimmed)
                .bind(artist.id)
                .fetch_optional(&state.db)
                .await?;
        if clash.is_some() {
            return Err(AppError::conflict("已存在同名艺人"));
        }
        name = trimmed.chars().take(255).collect();
    }
    if let Some(value) = payload.cover_url {
        cover = match value.as_deref() {
            Some(raw) => validate_media_url("body.cover_url", raw)?,
            None => None,
        };
        if cover != old_cover {
            cover_changed = true;
        }
    }
    if let Some(value) = payload.bio {
        bio = value
            .map(|raw| raw.trim().to_string())
            .filter(|value| !value.is_empty());
    }

    sqlx::query(
        "UPDATE artists SET name = ?, cover_url = ?, bio = ?, updated_at = ? WHERE id = ?",
    )
    .bind(&name)
    .bind(&cover)
    .bind(&bio)
    .bind(now_text())
    .bind(artist.id)
    .execute(&state.db)
    .await?;

    if cover_changed {
        delete_media_file(&state.settings, &state.db, old_cover.as_ref(), &user, false).await;
    }

    let artist = artist_or_404(&state.db, artist_id).await?;
    let albums = artist_albums(&state, artist.id, Some(&user)).await?;
    Ok(ok(ArtistDetail {
        base: ArtistBrief::from(&artist),
        albums,
    }))
}

async fn delete_artist(
    State(state): State<AppState>,
    ApiPath(artist_id): ApiPath<i64>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<crate::error::ApiOk<serde_json::Value>> {
    require_admin(&user)?;
    let artist = artist_or_404(&state.db, artist_id).await?;

    let mut tx = crate::sqlutil::begin_write(&state.db).await?;
    let album_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM albums WHERE artist_id = ?")
        .bind(artist.id)
        .fetch_one(&mut *tx)
        .await?;
    if album_count > 0 {
        return Err(AppError::conflict(format!(
            "仍有 {album_count} 张专辑以该艺人为主艺人，请先更改专辑主艺人后再删除"
        )));
    }
    sqlx::query("DELETE FROM artists WHERE id = ?")
        .bind(artist.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    if let Some(cover) = artist.cover_url.as_ref() {
        delete_media_file(&state.settings, &state.db, Some(cover), &user, false).await;
    }
    tracing::info!("删除艺人 id={} by={}", artist_id, user.uuid);
    Ok(ok(serde_json::json!({ "deleted": artist_id })))
}
