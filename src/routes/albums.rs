//! 专辑接口：列表/搜索/推荐、详情、创建与维护。

use axum::{
    extract::State,
    routing::get,
    Router,
};
use rand::{rngs::StdRng, seq::SliceRandom, SeedableRng};
use serde::Deserialize;

use crate::cursor::{self, Cursor, CursorKey, Direction};
use crate::dto::{AlbumBrief, AlbumDetail, Page};
use crate::error::{ok, ApiResult, AppError};
use crate::extract::{
    ApiJson, ApiPath, ApiQuery, ClientInfo, CurrentUser, OptionalUser, Pagination,
};
use crate::hydrate;
use crate::media::delete_media_file;
use crate::models::AlbumRow;
use crate::payload::{
    normalize_tags, parse_release_date, validate_media_url, AlbumCreate, AlbumUpdate,
};
use crate::repo::{list_tracks, ALBUM_SELECT};
use crate::services::{
    admin_flag, dedup_ids, require_admin, set_album_tags, sync_album_artists, visible_album,
};
use crate::sqlutil::{bind_all, Param};
use crate::state::AppState;
use crate::timeutil::now_text;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/albums", get(list_albums).post(create_album))
        .route("/albums/search", get(search_albums))
        .route("/albums/recommendations", get(recommendations))
        .route("/albums/{album_id}", get(get_album).patch(update_album).delete(delete_album))
}

#[derive(Debug, Deserialize, Default)]
pub(crate) struct AlbumQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub field: Option<String>,
    #[serde(default, rename = "match")]
    pub match_mode: Option<String>,
    #[serde(default)]
    pub sort: Option<String>,
    #[serde(default)]
    pub artist_id: Option<i64>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub year: Option<i64>,
    #[serde(default)]
    pub album_type: Option<String>,
    #[serde(default)]
    pub cursor: Option<String>,
}

struct AlbumFilter {
    sql: String,
    params: Vec<Param>,
}

fn build_filter(
    alias: &str,
    query: &AlbumQuery,
    search: Option<crate::search::Clause>,
    admin: i64,
) -> AlbumFilter {
    let mut sql = format!("WHERE ({alias}.is_public = 1 OR ? = 1)");
    let mut params = vec![Param::Int(admin)];

    if let Some(search) = search {
        sql.push_str(" AND ");
        sql.push_str(&search.sql);
        params.extend(search.params.into_iter().map(Param::Text));
    }
    if let Some(artist_id) = query.artist_id {
        sql.push_str(&format!(
            " AND {alias}.id IN (SELECT album_id FROM album_artists WHERE artist_id = ?)"
        ));
        params.push(Param::Int(artist_id));
    }
    if let Some(tag) = query.tag.as_deref().map(str::trim).filter(|tag| !tag.is_empty()) {
        sql.push_str(&format!(
            " AND EXISTS (SELECT 1 FROM album_tags t WHERE t.album_id = {alias}.id AND t.name = ?)"
        ));
        params.push(Param::Text(tag.to_string()));
    }
    if let Some(year) = query.year {
        sql.push_str(&format!(" AND {alias}.release_year = ?"));
        params.push(Param::Int(year));
    }
    if let Some(album_type) = query
        .album_type
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        sql.push_str(&format!(" AND {alias}.album_type = ?"));
        params.push(Param::Text(album_type.to_string()));
    }
    AlbumFilter { sql, params }
}

/// fuzzy 候选行：只取排序需要的文本。
#[derive(sqlx::FromRow)]
struct AlbumCandidate {
    id: i64,
    title: String,
    description: String,
    album_tags: String,
    artist_names: String,
}

/// fuzzy 检索：标题优先、标签等次要字段其次；低于匹配率下限的直接丢弃。
async fn query_albums_relaxed(
    state: &AppState,
    pagination: Pagination,
    user: Option<&crate::models::UserRow>,
    query: &AlbumQuery,
    field: Option<crate::search::Field>,
    keyword: &str,
) -> ApiResult<Page<AlbumBrief>> {
    let chars = crate::search::effective_chars(keyword);
    if chars.is_empty() {
        return Ok(Page::new(Vec::new(), 0, pagination.page, pagination.page_size));
    }
    let tokens = crate::search::tokenize(keyword);

    let score = crate::search::album_score("al2", field, keyword);
    let filter = build_filter("al2", query, None, admin_flag(user));
    let sql = format!(
        "SELECT al2.id AS id, al2.title AS title, COALESCE(al2.description, '') AS description,
                COALESCE((SELECT group_concat(name, ' ') FROM album_tags WHERE album_id = al2.id), '') AS album_tags,
                COALESCE((SELECT group_concat(a.name, ' ') FROM album_artists aa
                          JOIN artists a ON a.id = aa.artist_id
                          WHERE aa.album_id = al2.id), '') AS artist_names
         FROM albums al2 {} AND ({}) > 0
         ORDER BY al2.id DESC LIMIT {}",
        filter.sql,
        score.expr,
        state.settings.search_max_candidates
    );
    let mut params = filter.params;
    params.extend(score.params.iter().cloned().map(Param::Text));
    let rows = match tokio::time::timeout(
        std::time::Duration::from_secs(5),
        bind_all(sqlx::query_as::<_, AlbumCandidate>(sqlx::AssertSqlSafe(sql.as_str())), &params).fetch_all(&state.db),
    )
    .await
    {
        Ok(result) => result?,
        Err(_) => {
            tracing::warn!("专辑搜索超时，已返回空页");
            return Ok(Page::new(Vec::new(), 0, pagination.page, pagination.page_size));
        }
    };

    let mut ranked: Vec<(crate::search::Rank, i64)> = Vec::new();
    for row in rows {
        let secondary = match field {
            Some(crate::search::Field::Description) => row.description.clone(),
            Some(crate::search::Field::Tag) => row.album_tags.clone(),
            _ => format!("{} {} {}", row.description, row.album_tags, row.artist_names),
        };
        if let Some(rank) = crate::search::rank(&chars, &tokens, field, &row.title, &secondary) {
            ranked.push((rank, row.id));
        }
    }
    ranked.sort_by(|a, b| a.0.order(&b.0).then(b.1.cmp(&a.1)));

    let total = ranked.len() as i64;
    let start = pagination.offset().max(0) as usize;
    let ids: Vec<i64> = ranked
        .iter()
        .skip(start)
        .take(pagination.page_size.max(0) as usize)
        .map(|(_, id)| *id)
        .collect();
    let mut albums = hydrate::albums_brief(&state.db, &ids).await?;
    let items = ids.iter().filter_map(|id| albums.remove(id)).collect();
    Ok(Page::new(items, total, pagination.page, pagination.page_size))
}

pub(crate) async fn query_albums(
    state: &AppState,
    pagination: Pagination,
    user: Option<&crate::models::UserRow>,
    query: AlbumQuery,
) -> ApiResult<Page<AlbumBrief>> {
    let field = crate::search::parse_field(crate::search::Scope::Album, query.field.as_deref())?;
    let mode = crate::search::parse_match(query.match_mode.as_deref())?;
    let keyword = query.q.trim().to_string();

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
        return query_albums_relaxed(state, pagination, user, &query, field, &keyword).await;
    }

    let search = if apply_keyword {
        Some(crate::search::album_clause(field, mode, &keyword))
    } else {
        None
    };
    let filter = build_filter("al", &query, search, admin_flag(user));
    let count_sql = format!("SELECT COUNT(*) FROM albums al {}", filter.sql);
    let total = bind_all(sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(count_sql.as_str())), &filter.params)
        .fetch_one(&state.db)
        .await?;

    let sort = query.sort.as_deref().unwrap_or("updated_at");
    let (order, key_expr) = match sort {
        "created_at" => ("al.created_at DESC, al.id DESC", "al.created_at"),
        "views" => ("al.view_count DESC, al.id DESC", "al.view_count"),
        "score" => ("COALESCE(al.score, -1.0) DESC, al.id DESC", "COALESCE(al.score, -1.0)"),
        "release" => (
            "COALESCE(al.release_date, '') DESC, al.id DESC",
            "COALESCE(al.release_date, '')",
        ),
        "title" => ("al.title DESC, al.id DESC", "al.title"),
        _ => ("al.updated_at DESC, al.id DESC", "al.updated_at"),
    };
    let key_kind = match sort {
        "views" => "int",
        "score" => "float",
        _ => "text",
    };
    let mut page_sql = format!("{ALBUM_SELECT} {}", filter.sql);
    let mut params = filter.params;
    if let Some(cursor) = cursor.as_ref() {
        cursor.validate_kind(key_kind)?;
        let condition =
            cursor::keyset_condition(key_expr, "al.id", Direction::Desc, cursor, &mut params)?;
        page_sql.push_str(" AND ");
        page_sql.push_str(&condition);
        page_sql.push_str(&format!(" ORDER BY {order} LIMIT ?"));
        params.push(Param::Int(pagination.page_size + 1));
    } else {
        page_sql.push_str(&format!(" ORDER BY {order} LIMIT ? OFFSET ?"));
        params.push(Param::Int(pagination.page_size + 1));
        params.push(Param::Int(pagination.offset()));
    }
    let mut rows = bind_all(sqlx::query_as::<_, AlbumRow>(sqlx::AssertSqlSafe(page_sql.as_str())), &params)
        .fetch_all(&state.db)
        .await?;
    let mut has_more = false;
    if rows.len() as i64 > pagination.page_size {
        rows.truncate(pagination.page_size.max(0) as usize);
        has_more = true;
    }
    let next_cursor = if has_more {
        rows.last().map(|last| {
            let key = match sort {
                "created_at" => CursorKey::Text(last.created_at.clone()),
                "views" => CursorKey::Int(last.view_count),
                "score" => CursorKey::Float(last.score.unwrap_or(-1.0)),
                "release" => CursorKey::Text(last.release_date.clone().unwrap_or_default()),
                "title" => CursorKey::Text(last.title.clone()),
                _ => CursorKey::Text(last.updated_at.clone()),
            };
            Cursor::new(last.id, key).encode()
        })
    } else {
        None
    };

    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let mut albums = hydrate::albums_brief(&state.db, &ids).await?;
    let items = ids.iter().filter_map(|id| albums.remove(id)).collect();
    Ok(Page::new(items, total, pagination.page, pagination.page_size).with_cursor(next_cursor))
}

async fn list_albums(
    State(state): State<AppState>,
    pagination: Pagination,
    OptionalUser(user): OptionalUser,
    ApiQuery(query): ApiQuery<AlbumQuery>,
) -> ApiResult<crate::error::ApiOk<Page<AlbumBrief>>> {
    Ok(ok(query_albums(&state, pagination, user.as_ref(), query).await?))
}

async fn search_albums(
    State(state): State<AppState>,
    pagination: Pagination,
    OptionalUser(user): OptionalUser,
    ApiQuery(query): ApiQuery<AlbumQuery>,
) -> ApiResult<crate::error::ApiOk<Page<AlbumBrief>>> {
    Ok(ok(query_albums(&state, pagination, user.as_ref(), query).await?))
}

#[derive(Debug, Deserialize, Default)]
struct RecommendationQuery {
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    seed: Option<i64>,
    #[serde(default)]
    exclude: Option<String>,
}

async fn recommendations(
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<RecommendationQuery>,
) -> ApiResult<crate::error::ApiOk<Vec<AlbumBrief>>> {
    let limit = query.limit.unwrap_or(12).clamp(1, 50);
    let exclude: Vec<i64> = query
        .exclude
        .as_deref()
        .unwrap_or("")
        .split(',')
        .filter_map(|part| part.trim().parse::<i64>().ok())
        .collect();

    let mut sql = String::from("SELECT id FROM albums WHERE is_public = 1");
    let mut params = Vec::new();
    if !exclude.is_empty() {
        let marks = crate::sqlutil::placeholders(exclude.len());
        sql.push_str(&format!(" AND id NOT IN ({marks})"));
        params.extend(exclude.iter().copied().map(Param::Int));
    }
    let mut ids: Vec<i64> = bind_all(sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql.as_str())), &params)
        .fetch_all(&state.db)
        .await?;
    if ids.is_empty() {
        return Ok(ok(Vec::new()));
    }

    let take = (limit as usize).min(ids.len());
    match query.seed {
        Some(seed) => {
            let mut rng = StdRng::seed_from_u64(seed as u64);
            ids.shuffle(&mut rng);
        }
        None => {
            let mut rng = rand::thread_rng();
            ids.shuffle(&mut rng);
        }
    }
    ids.truncate(take);

    let mut albums = hydrate::albums_brief(&state.db, &ids).await?;
    Ok(ok(ids.iter().filter_map(|id| albums.remove(id)).collect()))
}

async fn album_detail(state: &AppState, album: &AlbumRow) -> ApiResult<AlbumDetail> {
    let mut albums = hydrate::albums_brief(&state.db, &[album.id]).await?;
    let brief = albums
        .remove(&album.id)
        .ok_or_else(|| AppError::not_found("专辑不存在"))?;
    let rows = list_tracks(&state.db, album.id).await?;
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let mut tracks_map = hydrate::tracks_out(&state.db, &ids).await?;
    let tracks = ids.iter().filter_map(|id| tracks_map.remove(id)).collect();

    Ok(AlbumDetail {
        base: brief,
        tracks,
    })
}

#[derive(Debug, Deserialize, Default)]
struct DetailQuery {
    #[serde(default)]
    count_view: Option<bool>,
}

async fn get_album(
    State(state): State<AppState>,
    ApiPath(album_id): ApiPath<i64>,
    client: ClientInfo,
    OptionalUser(user): OptionalUser,
    ApiQuery(query): ApiQuery<DetailQuery>,
) -> ApiResult<crate::error::ApiOk<AlbumDetail>> {
    let album = visible_album(&state.db, album_id, user.as_ref()).await?;
    if query.count_view.unwrap_or(true) && state.view_dedup.should_count(album.id, &client.ip) {
        sqlx::query("UPDATE albums SET view_count = view_count + 1 WHERE id = ?")
            .bind(album.id)
            .execute(&state.db)
            .await?;
    }
    Ok(ok(album_detail(&state, &album).await?))
}

async fn create_album(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    ApiJson(payload): ApiJson<AlbumCreate>,
) -> ApiResult<crate::error::ApiOk<AlbumDetail>> {
    require_admin(&user)?;

    let artist = crate::repo::fetch_artist(&state.db, payload.artist_id)
        .await?
        .ok_or_else(|| AppError::not_found("艺人不存在"))?;

    let title = payload.title.trim().to_string();
    if title.is_empty() {
        return Err(AppError::bad_request("专辑标题不能为空"));
    }
    if title.chars().count() > 255 {
        return Err(AppError::validation("body.title", "长度不能超过 255 个字符"));
    }
    let cover = match payload.cover_url.as_deref() {
        Some(value) => validate_media_url("body.cover_url", value)?,
        None => None,
    };
    if let Some(score) = payload.score {
        if !(0.0..=10.0).contains(&score) {
            return Err(AppError::validation("body.score", "必须在 0-10 之间"));
        }
    }

    let release_date = match payload.release_date.as_deref() {
        Some(raw) => parse_release_date("body.release_date", raw)?,
        None => None,
    };
    let release_year = match &release_date {
        Some(date) => date[..4].parse::<i64>().ok(),
        None => payload.release_year,
    };
    let description = payload
        .description
        .as_deref()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let tags = normalize_tags(payload.tags.as_ref());
    let now = now_text();

    let mut tx = crate::sqlutil::begin_write(&state.db).await?;
    let album_id: i64 = sqlx::query_scalar(
        "INSERT INTO albums (artist_id, title, cover_url, description, album_type,
                             release_year, release_date, score, view_count, is_public,
                             created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, ?, ?, ?) RETURNING id",
    )
    .bind(artist.id)
    .bind(&title)
    .bind(&cover)
    .bind(&description)
    .bind(payload.album_type.as_str())
    .bind(release_year)
    .bind(&release_date)
    .bind(payload.score)
    .bind(if payload.is_public { 1 } else { 0 })
    .bind(&now)
    .bind(&now)
    .fetch_one(&mut *tx)
    .await?;

    set_album_tags(&mut tx, album_id, &tags).await?;
    let artist_ids = if payload.artist_ids.is_empty() {
        vec![artist.id]
    } else {
        payload.artist_ids.clone()
    };
    sync_album_artists(&mut tx, album_id, artist.id, &artist_ids).await?;
    tx.commit().await?;

    let album = crate::repo::fetch_album(&state.db, album_id)
        .await?
        .ok_or_else(|| AppError::not_found("专辑不存在"))?;
    tracing::info!("创建专辑 id={} title={} by={}", album.id, album.title, user.uuid);
    Ok(ok(album_detail(&state, &album).await?))
}

async fn update_album(
    State(state): State<AppState>,
    ApiPath(album_id): ApiPath<i64>,
    CurrentUser(user): CurrentUser,
    ApiJson(payload): ApiJson<AlbumUpdate>,
) -> ApiResult<crate::error::ApiOk<AlbumDetail>> {
    require_admin(&user)?;
    let album = crate::repo::fetch_album(&state.db, album_id)
        .await?
        .ok_or_else(|| AppError::not_found("专辑不存在"))?;

    let old_cover = album.cover_url.clone();
    let mut title = album.title.clone();
    let mut description = album.description.clone();
    let mut cover = album.cover_url.clone();
    let mut album_type = album.album_type.clone();
    let mut release_year = album.release_year;
    let mut release_date = album.release_date.clone();
    let mut score = album.score;
    let mut is_public = album.is_public;
    let mut tags: Option<Vec<String>> = None;
    let mut cover_changed = false;

    // 艺人列表：第一位是主艺人（写回 albums.artist_id），其余写入 album_artists。
    let mut album_artists: Option<Vec<i64>> = None;
    if let Some(list) = payload.artist_ids {
        let ordered = dedup_ids(&list);
        if ordered.is_empty() {
            return Err(AppError::validation("body.artist_ids", "至少需要一位艺人"));
        }
        album_artists = Some(ordered);
    }
    let main_artist_id = album_artists
        .as_ref()
        .map(|list| list[0])
        .unwrap_or(album.artist_id);

    if let Some(value) = payload.title {
        let value = value.ok_or_else(|| AppError::bad_request("专辑标题不能为空"))?;
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return Err(AppError::bad_request("专辑标题不能为空"));
        }
        if trimmed.chars().count() > 255 {
            return Err(AppError::validation("body.title", "长度不能超过 255 个字符"));
        }
        title = trimmed.to_string();
    }
    if let Some(value) = payload.description {
        description = value
            .map(|raw| raw.trim().to_string())
            .filter(|value| !value.is_empty());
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
    if let Some(Some(value)) = payload.album_type {
        album_type = value.as_str().to_string();
    }
    if let Some(value) = payload.release_year {
        release_year = value;
    }
    if let Some(value) = payload.release_date {
        match value {
            Some(raw) => {
                let parsed = parse_release_date("body.release_date", &raw)?;
                release_year = parsed.as_deref().and_then(|date| date[..4].parse::<i64>().ok());
                release_date = parsed;
            }
            None => {
                release_date = None;
                if payload.release_year.is_none() {
                    release_year = None;
                }
            }
        }
    }
    if let Some(value) = payload.score {
        if let Some(value) = value {
            if !(0.0..=10.0).contains(&value) {
                return Err(AppError::validation("body.score", "必须在 0-10 之间"));
            }
        }
        score = value;
    }
    if let Some(Some(value)) = payload.is_public {
        is_public = if value { 1 } else { 0 };
    }
    if let Some(value) = payload.tags {
        tags = Some(normalize_tags(value.as_ref()));
    }

    let now = now_text();
    let mut tx = crate::sqlutil::begin_write(&state.db).await?;
    sqlx::query(
        "UPDATE albums SET title = ?, description = ?, cover_url = ?, album_type = ?,
                           release_year = ?, release_date = ?, score = ?, is_public = ?,
                           artist_id = ?, updated_at = ?
         WHERE id = ?",
    )
    .bind(&title)
    .bind(&description)
    .bind(&cover)
    .bind(&album_type)
    .bind(release_year)
    .bind(&release_date)
    .bind(score)
    .bind(is_public)
    .bind(main_artist_id)
    .bind(&now)
    .bind(album.id)
    .execute(&mut *tx)
    .await?;
    if let Some(tags) = &tags {
        set_album_tags(&mut tx, album.id, tags).await?;
    }
    if let Some(list) = &album_artists {
        sync_album_artists(&mut tx, album.id, main_artist_id, list).await?;
    }
    tx.commit().await?;

    if cover_changed {
        delete_media_file(&state.settings, &state.db, old_cover.as_ref(), &user, false).await;
    }

    let album = crate::repo::fetch_album(&state.db, album.id)
        .await?
        .ok_or_else(|| AppError::not_found("专辑不存在"))?;
    Ok(ok(album_detail(&state, &album).await?))
}

async fn delete_album(
    State(state): State<AppState>,
    ApiPath(album_id): ApiPath<i64>,
    CurrentUser(user): CurrentUser,
) -> ApiResult<crate::error::ApiOk<serde_json::Value>> {
    require_admin(&user)?;
    let album = crate::repo::fetch_album(&state.db, album_id)
        .await?
        .ok_or_else(|| AppError::not_found("专辑不存在"))?;

    let cover = album.cover_url.clone().into_iter().collect::<Vec<_>>();
    let mut tx = crate::sqlutil::begin_write(&state.db).await?;
    let track_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tracks WHERE album_id = ?")
        .bind(album.id)
        .fetch_one(&mut *tx)
        .await?;
    if track_count > 0 {
        return Err(AppError::conflict(format!(
            "专辑下仍有 {track_count} 首歌曲，请先删除歌曲后再删除专辑"
        )));
    }
    sqlx::query("DELETE FROM albums WHERE id = ?")
        .bind(album.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    for url in &cover {
        delete_media_file(&state.settings, &state.db, Some(url), &user, false).await;
    }
    tracing::info!("删除专辑 id={} by={}", album_id, user.uuid);
    Ok(ok(serde_json::json!({ "deleted": album_id })))
}
