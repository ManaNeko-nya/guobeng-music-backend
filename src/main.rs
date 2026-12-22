//! Guobeng Music Server 后端（Rust 版）：艺人 / 专辑 / 歌曲 / 歌词 / 收藏 / 历史 / 账户。

mod db;
mod dto;
mod error;
mod extract;
mod hydrate;
mod lyrics;
mod media;
#[allow(dead_code)]
mod models;
mod payload;
mod repo;
mod routes;
mod runtime_config;
mod search;
mod security;
mod services;
mod settings;
mod sqlutil;
mod state;
mod timeutil;
mod view_dedup;

use std::{
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    extract::State,
    http::{header, HeaderName, HeaderValue, Method, Request, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use clap::Parser;
use rand::Rng;
use sqlx::sqlite::SqlitePool;
use tower_http::cors::{Any, CorsLayer};

use tracing_appender::non_blocking::{NonBlockingBuilder, WorkerGuard};

use crate::error::AppError;
use crate::extract::{load_user, AuthenticatedUser};
use crate::media::{verify_media_query, MediaLinkError};
use crate::runtime_config::RuntimeConfig;
use crate::security::{hash_password, LoginRateLimiter};
use crate::settings::{
    ensure_config, Overrides, Settings, API_PREFIX, API_VERSION, APP_NAME,
};
use crate::state::AppState;

#[derive(Debug, Parser)]
#[command(name = "guobeng-music-server", version, about = "个人音乐库后端")]
struct Cli {
    /// IPv4 监听地址，默认 127.0.0.1；留空关闭 IPv4
    #[arg(long)]
    host: Option<String>,
    /// IPv6 监听地址，默认 ::1；留空关闭 IPv6
    #[arg(long)]
    host_ipv6: Option<String>,
    /// 监听端口，默认取 config.json 的 backend_port（否则 8000）
    #[arg(long)]
    port: Option<u16>,
    /// 配置文件与 data/ 所在目录，默认程序所在目录
    #[arg(long)]
    base_dir: Option<PathBuf>,
    /// 数据目录，默认 <base-dir>/data
    #[arg(long)]
    data_dir: Option<PathBuf>,
    /// 调试模式：输出访问日志
    #[arg(long)]
    debug: bool,
    /// 关闭 /docs 说明页
    #[arg(long)]
    no_docs: bool,
    /// 只初始化数据库与 root 账户后退出
    #[arg(long)]
    init_only: bool,
}

fn main() {
    #[cfg(windows)]
    unsafe {
        // 让终端按 UTF-8 输出中文日志
        windows_sys::Win32::System::Console::SetConsoleOutputCP(65001);
        windows_sys::Win32::System::Console::SetConsoleCP(65001);
    }

    if let Err(err) = run() {
        eprintln!("启动失败：{err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let cli = Cli::parse();
    let settings = Settings::load(Overrides {
        base_dir: cli.base_dir.clone(),
        data_dir: cli.data_dir.clone(),
        host: cli.host.clone(),
        host_ipv6: cli.host_ipv6.clone(),
        port: cli.port,
        debug: cli.debug,
        enable_docs: !cli.no_docs,
    })?;
    let _log_guard = init_tracing(settings.debug, &settings.data_dir);

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("无法创建运行时：{err}"))?;

    runtime.block_on(async move {
        ensure_config(&settings.base_dir);
        let pool = db::init(&settings).await?;
        let account = ensure_root_account(&pool, &settings).await?;
        if let Some(account) = &account {
            println!("{}", root_notice(account));
            tracing::warn!("已创建 root 账户，密码文件：{}", account.file);
        }
        prune_refresh_tokens(&pool).await;

        tracing::info!(
            "服务启动：debug={}，数据库={}，媒体目录={}",
            settings.debug,
            settings.database_path.display(),
            settings.media_dir.display()
        );

        if cli.init_only {
            println!("初始化完成，未启动 HTTP 服务。");
            return Ok(());
        }

        serve(pool, settings).await
    })
}

/// 日志非阻塞写入 `data/server.log`：
/// 请求线程只把日志事件丢进有界队列，队列满就丢弃，绝不等待磁盘或终端。
/// 这样即使 stdout/文件系统卡住，业务请求也不会被日志拖死。
fn init_tracing(debug: bool, data_dir: &std::path::Path) -> Option<WorkerGuard> {
    let filter = || {
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
            if debug {
                tracing_subscriber::EnvFilter::new("info,guobeng_music_server=debug")
            } else {
                tracing_subscriber::EnvFilter::new("info")
            }
        })
    };
    let log_path = data_dir.join("server.log");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path);
    match file {
        Ok(file) => {
            let (writer, guard) = NonBlockingBuilder::default()
                .lossy(true)
                .buffered_lines_limit(16 * 1024)
                .finish(file);
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter())
                .with_target(false)
                .with_ansi(false)
                .with_writer(writer)
                .try_init();
            Some(guard)
        }
        Err(err) => {
            eprintln!(
                "日志文件打开失败（{err}），本次运行丢弃日志：{}",
                log_path.display()
            );
            // 兜底也不写 stderr：stderr 可能同样是被阻塞的 socket。
            let (writer, guard) = NonBlockingBuilder::default()
                .lossy(true)
                .buffered_lines_limit(1024)
                .finish(std::io::sink());
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter())
                .with_target(false)
                .with_writer(writer)
                .try_init();
            Some(guard)
        }
    }
}

struct RootAccount {
    username: String,
    password: String,
    file: String,
}

fn generate_password(length: usize) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::thread_rng();
    loop {
        let password: String = (0..length)
            .map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char)
            .collect();
        let lower = password.chars().any(|c| c.is_ascii_lowercase());
        let upper = password.chars().any(|c| c.is_ascii_uppercase());
        let digit = password.chars().any(|c| c.is_ascii_digit());
        if lower && upper && digit {
            return password;
        }
    }
}

async fn ensure_root_account(
    pool: &SqlitePool,
    settings: &Settings,
) -> Result<Option<RootAccount>, String> {
    let users: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
        .fetch_one(pool)
        .await
        .map_err(|err| format!("读取账户失败：{err}"))?;
    if users > 0 {
        return Ok(None);
    }

    let password = generate_password(20);
    let secret = password.clone();
    let password_hash = tokio::task::spawn_blocking(move || hash_password(&secret))
        .await
        .map_err(|err| format!("密码处理失败：{err}"))?;
    let now = timeutil::now_text();
    sqlx::query(
        "INSERT INTO users (uuid, username, password_hash, nickname, bio, role, created_at, updated_at)
         VALUES (?, 'root', ?, 'root', '超级管理员', 'root', ?, ?)",
    )
    .bind(uuid::Uuid::new_v4().simple().to_string())
    .bind(&password_hash)
    .bind(&now)
    .bind(&now)
    .execute(pool)
    .await
    .map_err(|err| format!("创建 root 账户失败：{err}"))?;

    let file = settings.data_dir.join("root_password.txt");
    let content = format!(
        "{APP_NAME} root 账户（首次启动自动生成）\n\
         用户名: root\n\
         密码: {password}\n\
         创建时间: {}\n\n\
         说明：\n\
         1. root 与普通账户一样可从任意地址登录；\n\
         2. 强烈建议另建一个 admin 账户日常使用，不要长期使用 root；\n\
         3. 登录后请尽快修改密码，并删除本文件；\n\
         4. 若忘记密码，可删除数据库后重新初始化。\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
    );
    std::fs::write(&file, content).map_err(|err| format!("写入密码文件失败：{err}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
    }

    Ok(Some(RootAccount {
        username: "root".to_string(),
        password,
        file: file.display().to_string(),
    }))
}

fn root_notice(account: &RootAccount) -> String {
    let line = "=".repeat(64);
    format!(
        "\n{line}\n 首次启动：{APP_NAME} 已创建 root 超级管理员\n\
           用户名: {}\n   密码  : {}\n   密码文件: {}\n\
           建议另建 admin 账户日常使用，不要长期使用 root；登录后请尽快修改密码并删除该文件\n{line}\n",
        account.username, account.password, account.file
    )
}

async fn prune_refresh_tokens(pool: &SqlitePool) {
    let cutoff = timeutil::now_plus_seconds(-30 * 24 * 3600);
    match sqlx::query(
        "DELETE FROM refresh_tokens WHERE expires_at < ? OR (revoked_at IS NOT NULL AND revoked_at < ?)",
    )
    .bind(&cutoff)
    .bind(&cutoff)
    .execute(pool)
    .await
    {
        Ok(result) if result.rows_affected() > 0 => {
            tracing::info!("已清理过期刷新令牌 {} 条", result.rows_affected())
        }
        Ok(_) => {}
        Err(err) => tracing::error!("清理刷新令牌失败：{err}"),
    }
}

fn cors_layer(settings: &Settings) -> CorsLayer {
    let exposed = [HeaderName::from_static("x-request-id")];
    if settings.cors_origins.iter().any(|origin| origin == "*") {
        return CorsLayer::new()
            .allow_origin(Any)
            .allow_methods(Any)
            .allow_headers(Any)
            .expose_headers(exposed);
    }
    let origins: Vec<HeaderValue> = settings
        .cors_origins
        .iter()
        .filter_map(|origin| HeaderValue::from_str(origin).ok())
        .collect();
    CorsLayer::new()
        .allow_origin(origins)
        .allow_methods(Any)
        .allow_headers(Any)
        .expose_headers(exposed)
}

/// 请求处理的硬上限：慢查询/卡住的请求不能无限占用连接。
/// 上传类接口读 body 可能很久，单独豁免。
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// 游客关闭时的全局门禁。登录流程本身（含刷新令牌）必须放行，
/// 否则 access token 过期后无法续期，只能反复重新登录。
async fn guest_gate(
    State(state): State<AppState>,
    request: Request<axum::body::Body>,
    next: Next,
) -> Response {
    if state.runtime.get().allow_guest {
        return next.run(request).await;
    }
    let path = request.uri().path();
    if matches!(
        path,
        "/api/v1/auth/login" | "/api/v1/auth/register" | "/api/v1/auth/refresh"
    ) {
        return next.run(request).await;
    }
    let (mut parts, body) = request.into_parts();
    if parts.uri.path().starts_with("/media/") {
        return match verify_media_query(
            parts.uri.path(),
            parts.uri.query(),
            &state.settings.secret_key,
        ) {
            Ok(()) => next.run(Request::from_parts(parts, body)).await,
            Err(MediaLinkError::Expired) => {
                AppError::forbidden("媒体链接已过期，请重新获取").into_response()
            }
            Err(MediaLinkError::Invalid) => AppError::forbidden("媒体链接无效").into_response(),
            Err(MediaLinkError::Missing) => {
                AppError::unauthorized("请使用媒体签名链接访问").into_response()
            }
        };
    }
    match load_user(&parts, &state).await {
        Some(user) => {
            parts.extensions.insert(AuthenticatedUser(user));
            next.run(Request::from_parts(parts, body)).await
        }
        None => AppError::unauthorized("请先登录").into_response(),
    }
}

async fn request_context(
    State(state): State<AppState>,
    request: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let request_id = request
        .headers()
        .get("x-request-id")
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
        .map(|value| value.to_string())
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    let started = Instant::now();
    let streaming_upload = path.contains("/upload") || path.contains("/audio");

    let mut response = if streaming_upload {
        next.run(request).await
    } else {
        match tokio::time::timeout(REQUEST_TIMEOUT, next.run(request)).await {
            Ok(response) => response,
            Err(_) => {
                tracing::warn!(
                    "请求超时 {} {} request_id={}",
                    method,
                    path,
                    request_id
                );
                AppError::new(StatusCode::GATEWAY_TIMEOUT, "请求处理超时").into_response()
            }
        }
    };

    if let Ok(value) = HeaderValue::from_str(&request_id) {
        response.headers_mut().insert("x-request-id", value);
    }
    let headers = response.headers_mut();
    for (name, value) in [
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "SAMEORIGIN"),
        ("referrer-policy", "no-referrer"),
    ] {
        if !headers.contains_key(name) {
            headers.insert(name, HeaderValue::from_static(value));
        }
    }

    if state.settings.debug {
        tracing::debug!(
            "{} {} -> {} ({:.1} ms) request_id={}",
            method,
            path,
            response.status().as_u16(),
            started.elapsed().as_secs_f64() * 1000.0,
            request_id
        );
    }
    response
}

async fn docs_page() -> impl IntoResponse {
    let body = format!(
        "<!doctype html><html lang=\"zh-CN\"><meta charset=\"utf-8\">\
         <title>{APP_NAME} API</title>\
         <body style=\"font-family:system-ui;max-width:720px;margin:40px auto;line-height:1.7\">\
         <h1>{APP_NAME} {API_VERSION}</h1>\
         <p>基础路径：<code>{API_PREFIX}</code>；统一响应：<code>{{\"code\":0,\"message\":\"ok\",\"data\":…}}</code>。</p>\
         <p>认证：<code>Authorization: Bearer &lt;access_token&gt;</code>。</p>\
         <p>完整接口契约见仓库 <code>docs/API.md</code>。</p>\
         </body></html>"
    );
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        body,
    )
}

async fn serve(pool: SqlitePool, settings: Settings) -> Result<(), String> {
    let settings = Arc::new(settings);
    let runtime = Arc::new(RuntimeConfig::new(settings.config_path()));
    runtime.start_watch();
    let state = AppState {
        db: pool,
        runtime,
        limiter: Arc::new(LoginRateLimiter::new(
            settings.login_max_attempts,
            settings.login_window_seconds,
            settings.lock_seconds,
        )),
        ip_limiter: Arc::new(LoginRateLimiter::new(
            settings.login_max_attempts.saturating_mul(4),
            settings.login_window_seconds,
            settings.lock_seconds,
        )),
        settings: settings.clone(),
        password_slots: Arc::new(tokio::sync::Semaphore::new(2)),
        view_dedup: Arc::new(crate::view_dedup::ViewDedup::new(Duration::from_secs(600))),
    };

    let mut router = Router::new()
        .nest(API_PREFIX, routes::api_router())
        .merge(routes::media::router())
        .merge(routes::health::router());
    if settings.enable_docs {
        router = router.route("/docs", get(docs_page));
    }

    let app = router
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(middleware::from_fn_with_state(state.clone(), guest_gate))
        .layer(middleware::from_fn_with_state(state.clone(), request_context))
        .layer(cors_layer(&settings))
        .with_state(state);

    let addresses = listen_addresses(&settings);
    let listeners = bind_listeners(&addresses, settings.port).await?;
    let urls = addresses
        .iter()
        .map(|host| format!("http://{}:{}{}", display_host(host), settings.port, API_PREFIX))
        .collect::<Vec<_>>()
        .join("  |  ");

    println!("{APP_NAME} {API_VERSION} 已启动：{urls}");
    println!("数据库：{}", settings.database_path.display());
    println!("媒体目录：{}", settings.media_dir.display());
    let health_urls = addresses
        .iter()
        .map(|host| format!("http://{}:{}/health", display_host(host), settings.port))
        .collect::<Vec<_>>()
        .join("  |  ");
    println!("健康检查：{health_urls}");

    let (shutdown_tx, _) = tokio::sync::watch::channel(false);
    let signal_tx = shutdown_tx.clone();
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        println!("\n正在停止服务…");
        let _ = signal_tx.send(true);
    });

    let mut tasks = Vec::with_capacity(listeners.len());
    for listener in listeners {
        let app = app.clone();
        let mut shutdown_rx = shutdown_tx.subscribe();
        tasks.push(tokio::spawn(async move {
            axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
                .with_graceful_shutdown(async move {
                    while !*shutdown_rx.borrow() {
                        if shutdown_rx.changed().await.is_err() {
                            break;
                        }
                    }
                })
                .await
        }));
    }
    for task in tasks {
        task.await
            .map_err(|err| format!("服务任务异常：{err}"))?
            .map_err(|err| format!("服务异常退出：{err}"))?;
    }

    tracing::info!("服务已停止");
    Ok(())
}

fn listen_addresses(settings: &crate::settings::Settings) -> Vec<String> {
    let mut addresses = Vec::new();
    if !settings.host.is_empty() {
        addresses.push(settings.host.clone());
    }
    if !settings.host_ipv6.is_empty() {
        addresses.push(settings.host_ipv6.clone());
    }
    addresses
}

fn display_host(host: &str) -> String {
    match host {
        "0.0.0.0" => "127.0.0.1".to_string(),
        "::" => "[::1]".to_string(),
        value if value.parse::<IpAddr>().map(|ip| ip.is_ipv6()).unwrap_or(false) => {
            format!("[{value}]")
        }
        value => value.to_string(),
    }
}

fn bind_address(host: &str, port: u16) -> String {
    if host.parse::<IpAddr>().map(|ip| ip.is_ipv6()).unwrap_or(false) {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

async fn bind_listeners(
    addresses: &[String],
    port: u16,
) -> Result<Vec<tokio::net::TcpListener>, String> {
    let mut listeners = Vec::with_capacity(addresses.len());
    for host in addresses {
        let address = bind_address(host, port);
        listeners.push(bind_listener(&address).await?);
    }
    Ok(listeners)
}

/// 绑定单个监听并开启 TCP keepalive；IPv6 socket 强制只处理 IPv6，
/// 由独立的 IPv4 socket 负责 IPv4，避免系统默认双栈策略导致二选一。
async fn bind_listener(address: &str) -> Result<tokio::net::TcpListener, String> {
    let addr: SocketAddr = address
        .parse()
        .map_err(|err| format!("监听地址不是合法 IP：{address}（{err}）"))?;
    let domain = if addr.is_ipv4() {
        socket2::Domain::IPV4
    } else {
        socket2::Domain::IPV6
    };
    let socket = socket2::Socket::new(domain, socket2::Type::STREAM, Some(socket2::Protocol::TCP))
        .map_err(|err| format!("无法创建监听套接字：{err}"))?;
    let _ = socket.set_reuse_address(true);
    if addr.is_ipv6() {
        socket
            .set_only_v6(true)
            .map_err(|err| format!("无法设置 IPv6-only 监听：{err}"))?;
    }
    socket
        .set_nonblocking(true)
        .map_err(|err| format!("无法设置非阻塞：{err}"))?;
    socket
        .bind(&addr.into())
        .map_err(|err| format!("无法监听 {address}：{err}"))?;
    socket
        .listen(1024)
        .map_err(|err| format!("无法监听 {address}：{err}"))?;

    let keepalive = socket2::TcpKeepalive::new()
        .with_time(Duration::from_secs(60))
        .with_interval(Duration::from_secs(15));
    if let Err(err) = socket.set_tcp_keepalive(&keepalive) {
        tracing::warn!("设置 TCP keepalive 失败：{err}");
    }

    let std_listener: std::net::TcpListener = socket.into();
    tokio::net::TcpListener::from_std(std_listener)
        .map_err(|err| format!("无法注册监听套接字：{err}"))
}

async fn not_found(method: Method, uri: axum::http::Uri) -> Response {
    error::AppError::not_found(format!("接口不存在：{method} {}", uri.path())).into_response()
}

async fn method_not_allowed(method: Method, uri: axum::http::Uri) -> Response {
    error::AppError::new(
        StatusCode::METHOD_NOT_ALLOWED,
        format!("不支持的方法：{method} {}", uri.path()),
    )
    .into_response()
}
