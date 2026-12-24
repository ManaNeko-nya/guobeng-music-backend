//! Guobeng Music Server 后端（Rust 版）：艺人 / 专辑 / 歌曲 / 歌词 / 收藏 / 历史 / 账户。

mod backup;
mod cursor;
mod db;
mod dto;
mod error;
mod extract;
mod fileutil;
mod hydrate;
mod lyrics;
mod media;
mod metrics;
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

#[cfg(test)]
mod tests;

use std::{
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    extract::State,
    http::{HeaderName, HeaderValue, Method, Request, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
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
    ensure_config, Overrides, Settings, API_PREFIX, API_VERSION, API_VERSION_TAG, APP_NAME,
    SUPPORTED_API_VERSIONS,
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
    /// 只初始化数据库与 root 账户后退出
    #[arg(long)]
    init_only: bool,
    /// 扫描缺少文件哈希的本地音频，补算 MD5 与 SHA-256 后退出
    #[arg(long)]
    backfill_hashes: bool,
    /// 导出备份（数据库一致性快照 + 媒体文件 + manifest.json）到指定空目录后退出
    #[arg(long, value_name = "DIR")]
    export_backup: Option<PathBuf>,
    /// 从指定备份目录导入到当前 data 目录（要求目标为空）后退出
    #[arg(long, value_name = "DIR")]
    import_backup: Option<PathBuf>,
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
    })?;
    let _log_guard = init_tracing(settings.debug, &settings.log_format, &settings.data_dir);

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("无法创建运行时：{err}"))?;

    runtime.block_on(async move {
        ensure_config(&settings.base_dir);
        if let Some(source) = cli.import_backup.clone() {
            let report = crate::backup::import_backup(&settings, &source).await?;
            let pool = db::init(&settings).await?;
            if let Some(account) = ensure_root_account(&pool, &settings).await? {
                println!("{}", root_notice(&account));
            }
            println!(
                "备份导入完成：数据库 {} 字节，媒体 {} 个文件 / {} 字节，已执行数据库迁移。",
                report.database_bytes, report.media_files, report.media_bytes
            );
            return Ok(());
        }
        let pool = db::init(&settings).await?;
        if let Some(target) = cli.export_backup.clone() {
            let report = crate::backup::export_backup(&settings, &pool, &target).await?;
            println!(
                "备份导出完成：目录 {}，数据库 {} 字节，媒体 {} 个文件 / {} 字节。",
                target.display(),
                report.database_bytes,
                report.media_files,
                report.media_bytes
            );
            return Ok(());
        }
        if cli.backfill_hashes {
            let summary = crate::media::backfill_track_hashes(&pool, &settings).await?;
            println!(
                "哈希补算完成：扫描 {} 首，更新 {} 首，跳过外链/无本地路径 {} 首，文件缺失 {} 首，失败 {} 首。",
                summary.scanned,
                summary.updated,
                summary.skipped_external,
                summary.skipped_missing,
                summary.failed
            );
            return Ok(());
        }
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

/// 日志只写入本地文件 `data/server.log`（不对外提供任何 HTTP 日志接口）：
/// 请求线程只把日志事件丢进有界队列，队列满就丢弃，绝不等待磁盘或终端。
/// 这样即使 stdout/文件系统卡住，业务请求也不会被日志拖死。
/// `LOG_FORMAT=json` 时每行输出一个 JSON 对象，便于日志系统采集。
fn init_tracing(
    debug: bool,
    log_format: &str,
    data_dir: &std::path::Path,
) -> Option<WorkerGuard> {
    let filter = || {
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
            if debug {
                tracing_subscriber::EnvFilter::new("info,guobeng_music_server=debug")
            } else {
                tracing_subscriber::EnvFilter::new("info")
            }
        })
    };
    let json = log_format.eq_ignore_ascii_case("json");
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
            let builder = tracing_subscriber::fmt()
                .with_env_filter(filter())
                .with_target(false)
                .with_ansi(false)
                .with_writer(writer);
            if json {
                let _ = builder.event_format(JsonLogFormatter).try_init();
            } else {
                let _ = builder.try_init();
            }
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
            let builder = tracing_subscriber::fmt()
                .with_env_filter(filter())
                .with_target(false)
                .with_writer(writer);
            if json {
                let _ = builder.event_format(JsonLogFormatter).try_init();
            } else {
                let _ = builder.try_init();
            }
            Some(guard)
        }
    }
}

/// 自定义 JSON 日志格式器：不引入额外依赖，把 tracing 事件序列化为单行 JSON。
struct JsonLogFormatter;

struct JsonFieldVisitor(serde_json::Map<String, serde_json::Value>);

impl tracing::field::Visit for JsonFieldVisitor {
    fn record_f64(&mut self, field: &tracing::field::Field, value: f64) {
        self.0.insert(field.name().to_string(), serde_json::json!(value));
    }

    fn record_i64(&mut self, field: &tracing::field::Field, value: i64) {
        self.0.insert(field.name().to_string(), serde_json::json!(value));
    }

    fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
        self.0.insert(field.name().to_string(), serde_json::json!(value));
    }

    fn record_bool(&mut self, field: &tracing::field::Field, value: bool) {
        self.0.insert(field.name().to_string(), serde_json::json!(value));
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.0.insert(field.name().to_string(), serde_json::json!(value));
    }

    fn record_error(
        &mut self,
        field: &tracing::field::Field,
        value: &(dyn std::error::Error + 'static),
    ) {
        self.0
            .insert(field.name().to_string(), serde_json::json!(value.to_string()));
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.insert(
            field.name().to_string(),
            serde_json::json!(format!("{value:?}")),
        );
    }
}

impl<S, N> tracing_subscriber::fmt::format::FormatEvent<S, N> for JsonLogFormatter
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
    N: for<'a> tracing_subscriber::fmt::format::FormatFields<'a> + 'static,
{
    fn format_event(
        &self,
        _ctx: &tracing_subscriber::fmt::FmtContext<'_, S, N>,
        mut writer: tracing_subscriber::fmt::format::Writer<'_>,
        event: &tracing::Event<'_>,
    ) -> std::fmt::Result {
        let metadata = event.metadata();
        let mut visitor = JsonFieldVisitor(serde_json::Map::new());
        event.record(&mut visitor);
        let mut object = serde_json::Map::new();
        object.insert(
            "timestamp".to_string(),
            serde_json::json!(chrono::Utc::now()
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
        );
        object.insert(
            "level".to_string(),
            serde_json::json!(metadata.level().as_str()),
        );
        object.insert(
            "target".to_string(),
            serde_json::json!(metadata.target()),
        );
        for (key, value) in visitor.0 {
            if object.contains_key(&key) {
                object.insert(format!("field.{key}"), value);
            } else {
                object.insert(key, value);
            }
        }
        let text = serde_json::to_string(&serde_json::Value::Object(object))
            .map_err(|_| std::fmt::Error)?;
        writer.write_str(&text)?;
        writer.write_char('\n')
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
        .map_err(|err| format!("密码处理失败：{err}"))?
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

    // root_password.txt 只放纯密码，方便脚本 `cat` 直接读取；说明单独放 notice 文件。
    let file = settings.data_dir.join("root_password.txt");
    let notice_file = settings.data_dir.join("root_password.notice.txt");
    std::fs::write(&file, format!("{password}\n"))
        .map_err(|err| format!("写入密码文件失败：{err}"))?;
    let notice = format!(
        "{APP_NAME} root 账户（首次启动自动生成）\n\
         用户名: root\n\
         创建时间: {}\n\n\
         说明：\n\
         1. root 与普通账户一样可从任意地址登录；\n\
         2. 强烈建议另建一个 admin 账户日常使用，不要长期使用 root；\n\
         3. 登录后请尽快修改密码，并删除 root_password.txt 与 root_password.notice.txt；\n\
         4. 若忘记密码，可删除数据库后重新初始化。\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
    );
    std::fs::write(&notice_file, notice)
        .map_err(|err| format!("写入密码说明文件失败：{err}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for path in [&file, &notice_file] {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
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
    let exposed = [
        HeaderName::from_static("x-request-id"),
        HeaderName::from_static("x-api-version"),
        HeaderName::from_static("deprecation"),
        HeaderName::from_static("sunset"),
        HeaderName::from_static("link"),
    ];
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
/// 否则 access token 过期后无法续期，只能反复重新登录；
/// 健康探针 `/health`、`/healthz` 也必须始终放行，否则容器编排会反复重启。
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
        "/api/v1/auth/login"
            | "/api/v1/auth/register"
            | "/api/v1/auth/refresh"
            | "/health"
            | "/healthz"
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
            Err(MediaLinkError::Expired) => AppError::forbidden("媒体链接已过期，请重新获取")
                .with_error_code("media_link_expired")
                .into_response(),
            Err(MediaLinkError::Invalid) => AppError::forbidden("媒体链接无效")
                .with_error_code("media_link_invalid")
                .into_response(),
            Err(MediaLinkError::Missing) => AppError::unauthorized("请使用媒体签名链接访问")
                .with_error_code("media_link_missing")
                .into_response(),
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

/// 旧 `md5` 参数的弃用截止时间（HTTP-date，写入 `Sunset` 响应头）。
const MD5_SUNSET_HTTP_DATE: &str = "Wed, 30 Jun 2027 23:59:59 GMT";
const DEPRECATION_DOC_LINK: &str =
    "<https://github.com/ManaNeko-nya/guobeng-music-backend/blob/main/docs/api/15-%E7%89%88%E6%9C%AC%E4%B8%8E%E5%BC%83%E7%94%A8%E7%AD%96%E7%95%A5.md>; rel=\"deprecation\"";

/// 请求带了 `X-API-Version` 但不是受支持版本时返回 None 表示拒绝（406）。
fn request_api_version_ok(headers: &axum::http::HeaderMap) -> bool {
    match headers
        .get("x-api-version")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        None => true,
        Some(raw) => SUPPORTED_API_VERSIONS
            .iter()
            .any(|supported| raw.eq_ignore_ascii_case(supported)),
    }
}

/// 是否使用了已弃用的 `md5` 查询参数（/api/v1/tracks?md5=...）。
fn uses_deprecated_md5_param(path: &str, query: Option<&str>) -> bool {
    if path != format!("{API_PREFIX}/tracks") {
        return false;
    }
    let Some(query) = query else { return false };
    query.split('&').any(|pair| {
        let key = pair.split('=').next().unwrap_or("");
        key == "md5"
    })
}

/// 把 request_id 注入 JSON 错误响应体，客户端无需读响应头也能带上排障标识。
/// 仅处理 Content-Length 不超过 64KB 的 JSON 错误响应；其余响应原样返回。
async fn inject_request_id(response: Response, request_id: &str) -> Response {
    if !response.status().is_client_error() && !response.status().is_server_error() {
        return response;
    }
    let is_json = response
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.to_ascii_lowercase().starts_with("application/json"))
        .unwrap_or(false);
    if !is_json {
        return response;
    }

    let (mut parts, body) = response.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 64 * 1024).await else {
        return Response::from_parts(parts, axum::body::Body::empty());
    };
    let rewritten = match serde_json::from_slice::<serde_json::Value>(&bytes) {
        Ok(serde_json::Value::Object(mut map)) if map.contains_key("code") => {
            map.insert(
                "request_id".to_string(),
                serde_json::Value::String(request_id.to_string()),
            );
            serde_json::to_vec(&serde_json::Value::Object(map)).ok()
        }
        _ => None,
    };
    let payload = rewritten.unwrap_or(bytes.to_vec());
    parts.headers.remove(axum::http::header::TRANSFER_ENCODING);
    if let Ok(value) = HeaderValue::from_str(&payload.len().to_string()) {
        parts.headers.insert(axum::http::header::CONTENT_LENGTH, value);
    }
    Response::from_parts(parts, axum::body::Body::from(payload))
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
    let query = request.uri().query().map(|value| value.to_string());
    let started = Instant::now();
    let streaming_upload = path.contains("/upload") || path.contains("/audio");
    let version_ok = request_api_version_ok(request.headers());
    let deprecated_md5 = uses_deprecated_md5_param(&path, query.as_deref());

    let mut response = if !version_ok {
        AppError::new(
            StatusCode::NOT_ACCEPTABLE,
            format!(
                "不支持的 API 版本，仅支持：{}",
                SUPPORTED_API_VERSIONS.join(", ")
            ),
        )
        .with_error_code("unsupported_api_version")
        .into_response()
    } else if streaming_upload {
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
                AppError::new(StatusCode::GATEWAY_TIMEOUT, "请求处理超时")
                    .with_error_code("request_timeout")
                    .into_response()
            }
        }
    };

    response = inject_request_id(response, &request_id).await;

    if let Ok(value) = HeaderValue::from_str(&request_id) {
        response.headers_mut().insert("x-request-id", value);
    }
    response
        .headers_mut()
        .insert("x-api-version", HeaderValue::from_static(API_VERSION_TAG));
    if deprecated_md5 {
        let headers = response.headers_mut();
        headers.insert("deprecation", HeaderValue::from_static("true"));
        headers.insert("sunset", HeaderValue::from_static(MD5_SUNSET_HTTP_DATE));
        headers.insert("link", HeaderValue::from_static(DEPRECATION_DOC_LINK));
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

    let elapsed = started.elapsed();
    state.metrics.record_request(response.status().as_u16(), elapsed);
    if state.settings.debug {
        tracing::debug!(
            "{} {} -> {} ({:.1} ms) request_id={}",
            method,
            path,
            response.status().as_u16(),
            elapsed.as_secs_f64() * 1000.0,
            request_id
        );
    }
    response
}

async fn serve(pool: SqlitePool, settings: Settings) -> Result<(), String> {
    let settings = Arc::new(settings);
    let runtime = Arc::new(RuntimeConfig::new(settings.config_path()));
    runtime.start_watch();
    let limiter = Arc::new(LoginRateLimiter::new(
        pool.clone(),
        settings.login_max_attempts,
        settings.login_window_seconds,
        settings.lock_seconds,
    ));
    let ip_limiter = Arc::new(LoginRateLimiter::new(
        pool.clone(),
        settings.login_max_attempts.saturating_mul(4),
        settings.login_window_seconds,
        settings.lock_seconds,
    ));
    let upload_throttle = Arc::new(crate::security::UploadThrottle::new(
        pool.clone(),
        settings.upload_rate_limit_per_minute,
    ));
    let state = AppState {
        db: pool,
        runtime,
        limiter,
        ip_limiter,
        upload_throttle,
        settings: settings.clone(),
        password_slots: Arc::new(tokio::sync::Semaphore::new(2)),
        upload_slots: Arc::new(tokio::sync::Semaphore::new(2)),
        view_dedup: Arc::new(crate::view_dedup::ViewDedup::new(Duration::from_secs(600))),
        metrics: Arc::new(crate::metrics::Metrics::new()),
    };

    crate::metrics::spawn_writer(state.clone());
    let app = build_app(state, &settings);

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

fn build_app(state: AppState, settings: &crate::settings::Settings) -> Router {
    let router = Router::new()
        .nest(API_PREFIX, routes::api_router())
        .merge(routes::media::router())
        .merge(routes::health::router());
    router
        .fallback(not_found)
        .method_not_allowed_fallback(method_not_allowed)
        .layer(middleware::from_fn_with_state(state.clone(), guest_gate))
        .layer(middleware::from_fn_with_state(state.clone(), request_context))
        .layer(cors_layer(settings))
        .with_state(state)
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
