//! 对外序列化结构：字段名与顺序按 docs/api/ 的接口契约固定，客户端直接依赖。

use serde::Serialize;

use crate::timeutil::{opt_iso, to_iso};

#[derive(Debug, Serialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: i64,
    pub page: i64,
    pub page_size: i64,
    pub total_pages: i64,
    /// keyset 分页游标：非空表示可把该值传给下一次请求的 `cursor` 参数取下一页。
    pub next_cursor: Option<String>,
}

impl<T> Page<T> {
    pub fn new(items: Vec<T>, total: i64, page: i64, page_size: i64) -> Self {
        let total_pages = if page_size > 0 { (total + page_size - 1) / page_size } else { 0 };
        Self { items, total, page, page_size, total_pages, next_cursor: None }
    }

    pub fn with_cursor(mut self, cursor: Option<String>) -> Self {
        self.next_cursor = cursor;
        self
    }
}

#[derive(Debug, Serialize, Clone)]
pub struct UserPublic {
    pub id: String,
    pub username: String,
    pub nickname: String,
    pub avatar_url: Option<String>,
    pub bio: Option<String>,
    pub role: String,
    pub created_at: String,
}

impl From<&crate::models::UserRow> for UserPublic {
    fn from(row: &crate::models::UserRow) -> Self {
        Self {
            id: row.uuid.clone(),
            username: row.username.clone(),
            nickname: if row.nickname.is_empty() {
                row.username.clone()
            } else {
                row.nickname.clone()
            },
            avatar_url: row.avatar_url.clone(),
            bio: row.bio.clone(),
            role: row.role.clone(),
            created_at: to_iso(&row.created_at),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct UserPrivate {
    #[serde(flatten)]
    pub base: UserPublic,
    pub last_login_at: Option<String>,
}

/// 账户管理视角的用户信息（仅 root 可见）。
#[derive(Debug, Serialize)]
pub struct UserAdminOut {
    #[serde(flatten)]
    pub base: UserPublic,
    pub active: bool,
    pub last_login_at: Option<String>,
}

impl From<&crate::models::UserRow> for UserAdminOut {
    fn from(row: &crate::models::UserRow) -> Self {
        Self {
            base: UserPublic::from(row),
            active: row.active(),
            last_login_at: opt_iso(&row.last_login_at),
        }
    }
}

#[derive(Debug, Serialize, Clone)]
pub struct ArtistBrief {
    pub id: i64,
    pub name: String,
    pub cover_url: Option<String>,
    pub bio: Option<String>,
    pub album_count: i64,
    pub track_count: i64,
    pub created_at: String,
    pub updated_at: String,
}

impl From<&crate::models::ArtistRow> for ArtistBrief {
    fn from(row: &crate::models::ArtistRow) -> Self {
        Self {
            id: row.id,
            name: row.name.clone(),
            cover_url: row.cover_url.clone(),
            bio: row.bio.clone(),
            album_count: row.album_count,
            track_count: row.track_count,
            created_at: to_iso(&row.created_at),
            updated_at: to_iso(&row.updated_at),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct ArtistDetail {
    #[serde(flatten)]
    pub base: ArtistBrief,
    pub albums: Vec<AlbumBrief>,
}

#[derive(Debug, Serialize, Clone)]
pub struct AlbumBrief {
    pub id: i64,
    pub artist_id: i64,
    pub title: String,
    pub cover_url: Option<String>,
    pub description: Option<String>,
    pub album_type: String,
    pub release_year: Option<i64>,
    pub release_date: Option<String>,
    pub score: Option<f64>,
    pub tags: Vec<String>,
    pub track_count: i64,
    pub view_count: i64,
    pub is_public: bool,
    pub created_at: String,
    pub updated_at: String,
    pub artist: Option<ArtistBrief>,
    pub artists: Vec<ArtistBrief>,
}

#[derive(Debug, Serialize)]
pub struct AlbumDetail {
    #[serde(flatten)]
    pub base: AlbumBrief,
    pub tracks: Vec<TrackOut>,
}

#[derive(Debug, Serialize, Clone)]
pub struct TrackOut {
    pub id: i64,
    pub album_id: i64,
    pub title: String,
    pub order_index: i64,
    pub audio_url: Option<String>,
    pub file_size: Option<i64>,
    /// 已弃用（将在 v2 移除），请改用 `file_sha256`。
    pub file_md5: Option<String>,
    pub file_sha256: Option<String>,
    pub duration_sec: Option<f64>,
    pub has_lyrics: bool,
    pub comment_count: i64,
    pub tags: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
    pub artists: Vec<ArtistBrief>,
}

#[derive(Debug, Serialize, Clone)]
pub struct TrackWithAlbum {
    #[serde(flatten)]
    pub base: TrackOut,
    pub album: Option<AlbumBrief>,
}

#[derive(Debug, Serialize, Clone)]
pub struct CommentOut {
    pub id: i64,
    pub track_id: i64,
    pub parent_id: Option<i64>,
    pub content: String,
    pub created_at: String,
    pub author: Option<String>,
    pub author_id: Option<String>,
    pub author_avatar: Option<String>,
    pub source: Option<String>,
    pub replies: Vec<CommentOut>,
}

impl CommentOut {
    pub fn from_row(row: &crate::models::CommentRow) -> Self {
        let (author, author_id, avatar) = match (&row.user_uuid, &row.user_username) {
            (Some(uuid), Some(username)) => {
                let name = row
                    .user_nickname
                    .clone()
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| username.clone());
                (Some(name), Some(uuid.clone()), row.user_avatar.clone())
            }
            _ => (
                Some(
                    row.author_name
                        .clone()
                        .filter(|value| !value.is_empty())
                        .unwrap_or_else(|| "已注销用户".to_string()),
                ),
                None,
                row.author_avatar.clone(),
            ),
        };
        Self {
            id: row.id,
            track_id: row.track_id,
            parent_id: row.parent_id,
            content: row.content.clone(),
            created_at: to_iso(&row.created_at),
            author,
            author_id,
            author_avatar: avatar,
            source: row.source.clone(),
            replies: Vec::new(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct FavoriteListOut {
    pub id: i64,
    pub name: String,
    pub count: i64,
    pub cover_url: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Serialize)]
pub struct FavoriteOut {
    pub id: i64,
    pub track_id: i64,
    pub created_at: String,
    pub collected_at: Option<String>,
    pub list_ids: Vec<i64>,
    pub track: Option<TrackWithAlbum>,
}

#[derive(Debug, Serialize)]
pub struct FavoriteCheck {
    pub track_id: i64,
    pub favorited: bool,
    pub list_ids: Vec<i64>,
    pub collected_at: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct HistoryOut {
    pub id: i64,
    pub track_id: i64,
    pub progress_sec: f64,
    pub duration_sec: f64,
    pub completed: bool,
    pub updated_at: String,
    pub track: Option<TrackWithAlbum>,
}

#[derive(Debug, Serialize)]
pub struct UploadOut {
    pub url: String,
    pub filename: String,
    pub size: u64,
    pub content_type: Option<String>,
    pub kind: String,
    /// 已弃用（将在 v2 移除），请改用 `sha256`。
    pub md5: String,
    pub sha256: String,
}

#[derive(Debug, Serialize)]
pub struct LyricsOut {
    pub track_id: i64,
    pub lyrics: String,
    pub updated_at: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct TokenPair {
    pub access_token: String,
    pub refresh_token: String,
    pub token_type: String,
    pub expires_in: i64,
    pub refresh_expires_in: i64,
}

#[derive(Debug, Serialize)]
pub struct LoginResponse {
    pub user: UserPublic,
    pub tokens: TokenPair,
}

pub fn lyrics_out(track_id: i64, lyrics: &Option<String>, updated_at: &str) -> LyricsOut {
    LyricsOut {
        track_id,
        lyrics: lyrics.clone().unwrap_or_default(),
        updated_at: Some(to_iso(updated_at)),
    }
}

pub fn history_out(row: &crate::models::HistoryRow, track: Option<TrackWithAlbum>) -> HistoryOut {
    HistoryOut {
        id: row.id,
        track_id: row.track_id,
        progress_sec: row.progress_sec,
        duration_sec: row.duration_sec,
        completed: row.completed != 0,
        updated_at: to_iso(&row.updated_at),
        track,
    }
}

#[derive(Debug, Serialize)]
pub struct MediaOrphan {
    pub url: String,
    pub kind: String,
    pub size: i64,
    pub exists: bool,
    pub registered: bool,
}

#[derive(Debug, Serialize)]
pub struct MediaOrphanScan {
    pub items: Vec<MediaOrphan>,
    pub total: i64,
    pub total_size: i64,
    pub dangling: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct MediaCleanupFailure {
    pub url: String,
    pub message: String,
}

#[derive(Debug, Serialize)]
pub struct MediaCleanupOut {
    pub deleted_files: i64,
    pub deleted_records: i64,
    pub freed_bytes: i64,
    pub failed: Vec<MediaCleanupFailure>,
}
