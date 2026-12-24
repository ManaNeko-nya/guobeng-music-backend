//! 统一搜索：一个入口按 `scope` 分发到歌曲 / 专辑 / 艺人。
//!
//! 三条分支复用各自列表接口的查询实现，条件由 `crate::search` 统一生成。

use axum::{extract::State, routing::get, Router};
use serde::{Deserialize, Serialize};

use crate::dto::{AlbumBrief, ArtistBrief, Page, TrackWithAlbum};
use crate::error::{ok, ApiResult};
use crate::extract::{ApiQuery, OptionalUser, Pagination};
use crate::routes::albums::{query_albums, AlbumQuery};
use crate::routes::artists::{query_artists, ArtistQuery};
use crate::routes::tracks::{query_tracks, TrackListQuery};
use crate::search::{parse_scope, Scope};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().route("/search", get(search_all))
}

#[derive(Debug, Deserialize, Default)]
struct SearchQuery {
    #[serde(default)]
    q: String,
    /// track（默认）/ album / artist
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    field: Option<String>,
    #[serde(default, rename = "match")]
    match_mode: Option<String>,
    #[serde(default)]
    sort: Option<String>,
}

/// 不同 scope 的返回体结构不同，按实际类型直接序列化，不加额外包装。
#[derive(Debug, Serialize)]
#[serde(untagged)]
enum SearchResult {
    Tracks(Page<TrackWithAlbum>),
    Albums(Page<AlbumBrief>),
    Artists(Page<ArtistBrief>),
}

async fn search_all(
    State(state): State<AppState>,
    pagination: Pagination,
    OptionalUser(user): OptionalUser,
    ApiQuery(query): ApiQuery<SearchQuery>,
) -> ApiResult<crate::error::ApiOk<SearchResult>> {
    let scope = parse_scope(query.scope.as_deref())?;

    let result = match scope {
        Scope::Track => SearchResult::Tracks(
            query_tracks(
                &state,
                pagination,
                user.as_ref(),
                TrackListQuery {
                    q: query.q,
                    field: query.field,
                    match_mode: query.match_mode,
                    sort: query.sort,
                    ..Default::default()
                },
            )
            .await?,
        ),
        Scope::Album => SearchResult::Albums(
            query_albums(
                &state,
                pagination,
                user.as_ref(),
                AlbumQuery {
                    q: query.q,
                    field: query.field,
                    match_mode: query.match_mode,
                    sort: query.sort,
                    ..Default::default()
                },
            )
            .await?,
        ),
        Scope::Artist => SearchResult::Artists(
            query_artists(
                &state,
                pagination,
                ArtistQuery {
                    q: query.q,
                    field: query.field,
                    match_mode: query.match_mode,
                    sort: query.sort,
                    cursor: None,
                },
            )
            .await?,
        ),
    };
    Ok(ok(result))
}
