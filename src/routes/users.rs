//! 用户资料接口：本人资料、修改资料、修改密码、查看公开资料。

use axum::{
    extract::State,
    routing::{get, post},
    Router,
};
use serde::Deserialize;

use crate::cursor::{self, Cursor, CursorKey, Direction};
use crate::dto::{Page, UserAdminOut, UserPrivate, UserPublic};
use crate::error::{ok, ApiResult, AppError};
use crate::extract::{ApiJson, ApiPath, ApiQuery, ClientInfo, CurrentUser, Pagination};
use crate::media::{delete_media_file, validate_media_url};
use crate::models::UserRow;
use crate::payload::{
    PasswordChangeRequest, ProfileUpdateRequest, UserRoleUpdate,
};
use crate::security::{
    hash_password_guarded, validate_password_strength, verify_password_guarded,
};
use crate::services::{like_pattern, require_root};
use crate::sqlutil::{bind_all, Param};
use crate::state::AppState;
use crate::timeutil::{now_text, opt_iso};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/users", get(list_users))
        .route("/users/me", get(read_me).patch(update_me))
        .route("/users/me/password", post(change_password))
        .route(
            "/users/{user_id}",
            get(read_user).patch(update_user_role).delete(delete_user),
        )
}

#[derive(Debug, Deserialize, Default)]
struct UserListQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    cursor: Option<String>,
}

async fn list_users(
    State(state): State<AppState>,
    CurrentUser(actor): CurrentUser,
    pagination: Pagination,
    ApiQuery(query): ApiQuery<UserListQuery>,
) -> ApiResult<crate::error::ApiOk<Page<UserAdminOut>>> {
    require_root(&actor)?;
    let cursor = cursor::parse_cursor(query.cursor.as_deref())?;
    let keyword = query.q.trim();
    let (filter, mut params) = if keyword.is_empty() {
        (String::new(), Vec::new())
    } else {
        let pattern = like_pattern(keyword);
        (
            "WHERE username LIKE ? ESCAPE '\\' OR nickname LIKE ? ESCAPE '\\'".to_string(),
            vec![Param::Text(pattern.clone()), Param::Text(pattern)],
        )
    };
    let count_sql = format!("SELECT COUNT(*) FROM users {filter}");
    let total = bind_all(sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(count_sql.as_str())), &params)
        .fetch_one(&state.db)
        .await?;
    let mut page_sql = format!("SELECT * FROM users");
    let mut where_sql = filter;
    if let Some(cursor) = cursor.as_ref() {
        cursor.validate_kind("none")?;
        let condition =
            cursor::keyset_condition("", "id", Direction::Asc, cursor, &mut params)?;
        if where_sql.is_empty() {
            where_sql = format!("WHERE {condition}");
        } else {
            where_sql.push_str(" AND ");
            where_sql.push_str(&condition);
        }
        page_sql.push_str(&format!(" {where_sql} ORDER BY id ASC LIMIT ?"));
        params.push(Param::Int(pagination.page_size + 1));
    } else {
        page_sql.push_str(&format!(" {where_sql} ORDER BY id ASC LIMIT ? OFFSET ?"));
        params.push(Param::Int(pagination.page_size + 1));
        params.push(Param::Int(pagination.offset()));
    }
    let mut rows = bind_all(sqlx::query_as::<_, UserRow>(sqlx::AssertSqlSafe(page_sql.as_str())), &params)
        .fetch_all(&state.db)
        .await?;
    let mut has_more = false;
    if rows.len() as i64 > pagination.page_size {
        rows.truncate(pagination.page_size.max(0) as usize);
        has_more = true;
    }
    let next_cursor = if has_more {
        rows.last().map(|last| Cursor::new(last.id, CursorKey::None).encode())
    } else {
        None
    };
    let items = rows.iter().map(UserAdminOut::from).collect();
    Ok(ok(
        Page::new(items, total, pagination.page, pagination.page_size).with_cursor(next_cursor),
    ))
}

async fn read_me(CurrentUser(user): CurrentUser) -> ApiResult<crate::error::ApiOk<UserPrivate>> {
    Ok(ok(UserPrivate {
        base: UserPublic::from(&user),
        last_login_at: opt_iso(&user.last_login_at),
    }))
}

async fn update_me(
    State(state): State<AppState>,
    CurrentUser(mut user): CurrentUser,
    ApiJson(payload): ApiJson<ProfileUpdateRequest>,
) -> ApiResult<crate::error::ApiOk<UserPublic>> {
    let old_avatar = user.avatar_url.clone();
    let mut avatar_changed = false;

    if let Some(nickname) = payload.nickname.as_deref() {
        let nickname = nickname.trim();
        if nickname.is_empty() {
            return Err(AppError::bad_request("昵称不能为空"));
        }
        if nickname.chars().count() > 32 {
            return Err(AppError::validation("body.nickname", "长度不能超过 32 个字符"));
        }
        user.nickname = nickname.to_string();
    }
    if let Some(bio) = payload.bio {
        if let Some(raw) = bio.as_deref() {
            if raw.chars().count() > 500 {
                return Err(AppError::validation("body.bio", "长度不能超过 500 个字符"));
            }
        }
        user.bio = bio
            .as_deref()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
    }
    if let Some(avatar) = payload.avatar_url {
        let next = match avatar.as_deref() {
            Some(value) => validate_media_url("body.avatar_url", value)?,
            None => None,
        };
        if next != user.avatar_url {
            avatar_changed = true;
        }
        user.avatar_url = next;
    }

    sqlx::query("UPDATE users SET nickname = ?, bio = ?, avatar_url = ?, updated_at = ? WHERE id = ?")
        .bind(&user.nickname)
        .bind(&user.bio)
        .bind(&user.avatar_url)
        .bind(now_text())
        .bind(user.id)
        .execute(&state.db)
        .await?;

    if avatar_changed {
        delete_media_file(&state.settings, &state.db, old_avatar.as_ref(), &user, false).await;
    }
    Ok(ok(UserPublic::from(&user)))
}

async fn change_password(
    State(state): State<AppState>,
    CurrentUser(user): CurrentUser,
    client: ClientInfo,
    ApiJson(payload): ApiJson<PasswordChangeRequest>,
) -> ApiResult<crate::error::ApiOk<serde_json::Value>> {
    let key = format!("password|{}|{}", user.id, client.ip);
    let locked = state.limiter.locked_seconds(&key).await?;
    if locked > 0 {
        return Err(
            AppError::rate_limited(format!("原密码错误次数过多，请 {locked} 秒后重试"))
                .with_retry_after(locked as u64),
        );
    }
    payload.validate(state.settings.password_min_length)?;

    let matched = verify_password_guarded(
        &state,
        payload.old_password.clone(),
        user.password_hash.clone(),
    )
    .await?;
    if !matched {
        state.limiter.register_failure(&key).await?;
        return Err(AppError::unauthorized("原密码不正确"));
    }
    if let Err(message) =
        validate_password_strength(&payload.new_password, state.settings.password_min_length)
    {
        return Err(AppError::bad_request(message));
    }
    if payload.old_password == payload.new_password {
        return Err(AppError::bad_request("新密码不能与旧密码相同"));
    }

    let password_hash = hash_password_guarded(&state, payload.new_password.clone()).await?;
    let now = now_text();

    let mut tx = crate::sqlutil::begin_write(&state.db).await?;
    sqlx::query("UPDATE users SET password_hash = ?, updated_at = ? WHERE id = ?")
        .bind(&password_hash)
        .bind(&now)
        .bind(user.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE refresh_tokens SET revoked_at = ? WHERE user_id = ? AND revoked_at IS NULL")
        .bind(&now)
        .bind(user.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    state.limiter.register_success(&key).await?;

    tracing::info!("用户修改密码成功 user={}，刷新令牌已全部吊销", user.uuid);
    Ok(ok(serde_json::json!({ "changed": true })))
}

async fn read_user(
    State(state): State<AppState>,
    ApiPath(user_id): ApiPath<String>,
) -> ApiResult<crate::error::ApiOk<UserPublic>> {
    let user = sqlx::query_as::<_, crate::models::UserRow>("SELECT * FROM users WHERE uuid = ?")
        .bind(&user_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| AppError::not_found("用户不存在"))?;
    Ok(ok(UserPublic::from(&user)))
}

async fn update_user_role(
    State(state): State<AppState>,
    ApiPath(user_id): ApiPath<String>,
    CurrentUser(actor): CurrentUser,
    ApiJson(payload): ApiJson<UserRoleUpdate>,
) -> ApiResult<crate::error::ApiOk<UserAdminOut>> {
    require_root(&actor)?;
    let role = payload.role.trim();
    if role != "user" && role != "admin" {
        return Err(AppError::validation("body.role", "只能是 user 或 admin"));
    }
    let target = sqlx::query_as::<_, UserRow>("SELECT * FROM users WHERE uuid = ?")
        .bind(&user_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| AppError::not_found("用户不存在"))?;
    if target.is_root() {
        return Err(AppError::forbidden("不能修改 root 账户的角色"));
    }
    sqlx::query("UPDATE users SET role = ?, updated_at = ? WHERE id = ?")
        .bind(role)
        .bind(now_text())
        .bind(target.id)
        .execute(&state.db)
        .await?;
    let mut updated = target;
    updated.role = role.to_string();
    tracing::info!(
        "修改用户角色 target={} role={} by={}",
        updated.uuid,
        role,
        actor.uuid
    );
    Ok(ok(UserAdminOut::from(&updated)))
}

async fn delete_user(
    State(state): State<AppState>,
    ApiPath(user_id): ApiPath<String>,
    CurrentUser(actor): CurrentUser,
) -> ApiResult<crate::error::ApiOk<serde_json::Value>> {
    require_root(&actor)?;
    let target = sqlx::query_as::<_, UserRow>("SELECT * FROM users WHERE uuid = ?")
        .bind(&user_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| AppError::not_found("用户不存在"))?;
    if target.is_root() {
        return Err(AppError::forbidden("不能删除 root 账户"));
    }
    let avatar = target.avatar_url.clone();
    let mut tx = crate::sqlutil::begin_write(&state.db).await?;
    sqlx::query("DELETE FROM users WHERE id = ?")
        .bind(target.id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    delete_media_file(&state.settings, &state.db, avatar.as_ref(), &actor, false).await;
    tracing::info!(
        "删除用户 uuid={} username={} by={}",
        target.uuid,
        target.username,
        actor.uuid
    );
    Ok(ok(serde_json::json!({ "deleted": target.uuid })))
}
