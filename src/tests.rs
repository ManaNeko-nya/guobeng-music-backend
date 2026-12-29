//! 集成测试：直接用 Router::oneshot 打真实路由层，每个用例使用独立的临时 SQLite。

use std::{
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use axum::{
    body::Body,
    http::{header, Request, StatusCode},
    Router,
};
use serde_json::{json, Value};
use sqlx::sqlite::SqlitePool;
use tower::ServiceExt;

use crate::{
    build_app, db,
    runtime_config::RuntimeConfig,
    security::LoginRateLimiter,
    settings::Settings,
    state::AppState,
    view_dedup::ViewDedup,
};

struct TestContext {
    settings: Arc<Settings>,
    pool: SqlitePool,
}

impl TestContext {
    async fn new(allow_guest: bool) -> Self {
        Self::new_with(allow_guest, |_| {}).await
    }

    async fn new_with(allow_guest: bool, customize: impl FnOnce(&mut Settings)) -> Self {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("test-tmp")
            .join(format!("t-{}", uuid::Uuid::new_v4().simple()));
        let data_dir = dir.join("data");
        let media_dir = data_dir.join("media");
        for sub in ["covers", "avatars", "audio"] {
            std::fs::create_dir_all(media_dir.join(sub)).unwrap();
        }
        std::fs::write(
            dir.join("config.json"),
            format!("{{\"allow_guest\":{allow_guest},\"allow_registration\":true}}"),
        )
        .unwrap();
        let mut settings = Settings {
            debug: false,
            host: "127.0.0.1".to_string(),
            host_ipv6: "::1".to_string(),
            port: 0,
            base_dir: dir,
            data_dir: data_dir.clone(),
            media_dir,
            database_path: data_dir.join("music.db"),
            secret_key: "test-secret-key".to_string(),
            previous_secret_keys: Vec::new(),
            access_token_ttl: 30 * 60,
            refresh_token_ttl: 7 * 24 * 3600,
            cors_origins: Vec::new(),
            login_max_attempts: 8,
            login_window_seconds: 300,
            lock_seconds: 300,
            password_min_length: 12,
            log_format: "text".to_string(),
            search_max_candidates: 5000,
            upload_rate_limit_per_minute: 10,
            media_quota_mb: 0,
            disk_min_free_mb: 0,
            metrics_interval_seconds: 0,
        };
        customize(&mut settings);
        let settings = Arc::new(settings);
        let pool = db::init(&settings).await.unwrap();
        Self { settings, pool }
    }

    fn app(&self) -> Router {
        build_app(make_state(self.settings.clone(), self.pool.clone()), &self.settings)
    }
}

fn fresh_settings(base_dir: PathBuf, data_dir: PathBuf, media_dir: PathBuf, db_path: PathBuf) -> Settings {
    Settings {
        debug: false,
        host: "127.0.0.1".to_string(),
        host_ipv6: "::1".to_string(),
        port: 0,
        base_dir,
        data_dir,
        media_dir,
        database_path: db_path,
        secret_key: "test-secret-key".to_string(),
        previous_secret_keys: Vec::new(),
        access_token_ttl: 30 * 60,
        refresh_token_ttl: 7 * 24 * 3600,
        cors_origins: Vec::new(),
        login_max_attempts: 8,
        login_window_seconds: 300,
        lock_seconds: 300,
        password_min_length: 12,
        log_format: "text".to_string(),
        search_max_candidates: 5000,
        upload_rate_limit_per_minute: 10,
        media_quota_mb: 0,
        disk_min_free_mb: 0,
        metrics_interval_seconds: 0,
    }
}

fn make_state(settings: Arc<Settings>, pool: SqlitePool) -> AppState {
    let config_path = settings.config_path();
    let limiter = Arc::new(LoginRateLimiter::new(
        pool.clone(),
        settings.login_max_attempts,
        settings.login_window_seconds,
        settings.lock_seconds,
    ));
    let ip_limiter = Arc::new(LoginRateLimiter::new(
        pool.clone(),
        settings.login_max_attempts * 4,
        settings.login_window_seconds,
        settings.lock_seconds,
    ));
    let upload_throttle = Arc::new(crate::security::UploadThrottle::new(
        pool.clone(),
        settings.upload_rate_limit_per_minute,
    ));
    AppState {
        db: pool,
        runtime: Arc::new(RuntimeConfig::new(config_path)),
        limiter,
        ip_limiter,
        upload_throttle,
        settings,
        password_slots: Arc::new(tokio::sync::Semaphore::new(2)),
        upload_slots: Arc::new(tokio::sync::Semaphore::new(2)),
        view_dedup: Arc::new(ViewDedup::new(Duration::from_secs(600))),
        metrics: Arc::new(crate::metrics::Metrics::new()),
    }
}

async fn send(app: &Router, request: Request<Body>) -> (StatusCode, axum::http::HeaderMap, axum::body::Bytes) {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, headers, bytes)
}

async fn request_json(
    app: &Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    let (status, _, bytes) = send(app, builder.body(body).unwrap()).await;
    let json = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, json)
}

async fn register_user(app: &Router, username: &str) -> (StatusCode, Value) {
    request_json(
        app,
        "POST",
        "/api/v1/auth/register",
        None,
        Some(json!({ "username": username, "password": "Passw0rd!123" })),
    )
    .await
}

fn token_of(value: &Value) -> String {
    value["data"]["tokens"]["access_token"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn public_endpoints_do_not_downgrade_invalid_tokens() {
    let ctx = TestContext::new(true).await;
    let app = ctx.app();

    let (status, body) = request_json(&app, "GET", "/api/v1/tracks", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body["data"]["items"].is_array());

    let (status, _) = request_json(&app, "GET", "/api/v1/tracks", Some("invalid.token.here"), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let request = Request::builder()
        .uri("/api/v1/tracks")
        .header(header::AUTHORIZATION, "Basic abc")
        .body(Body::empty())
        .unwrap();
    let (status, _, _) = send(&app, request).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, body) = request_json(&app, "GET", "/health", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"]["status"], "running");

    let (status, _) = request_json(&app, "GET", "/health", Some("bad.token"), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _) = request_json(&app, "GET", "/healthz", Some("bad.token"), None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn health_probes_stay_public_when_guest_disabled() {
    let ctx = TestContext::new(false).await;
    let app = ctx.app();

    let (status, _) = request_json(&app, "GET", "/health", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = request_json(&app, "GET", "/healthz", None, None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = request_json(&app, "GET", "/api/v1/tracks", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = request_json(&app, "GET", "/unknown-path", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn pagination_bounds_return_422() {
    let ctx = TestContext::new(true).await;
    let app = ctx.app();

    for uri in [
        "/api/v1/tracks?page=9223372036854775807",
        "/api/v1/tracks?page=10001",
        "/api/v1/tracks?page=0",
        "/api/v1/tracks?page_size=101",
    ] {
        let (status, body) = request_json(&app, "GET", uri, None, None).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{uri}: {body}");
    }
    let (status, _) = request_json(&app, "GET", "/api/v1/tracks?page=10000&page_size=100", None, None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn refresh_rotation_and_rate_limit_persist() {
    let ctx = TestContext::new(true).await;
    let app = ctx.app();

    let (status, reg) = register_user(&app, "alice").await;
    assert_eq!(status, StatusCode::OK, "{reg}");
    let refresh = reg["data"]["tokens"]["refresh_token"].as_str().unwrap().to_string();

    let (status, renewed) = request_json(
        &app,
        "POST",
        "/api/v1/auth/refresh",
        None,
        Some(json!({ "refresh_token": refresh })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{renewed}");
    let (status, _) = request_json(
        &app,
        "POST",
        "/api/v1/auth/refresh",
        None,
        Some(json!({ "refresh_token": refresh })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    for _ in 0..8 {
        let (status, _) = request_json(
            &app,
            "POST",
            "/api/v1/auth/login",
            None,
            Some(json!({ "account": "alice", "password": "WrongPass!123" })),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, body) = request_json(
        &app,
        "POST",
        "/api/v1/auth/login",
        None,
        Some(json!({ "account": "alice", "password": "Passw0rd!123" })),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");

    // 模拟进程重启：新建连接池与 AppState，锁定状态仍应从 SQLite 读回。
    let pool2 = db::init(&ctx.settings).await.unwrap();
    let app2 = build_app(make_state(ctx.settings.clone(), pool2), &ctx.settings);
    let (status, _) = request_json(
        &app2,
        "POST",
        "/api/v1/auth/login",
        None,
        Some(json!({ "account": "alice", "password": "Passw0rd!123" })),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn user_cannot_manage_content_admin_can() {
    let ctx = TestContext::new(true).await;
    let app = ctx.app();

    let (status, reg) = register_user(&app, "bob").await;
    assert_eq!(status, StatusCode::OK, "{reg}");
    let token = token_of(&reg);

    let (status, _) = request_json(
        &app,
        "POST",
        "/api/v1/artists",
        Some(&token),
        Some(json!({ "name": "Blocked Artist" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    sqlx::query("UPDATE users SET role = 'admin' WHERE username = 'bob'")
        .execute(&ctx.pool)
        .await
        .unwrap();
    let (status, body) = request_json(
        &app,
        "POST",
        "/api/v1/artists",
        Some(&token),
        Some(json!({ "name": "Allowed Artist" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn track_audio_url_can_be_updated_or_cleared() {
    let ctx = TestContext::new(true).await;
    let app = ctx.app();
    let (status, reg) = register_user(&app, "urladmin").await;
    assert_eq!(status, StatusCode::OK, "{reg}");
    let token = token_of(&reg);
    sqlx::query("UPDATE users SET role = 'admin' WHERE username = 'urladmin'")
        .execute(&ctx.pool)
        .await
        .unwrap();

    let now = crate::timeutil::now_text();
    let artist_id: i64 = sqlx::query_scalar(
        "INSERT INTO artists (name, created_at, updated_at) VALUES ('URL Artist', ?, ?) RETURNING id",
    )
    .bind(&now)
    .bind(&now)
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    let album_id: i64 = sqlx::query_scalar(
        "INSERT INTO albums (artist_id, title, created_at, updated_at)
         VALUES (?, 'URL Album', ?, ?) RETURNING id",
    )
    .bind(artist_id)
    .bind(&now)
    .bind(&now)
    .fetch_one(&ctx.pool)
    .await
    .unwrap();

    let old_audio = ctx.settings.media_dir.join("audio").join("old.wav");
    std::fs::write(&old_audio, wav_bytes(2.0)).unwrap();
    let (status, created) = request_json(
        &app,
        "POST",
        &format!("/api/v1/albums/{album_id}/tracks"),
        Some(&token),
        Some(json!({
            "title": "URL Track",
            "audio_url": "/media/audio/old.wav",
            "duration_sec": 12.0,
            "artist_ids": [artist_id],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let track_id = created["data"]["id"].as_i64().unwrap();
    assert_eq!(created["data"]["audio_url"], "/media/audio/old.wav");
    assert_eq!(created["data"]["duration_sec"], 2.0);
    sqlx::query("UPDATE tracks SET file_size = 123, file_sha256 = 'abc' WHERE id = ?")
        .bind(track_id)
        .execute(&ctx.pool)
        .await
        .unwrap();

    let (status, updated) = request_json(
        &app,
        "PATCH",
        &format!("/api/v1/tracks/{track_id}"),
        Some(&token),
        Some(json!({ "audio_url": "https://example.com/new.mp3" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["data"]["audio_url"], "https://example.com/new.mp3");
    assert!(updated["data"]["duration_sec"].is_null());
    assert!(updated["data"]["file_size"].is_null());
    assert!(updated["data"]["file_sha256"].is_null());
    assert!(!old_audio.exists(), "old local audio should be removed");

    sqlx::query("UPDATE tracks SET file_size = 456 WHERE id = ?")
        .bind(track_id)
        .execute(&ctx.pool)
        .await
        .unwrap();
    let (status, same) = request_json(
        &app,
        "PATCH",
        &format!("/api/v1/tracks/{track_id}"),
        Some(&token),
        Some(json!({ "audio_url": "https://example.com/new.mp3" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{same}");
    assert_eq!(same["data"]["file_size"], 456);

    for bad_url in [
        "ftp://example.com/x.mp3",
        "javascript:alert(1)",
        "//evil.example/x.mp3",
        "/other/x.mp3",
        "/media/../secret.key",
        "/media/covers/../../secret.key",
        "https://",
        "https://example.com/a b.mp3",
        "https://example.com/a\tm.mp3",
    ] {
        let (status, bad) = request_json(
            &app,
            "PATCH",
            &format!("/api/v1/tracks/{track_id}"),
            Some(&token),
            Some(json!({ "audio_url": bad_url })),
        )
        .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad_url}: {bad}");
        assert_eq!(bad["data"]["errors"][0]["field"], "body.audio_url");
    }

    let (status, cleared) = request_json(
        &app,
        "PATCH",
        &format!("/api/v1/tracks/{track_id}"),
        Some(&token),
        Some(json!({ "audio_url": null })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert!(cleared["data"]["audio_url"].is_null());

    let (status, set_again) = request_json(
        &app,
        "PATCH",
        &format!("/api/v1/tracks/{track_id}"),
        Some(&token),
        Some(json!({ "audio_url": "http://example.com/a.mp3", "duration_sec": 9.5 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{set_again}");
    assert_eq!(set_again["data"]["audio_url"], "http://example.com/a.mp3");
    assert!(set_again["data"]["duration_sec"].is_null());

    let (status, query) = request_json(
        &app,
        "PATCH",
        &format!("/api/v1/tracks/{track_id}"),
        Some(&token),
        Some(json!({ "audio_url": "https://example.com/a.mp3?token=1&v=2" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{query}");
    assert_eq!(query["data"]["audio_url"], "https://example.com/a.mp3?token=1&v=2");

    let (status, empty) = request_json(
        &app,
        "PATCH",
        &format!("/api/v1/tracks/{track_id}"),
        Some(&token),
        Some(json!({ "audio_url": "" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert!(empty["data"]["audio_url"].is_null());
    assert!(empty["data"]["duration_sec"].is_null());

    let local_audio = ctx.settings.media_dir.join("audio").join("patched.wav");
    std::fs::write(&local_audio, wav_bytes(3.0)).unwrap();
    let (status, local) = request_json(
        &app,
        "PATCH",
        &format!("/api/v1/tracks/{track_id}"),
        Some(&token),
        Some(json!({ "audio_url": "/media/audio/patched.wav", "duration_sec": 0.5 })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{local}");
    assert_eq!(local["data"]["audio_url"], "/media/audio/patched.wav");
    assert_eq!(local["data"]["duration_sec"], 3.0);
}

#[tokio::test]
async fn audio_upload_duration_is_parsed_server_side() {
    let ctx = TestContext::new(true).await;
    let app = ctx.app();
    let (status, reg) = register_user(&app, "audioup").await;
    assert_eq!(status, StatusCode::OK, "{reg}");
    let token = token_of(&reg);
    sqlx::query("UPDATE users SET role = 'admin' WHERE username = 'audioup'")
        .execute(&ctx.pool)
        .await
        .unwrap();

    let now = crate::timeutil::now_text();
    let artist_id: i64 = sqlx::query_scalar(
        "INSERT INTO artists (name, created_at, updated_at) VALUES ('Audio Artist', ?, ?) RETURNING id",
    )
    .bind(&now)
    .bind(&now)
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    let album_id: i64 = sqlx::query_scalar(
        "INSERT INTO albums (artist_id, title, created_at, updated_at)
         VALUES (?, 'Audio Album', ?, ?) RETURNING id",
    )
    .bind(artist_id)
    .bind(&now)
    .bind(&now)
    .fetch_one(&ctx.pool)
    .await
    .unwrap();

    let boundary = "AUDIOBOUNDARY";
    let mut body = Vec::new();
    multipart_field(&mut body, boundary, "file", Some("song.wav"), &wav_bytes(2.0));
    multipart_field(&mut body, boundary, "title", None, b"Uploaded");
    multipart_field(&mut body, boundary, "artist_ids", None, artist_id.to_string().as_bytes());
    // 客户端伪造的时长必须被忽略。
    multipart_field(&mut body, boundary, "duration_sec", None, b"999");
    let body = finish_multipart(body, boundary);
    let request = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/albums/{album_id}/tracks/upload"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body))
        .unwrap();
    let (status, _, bytes) = send(&app, request).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    let track_id = created["data"]["id"].as_i64().unwrap();
    assert_eq!(created["data"]["duration_sec"], 2.0);

    let mut body = Vec::new();
    multipart_field(&mut body, boundary, "file", Some("new.wav"), &wav_bytes(4.0));
    multipart_field(&mut body, boundary, "duration_sec", None, b"0.01");
    let body = finish_multipart(body, boundary);
    let request = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/tracks/{track_id}/audio"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body))
        .unwrap();
    let (status, _, bytes) = send(&app, request).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    let replaced: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(replaced["data"]["duration_sec"], 4.0);
    assert_eq!(replaced["data"]["title"], "Uploaded");

    // 文件头合法但无法解析时长的音频应被拒绝。
    let mut bad = b"RIFF\x24\x00\x00\x00WAVE".to_vec();
    bad.resize(64, 0);
    let mut body = Vec::new();
    multipart_field(&mut body, boundary, "file", Some("bad.wav"), &bad);
    multipart_field(&mut body, boundary, "artist_ids", None, artist_id.to_string().as_bytes());
    let body = finish_multipart(body, boundary);
    let request = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/albums/{album_id}/tracks/upload"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body))
        .unwrap();
    let (status, _, bytes) = send(&app, request).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{}", String::from_utf8_lossy(&bytes));
    let error: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(
        error["message"].as_str().unwrap_or_default().contains("无法解析音频时长"),
        "{error}"
    );
}

#[tokio::test]
async fn media_range_and_path_traversal() {
    let ctx = TestContext::new(true).await;
    let app = ctx.app();

    let cover = ctx.settings.media_dir.join("covers").join("range.bin");
    std::fs::write(&cover, b"0123456789").unwrap();
    let now = crate::timeutil::now_text();
    sqlx::query(
        "INSERT INTO artists (name, cover_url, created_at, updated_at) VALUES ('R', '/media/covers/range.bin', ?, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&ctx.pool)
    .await
    .unwrap();

    let request = Request::builder()
        .uri("/media/covers/range.bin")
        .header(header::RANGE, "bytes=0-3")
        .body(Body::empty())
        .unwrap();
    let (status, headers, body) = send(&app, request).await;
    assert_eq!(status, StatusCode::PARTIAL_CONTENT);
    assert_eq!(&body[..], b"0123");
    assert_eq!(headers.get(header::CONTENT_RANGE).unwrap(), "bytes 0-3/10");

    let request = Request::builder()
        .uri("/media/covers/range.bin")
        .header(header::RANGE, "bytes=50-60")
        .body(Body::empty())
        .unwrap();
    let (status, _, _) = send(&app, request).await;
    assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);

    for uri in ["/media/%2e%2e%2fmusic.db", "/media/..%2f..%2fsecret.key"] {
        let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
        let (status, _, _) = send(&app, request).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
    }
}

#[tokio::test]
async fn batch_favorites_are_strict() {
    let ctx = TestContext::new(true).await;
    let app = ctx.app();
    let (status, reg) = register_user(&app, "carol").await;
    assert_eq!(status, StatusCode::OK, "{reg}");
    let token = token_of(&reg);

    let (status, _) = request_json(
        &app,
        "GET",
        "/api/v1/favorites/check-batch?track_ids=abc",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let many = (1..=201).map(|value| value.to_string()).collect::<Vec<_>>().join(",");
    let uri = format!("/api/v1/favorites/check-batch?track_ids={many}");
    let (status, _) = request_json(&app, "GET", &uri, Some(&token), None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, body) = request_json(
        &app,
        "GET",
        "/api/v1/favorites/check-batch?track_ids=1,2",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"].as_array().unwrap().len(), 2);

    let (status, body) = request_json(
        &app,
        "GET",
        "/api/v1/favorites/check-batch?track_ids=",
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn upload_idempotency_returns_same_file() {
    let ctx = TestContext::new(true).await;
    let app = ctx.app();
    let (status, reg) = register_user(&app, "dave").await;
    assert_eq!(status, StatusCode::OK, "{reg}");
    let token = token_of(&reg);

    let boundary = "XBOUNDARYX";
    let png = b"\x89PNG\r\n\x1a\n0123456789";
    let mut body_bytes = Vec::new();
    body_bytes.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.png\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    body_bytes.extend_from_slice(png);
    body_bytes.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let make_request = || {
        Request::builder()
            .method("POST")
            .uri("/api/v1/files/upload?kind=avatar")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header("idempotency-key", "key-1")
            .header(
                header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(Body::from(body_bytes.clone()))
            .unwrap()
    };

    let (status, _, bytes) = send(&app, make_request()).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    let first: Value = serde_json::from_slice(&bytes).unwrap();
    let url = first["data"]["url"].as_str().unwrap().to_string();

    let (status, _, bytes) = send(&app, make_request()).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    let second: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(second["data"]["url"].as_str().unwrap(), url);

    let files = std::fs::read_dir(ctx.settings.media_dir.join("avatars"))
        .unwrap()
        .count();
    assert_eq!(files, 1);
}

#[tokio::test]
async fn legacy_pbkdf2_login_rehashes_to_argon2() {
    let ctx = TestContext::new(true).await;
    let app = ctx.app();

    let salt = b"0123456789abcdef";
    let mut digest = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(b"LegacyPass!123", salt, 600_000, &mut digest);
    use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
    let stored = format!(
        "pbkdf2_sha256$600000${}${}",
        STANDARD_NO_PAD.encode(salt),
        STANDARD_NO_PAD.encode(digest)
    );
    let now = crate::timeutil::now_text();
    sqlx::query(
        "INSERT INTO users (uuid, username, password_hash, nickname, role, created_at, updated_at)
         VALUES (?, 'legacy', ?, 'legacy', 'user', ?, ?)",
    )
    .bind(uuid::Uuid::new_v4().simple().to_string())
    .bind(&stored)
    .bind(&now)
    .bind(&now)
    .execute(&ctx.pool)
    .await
    .unwrap();

    let (status, body) = request_json(
        &app,
        "POST",
        "/api/v1/auth/login",
        None,
        Some(json!({ "account": "legacy", "password": "LegacyPass!123" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let hash: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE username = 'legacy'")
        .fetch_one(&ctx.pool)
        .await
        .unwrap();
    assert!(hash.starts_with("$argon2id$"), "hash not upgraded: {hash}");

    let (status, body) = request_json(
        &app,
        "POST",
        "/api/v1/auth/login",
        None,
        Some(json!({ "account": "legacy", "password": "LegacyPass!123" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn default_password_min_length_is_12() {
    let ctx = TestContext::new(true).await;
    let app = ctx.app();

    let (status, body) = request_json(
        &app,
        "POST",
        "/api/v1/auth/register",
        None,
        Some(json!({ "username": "shortpw", "password": "Abc12345" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");

    let (status, body) = request_json(
        &app,
        "POST",
        "/api/v1/auth/register",
        None,
        Some(json!({ "username": "longpw", "password": "Abc123456789" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn migrations_remove_dead_owner_columns() {
    let ctx = TestContext::new(true).await;
    for table in ["artists", "albums"] {
        let sql = format!("PRAGMA table_info({table})");
        let rows = sqlx::query_as::<_, (i64, String, String, i64, Option<String>, i64)>(
        sqlx::AssertSqlSafe(sql.as_str()),
    )
            .fetch_all(&ctx.pool)
            .await
            .unwrap();
        assert!(
            rows.iter().all(|row| row.1 != "owner_id"),
            "{table} still has owner_id"
        );
    }
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM _sqlx_migrations")
        .fetch_one(&ctx.pool)
        .await
        .unwrap();
    assert_eq!(count, 7);
    for table in ["tracks", "upload_idempotency"] {
        let sql = format!("PRAGMA table_info({table})");
        let rows = sqlx::query_as::<_, (i64, String, String, i64, Option<String>, i64)>(
            sqlx::AssertSqlSafe(sql.as_str()),
        )
        .fetch_all(&ctx.pool)
        .await
        .unwrap();
        assert!(
            rows.iter().all(|row| row.1 != "file_md5" && row.1 != "md5"),
            "{table} still has md5"
        );
    }
}

#[tokio::test]
async fn legacy_database_migrates_and_preserves_data() {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("test-tmp")
        .join(format!("legacy-{}", uuid::Uuid::new_v4().simple()));
    let data_dir = base.join("data");
    let media_dir = data_dir.join("media");
    for sub in ["covers", "avatars", "audio"] {
        std::fs::create_dir_all(media_dir.join(sub)).unwrap();
    }
    let db_path = data_dir.join("music.db");

    // 模拟 2.11 时代遗留库：owner_id 参与表级外键，并且存在多套历史索引。
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(&db_path)
        .create_if_missing(true)
        .foreign_keys(true);
    let legacy = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await
        .unwrap();
    for stmt in [
        "CREATE TABLE users (id INTEGER PRIMARY KEY, username TEXT NOT NULL)",
        "CREATE TABLE artists (id INTEGER PRIMARY KEY, name TEXT NOT NULL, cover_url TEXT, bio TEXT, owner_id INTEGER REFERENCES users(id) ON DELETE SET NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE INDEX ix_artists_owner ON artists(owner_id)",
        "CREATE INDEX ix_artists_owner_id ON artists(owner_id)",
        "CREATE INDEX ix_artists_created_at ON artists(created_at)",
        "CREATE TABLE albums (id INTEGER PRIMARY KEY, artist_id INTEGER NOT NULL REFERENCES artists(id) ON DELETE CASCADE, title TEXT NOT NULL, cover_url TEXT, description TEXT, album_type TEXT NOT NULL, release_year INTEGER, release_date TEXT, score REAL, owner_id INTEGER REFERENCES users(id) ON DELETE SET NULL, view_count INTEGER NOT NULL, is_public BOOLEAN NOT NULL, created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "CREATE INDEX ix_albums_artist ON albums(artist_id)",
        "CREATE INDEX ix_albums_owner_id ON albums(owner_id)",
        "CREATE INDEX ix_albums_title ON albums(title)",
        "CREATE INDEX ix_albums_created_at ON albums(created_at)",
        "CREATE INDEX ix_albums_updated_at ON albums(updated_at)",
        "CREATE TABLE tracks (id INTEGER PRIMARY KEY, album_id INTEGER NOT NULL REFERENCES albums(id) ON DELETE CASCADE, title TEXT NOT NULL, order_index INTEGER NOT NULL, audio_url TEXT, file_size INTEGER, file_md5 TEXT, duration_sec REAL, lyrics TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL)",
        "INSERT INTO users (id, username) VALUES (1, 'legacy')",
        "INSERT INTO artists (id, name, cover_url, bio, owner_id, created_at, updated_at) VALUES (1, '旧艺人', NULL, NULL, 1, '2026-01-01', '2026-01-01')",
        "INSERT INTO albums (id, artist_id, title, cover_url, description, album_type, release_year, release_date, score, owner_id, view_count, is_public, created_at, updated_at) VALUES (1, 1, '旧专辑', '/media/covers/a.jpg', NULL, 'album', NULL, NULL, NULL, 1, 3, 1, '2026-01-01', '2026-01-01')",
        "INSERT INTO tracks (id, album_id, title, order_index, audio_url, file_size, file_md5, duration_sec, lyrics, created_at, updated_at) VALUES (1, 1, '旧歌曲', 0, '/media/audio/a.mp3', 100, 'abc', 10.0, NULL, '2026-01-01', '2026-01-01')",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(stmt))
            .execute(&legacy)
            .await
            .unwrap();
    }
    legacy.close().await;

    let settings = fresh_settings(base, data_dir, media_dir, db_path);
    let pool = db::init(&settings).await.unwrap();

    let artist: (String, Option<String>) =
        sqlx::query_as("SELECT name, cover_url FROM artists WHERE id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(artist, ("旧艺人".to_string(), None));
    let album: String = sqlx::query_scalar("SELECT title FROM albums WHERE id = 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(album, "旧专辑");
    let track: (String, i64) = sqlx::query_as(
        "SELECT t.title, COUNT(tr.id) FROM tracks t JOIN tracks tr ON tr.album_id = t.album_id WHERE t.id = 1 GROUP BY t.id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(track, ("旧歌曲".to_string(), 1));

    for table in ["artists", "albums"] {
        let sql = format!("PRAGMA table_info({table})");
        let rows = sqlx::query_as::<_, (i64, String, String, i64, Option<String>, i64)>(
            sqlx::AssertSqlSafe(sql.as_str()),
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert!(rows.iter().all(|row| row.1 != "owner_id"), "{table} still has owner_id");
    }
    let artist_indexes: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'artists' AND name NOT LIKE 'sqlite_autoindex%' ORDER BY name",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(artist_indexes, vec!["ix_artists_created_at".to_string()]);
    let album_indexes: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'index' AND tbl_name = 'albums' AND name NOT LIKE 'sqlite_autoindex%' ORDER BY name",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        album_indexes,
        vec![
            "ix_albums_artist".to_string(),
            "ix_albums_created_at".to_string(),
            "ix_albums_title".to_string(),
            "ix_albums_updated_at".to_string(),
        ]
    );
    let fk_check = sqlx::query("PRAGMA foreign_key_check")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert!(fk_check.is_empty(), "foreign_key_check returned rows");
    let album_fk: String =
        sqlx::query_scalar("SELECT \"table\" FROM pragma_foreign_key_list('albums')")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(album_fk, "artists");
}

async fn upload_avatar(
    app: &Router,
    token: &str,
    bytes: &[u8],
) -> (StatusCode, axum::http::HeaderMap, axum::body::Bytes) {
    let boundary = "XBOUNDARYX";
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.png\"\r\nContent-Type: image/png\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let request = Request::builder()
        .method("POST")
        .uri("/api/v1/files/upload?kind=avatar")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(
            header::CONTENT_TYPE,
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(body))
        .unwrap();
    send(app, request).await
}

fn hex64(value: &str) -> bool {
    value.len() == 64 && value.chars().all(|ch| ch.is_ascii_hexdigit())
}

fn wav_bytes(seconds: f64) -> Vec<u8> {
    let sample_rate = 8000u32;
    let byte_rate = sample_rate;
    let data_len = (seconds * byte_rate as f64) as u32;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&8u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.resize(out.len() + data_len as usize, 0x80);
    out
}

fn multipart_field(body: &mut Vec<u8>, boundary: &str, name: &str, filename: Option<&str>, value: &[u8]) {
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    match filename {
        Some(filename) => body.extend_from_slice(
            format!(
                "Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
        ),
        None => body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
        ),
    }
    body.extend_from_slice(value);
    body.extend_from_slice(b"\r\n");
}

fn finish_multipart(mut body: Vec<u8>, boundary: &str) -> Vec<u8> {
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

#[tokio::test]
async fn api_version_headers_error_codes_and_request_id() {
    let ctx = TestContext::new(true).await;
    let app = ctx.app();

    let request = Request::builder()
        .uri("/api/v1/tracks")
        .header("x-api-version", "v1")
        .body(Body::empty())
        .unwrap();
    let (status, headers, _) = send(&app, request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get("x-api-version").unwrap(), "v1");

    let request = Request::builder()
        .uri("/api/v1/tracks")
        .header("x-api-version", "v9")
        .body(Body::empty())
        .unwrap();
    let (status, headers, bytes) = send(&app, request).await;
    assert_eq!(status, StatusCode::NOT_ACCEPTABLE);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"], "unsupported_api_version");
    assert_eq!(
        body["request_id"].as_str().unwrap(),
        headers.get("x-request-id").unwrap().to_str().unwrap()
    );
    assert_eq!(headers.get("x-api-version").unwrap(), "v1");

    let request = Request::builder()
        .uri("/api/v1/tracks?page=0")
        .body(Body::empty())
        .unwrap();
    let (status, headers, bytes) = send(&app, request).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"], "validation_error");
    assert_eq!(
        body["request_id"].as_str().unwrap(),
        headers.get("x-request-id").unwrap().to_str().unwrap()
    );

    let (_, headers, _) = send(
        &app,
        Request::builder().uri("/health").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(headers.get("x-api-version").unwrap(), "v1");
}

#[tokio::test]
async fn sha256_query_works() {
    let ctx = TestContext::new(true).await;
    let app = ctx.app();

    let (status, _, _) = send(
        &app,
        Request::builder()
            .uri("/api/v1/tracks?sha256=abc")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn upload_returns_sha256_and_rate_limits_per_ip() {
    let ctx = TestContext::new_with(true, |settings| {
        settings.upload_rate_limit_per_minute = 2;
    })
    .await;
    let app = ctx.app();
    let (status, reg) = register_user(&app, "ratey").await;
    assert_eq!(status, StatusCode::OK, "{reg}");
    let token = token_of(&reg);
    let png = b"\x89PNG\r\n\x1a\n0123456789";

    let (status, _, bytes) = upload_avatar(&app, &token, png).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&bytes));
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(hex64(body["data"]["sha256"].as_str().unwrap()));

    let (status, _, _) = upload_avatar(&app, &token, png).await;
    assert_eq!(status, StatusCode::OK);

    let (status, headers, bytes) = upload_avatar(&app, &token, png).await;
    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    assert!(headers.get(header::RETRY_AFTER).is_some());
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"], "upload_rate_limited");
}

#[tokio::test]
async fn admin_is_exempt_from_upload_rate_limit() {
    let ctx = TestContext::new_with(true, |settings| {
        settings.upload_rate_limit_per_minute = 1;
    })
    .await;
    let app = ctx.app();
    let png = b"\x89PNG\r\n\x1a\n0123456789";

    let (status, reg) = register_user(&app, "limited").await;
    assert_eq!(status, StatusCode::OK, "{reg}");
    let user_token = token_of(&reg);
    let (status, _, _) = upload_avatar(&app, &user_token, png).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _, bytes) = upload_avatar(&app, &user_token, png).await;
    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        String::from_utf8_lossy(&bytes)
    );

    let (status, reg) = register_user(&app, "poweradmin").await;
    assert_eq!(status, StatusCode::OK, "{reg}");
    let admin_token = token_of(&reg);
    sqlx::query("UPDATE users SET role = 'admin' WHERE username = 'poweradmin'")
        .execute(&ctx.pool)
        .await
        .unwrap();
    for index in 0..3 {
        let (status, _, bytes) = upload_avatar(&app, &admin_token, png).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "admin upload {index}: {}",
            String::from_utf8_lossy(&bytes)
        );
    }
}

#[tokio::test]
async fn upload_enforces_media_quota_and_disk_watermark() {
    let ctx = TestContext::new_with(true, |settings| {
        settings.media_quota_mb = 1;
    })
    .await;
    let app = ctx.app();
    let (status, reg) = register_user(&app, "quoty").await;
    assert_eq!(status, StatusCode::OK, "{reg}");
    let token = token_of(&reg);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.resize(1024 * 1024 + 64 * 1024, 0);
    let (status, _, bytes) = upload_avatar(&app, &token, &png).await;
    assert_eq!(
        status,
        StatusCode::INSUFFICIENT_STORAGE,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"], "storage_quota_exceeded");

    let ctx = TestContext::new_with(true, |settings| {
        settings.disk_min_free_mb = 10_000_000;
    })
    .await;
    let app = ctx.app();
    let (status, reg) = register_user(&app, "watery").await;
    assert_eq!(status, StatusCode::OK, "{reg}");
    let token = token_of(&reg);
    let png = b"\x89PNG\r\n\x1a\n0123456789";
    let (status, _, bytes) = upload_avatar(&app, &token, png).await;
    assert_eq!(
        status,
        StatusCode::INSUFFICIENT_STORAGE,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["error"], "insufficient_storage");
}

#[tokio::test]
async fn keyset_cursor_pagination_for_tracks() {
    let ctx = TestContext::new(true).await;
    let app = ctx.app();
    let now = crate::timeutil::now_text();
    let artist_id: i64 = sqlx::query_scalar(
        "INSERT INTO artists (name, created_at, updated_at) VALUES ('Cursor Artist', ?, ?) RETURNING id",
    )
    .bind(&now)
    .bind(&now)
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    let album_id: i64 = sqlx::query_scalar(
        "INSERT INTO albums (artist_id, title, created_at, updated_at)
         VALUES (?, 'Cursor Album', ?, ?) RETURNING id",
    )
    .bind(artist_id)
    .bind(&now)
    .bind(&now)
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    for (index, title) in ["One", "Two", "Three"].iter().enumerate() {
        let created = format!("2026-01-0{} 00:00:00.000000", index + 1);
        sqlx::query(
            "INSERT INTO tracks (album_id, title, order_index, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(album_id)
        .bind(*title)
        .bind(index as i64)
        .bind(&created)
        .bind(&created)
        .execute(&ctx.pool)
        .await
        .unwrap();
    }

    let (status, first) = request_json(&app, "GET", "/api/v1/tracks?page_size=2", None, None).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["data"]["items"].as_array().unwrap().len(), 2);
    let cursor = first["data"]["next_cursor"]
        .as_str()
        .expect("next_cursor")
        .to_string();

    let uri = format!("/api/v1/tracks?page_size=2&cursor={cursor}");
    let (status, second) = request_json(&app, "GET", &uri, None, None).await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["data"]["items"].as_array().unwrap().len(), 1);
    assert!(second["data"]["next_cursor"].is_null());
    assert_eq!(second["data"]["items"][0]["title"], "One");
    let first_ids: Vec<i64> = first["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_i64().unwrap())
        .collect();
    let second_ids: Vec<i64> = second["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_i64().unwrap())
        .collect();
    assert!(first_ids.iter().all(|id| !second_ids.contains(id)));

    let (status, body) =
        request_json(&app, "GET", "/api/v1/tracks?cursor=not-a-cursor", None, None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "validation_error");

    // 来自其它排序的游标（文本键用在数值排序上）必须被拒绝
    let mismatch = format!("/api/v1/albums?page_size=2&sort=views&cursor={cursor}");
    let (status, body) = request_json(&app, "GET", &mismatch, None, None).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
}

#[tokio::test]
async fn keyset_cursor_pagination_for_artists_and_albums() {
    let ctx = TestContext::new(true).await;
    let app = ctx.app();
    let now = crate::timeutil::now_text();
    let mut artist_ids = Vec::new();
    for name in ["Alpha", "Beta", "Gamma"] {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO artists (name, created_at, updated_at) VALUES (?, ?, ?) RETURNING id",
        )
        .bind(name)
        .bind(&now)
        .bind(&now)
        .fetch_one(&ctx.pool)
        .await
        .unwrap();
        artist_ids.push(id);
    }
    for (index, title) in ["Album A", "Album B", "Album C"].iter().enumerate() {
        sqlx::query(
            "INSERT INTO albums (artist_id, title, created_at, updated_at) VALUES (?, ?, ?, ?)",
        )
        .bind(artist_ids[index])
        .bind(*title)
        .bind(&now)
        .bind(&now)
        .execute(&ctx.pool)
        .await
        .unwrap();
    }

    let (status, first) =
        request_json(&app, "GET", "/api/v1/artists?page_size=2&sort=name", None, None).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["data"]["items"].as_array().unwrap().len(), 2);
    let cursor = first["data"]["next_cursor"].as_str().expect("artist next_cursor").to_string();
    let (status, second) = request_json(
        &app,
        "GET",
        &format!("/api/v1/artists?page_size=2&sort=name&cursor={cursor}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["data"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(second["data"]["items"][0]["name"], "Gamma");

    let (status, first) =
        request_json(&app, "GET", "/api/v1/albums?page_size=2&sort=title", None, None).await;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["data"]["items"].as_array().unwrap().len(), 2);
    assert_eq!(first["data"]["items"][0]["title"], "Album C");
    let cursor = first["data"]["next_cursor"].as_str().expect("album next_cursor").to_string();
    let (status, second) = request_json(
        &app,
        "GET",
        &format!("/api/v1/albums?page_size=2&sort=title&cursor={cursor}"),
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["data"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(second["data"]["items"][0]["title"], "Album A");
}

#[tokio::test]
async fn backfill_hashes_fills_missing_track_hashes() {
    let ctx = TestContext::new(true).await;
    let now = crate::timeutil::now_text();
    let artist_id: i64 = sqlx::query_scalar(
        "INSERT INTO artists (name, created_at, updated_at) VALUES ('Hash Artist', ?, ?) RETURNING id",
    )
    .bind(&now)
    .bind(&now)
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    let album_id: i64 = sqlx::query_scalar(
        "INSERT INTO albums (artist_id, title, created_at, updated_at)
         VALUES (?, 'Hash Album', ?, ?) RETURNING id",
    )
    .bind(artist_id)
    .bind(&now)
    .bind(&now)
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    let bytes = b"ID3\x04\x00\x00\x00\x00\x00\x00legacy-audio-bytes";
    let audio_path = ctx.settings.media_dir.join("audio").join("legacy.mp3");
    std::fs::write(&audio_path, bytes).unwrap();
    let track_id: i64 = sqlx::query_scalar(
        "INSERT INTO tracks (album_id, title, order_index, audio_url, created_at, updated_at)
         VALUES (?, 'Legacy', 0, '/media/audio/legacy.mp3', ?, ?) RETURNING id",
    )
    .bind(album_id)
    .bind(&now)
    .bind(&now)
    .fetch_one(&ctx.pool)
    .await
    .unwrap();

    let summary = crate::media::backfill_track_hashes(&ctx.pool, &ctx.settings)
        .await
        .unwrap();
    assert_eq!(summary.scanned, 1);
    assert_eq!(summary.updated, 1);
    assert_eq!(summary.failed, 0);

    let sha256: Option<String> =
        sqlx::query_scalar("SELECT file_sha256 FROM tracks WHERE id = ?")
            .bind(track_id)
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    let expected_sha: String = {
        use sha2::{Digest as _, Sha256};
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    };
    assert_eq!(sha256.as_deref(), Some(expected_sha.as_str()));
}

#[tokio::test]
async fn backup_export_import_roundtrip_and_checksum_rejection() {
    let ctx = TestContext::new(true).await;
    let app = ctx.app();
    let (status, reg) = register_user(&app, "backupuser").await;
    assert_eq!(status, StatusCode::OK, "{reg}");

    let cover_rel = "covers/pic.bin";
    let cover_path = ctx.settings.media_dir.join("covers").join("pic.bin");
    std::fs::write(&cover_path, b"backup-cover").unwrap();
    let now = crate::timeutil::now_text();
    sqlx::query(
        "INSERT INTO artists (name, cover_url, created_at, updated_at)
         VALUES ('备份艺人', '/media/covers/pic.bin', ?, ?)",
    )
    .bind(&now)
    .bind(&now)
    .execute(&ctx.pool)
    .await
    .unwrap();

    let backup_dir = ctx.settings.base_dir.join("backup");
    let report = crate::backup::export_backup(&ctx.settings, &ctx.pool, &backup_dir)
        .await
        .unwrap();
    assert_eq!(report.media_files, 1);
    assert!(backup_dir.join("manifest.json").exists());
    assert!(backup_dir.join("music.db").exists());

    let import_root = ctx.settings.base_dir.join("imported");
    let import_data = import_root.join("data");
    let import_media = import_data.join("media");
    let import_settings = fresh_settings(
        import_root,
        import_data.clone(),
        import_media.clone(),
        import_data.join("music.db"),
    );
    let imported = crate::backup::import_backup(&import_settings, &backup_dir)
        .await
        .unwrap();
    assert_eq!(imported.media_files, 1);
    assert_eq!(
        std::fs::read(import_media.join(cover_rel)).unwrap(),
        b"backup-cover"
    );
    let pool = db::init(&import_settings).await.unwrap();
    let users: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(users, 1);
    let cover: Option<String> =
        sqlx::query_scalar("SELECT cover_url FROM artists WHERE name = '备份艺人'")
            .fetch_optional(&pool)
            .await
            .unwrap();
    assert_eq!(cover.as_deref(), Some("/media/covers/pic.bin"));

    std::fs::write(backup_dir.join("media").join(cover_rel), b"tampered").unwrap();
    let bad_root = ctx.settings.base_dir.join("imported-bad");
    let bad_data = bad_root.join("data");
    let bad_settings = fresh_settings(
        bad_root,
        bad_data.clone(),
        bad_data.join("media"),
        bad_data.join("music.db"),
    );
    let err = crate::backup::import_backup(&bad_settings, &backup_dir)
        .await
        .unwrap_err();
    assert!(err.contains("校验和不匹配"), "{err}");
    assert!(!bad_data.join("music.db").exists());
}

#[tokio::test]
async fn metrics_file_is_written_and_not_exposed_over_http() {
    let ctx = TestContext::new(true).await;
    let state = make_state(ctx.settings.clone(), ctx.pool.clone());
    let app = build_app(state.clone(), &ctx.settings);
    let (status, _) = request_json(&app, "GET", "/api/v1/tracks", None, None).await;
    assert_eq!(status, StatusCode::OK);

    crate::metrics::write_metrics(&state).await.unwrap();
    let path = ctx.settings.data_dir.join("metrics.json");
    let text = std::fs::read_to_string(&path).unwrap();
    let value: Value = serde_json::from_str(&text).unwrap();
    assert!(value["requests"]["total"].as_u64().unwrap() >= 1);
    assert!(value["requests"]["latency_ms"]["buckets"]["le_inf"].is_u64());
    assert!(value["db"]["pool_max"].as_u64().unwrap() > 0);
    assert!(value["storage"].is_object());

    for uri in ["/metrics", "/api/v1/metrics"] {
        let (status, _) = request_json(&app, "GET", uri, None, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
    }
}
