//! 进程级配置：命令行 > 环境变量 > 根目录 config.json > 默认值。
//!
//! 只读一次：端口与数据目录改完必须重启；业务开关见 runtime_config。
//! config.json 中缺失的键会在启动时按默认值补齐写回，避免用户看不到可选项。

use std::{
    fs,
    net::IpAddr,
    path::{Path, PathBuf},
};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rand::RngCore;
use serde_json::{Map, Value};

pub const APP_NAME: &str = "Guobeng Music Server";
pub const API_PREFIX: &str = "/api/v1";
pub const API_VERSION: &str = "2.15.0";
/// 当前 URL 主版本号，写入所有响应的 `X-API-Version` 头。
pub const API_VERSION_TAG: &str = "v1";
pub const SUPPORTED_API_VERSIONS: &[&str] = &[API_VERSION_TAG];

pub const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "bmp"];
pub const AUDIO_EXTENSIONS: &[&str] = &["mp3", "flac", "wav", "m4a", "aac", "ogg", "opus"];

pub const MAX_IMAGE_SIZE: u64 = 10 * 1024 * 1024;
pub const MAX_AUDIO_SIZE: u64 = 1024 * 1024 * 1024;

const DEFAULT_PORT: u16 = 8000;
const DEFAULT_HOST: &str = "127.0.0.1";
const DEFAULT_HOST_IPV6: &str = "::1";
const DEFAULT_PASSWORD_MIN_LENGTH: usize = 12;
const MIN_PASSWORD_MIN_LENGTH: usize = 8;
const MAX_PASSWORD_MIN_LENGTH: usize = 128;
const DEFAULT_LOG_FORMAT: &str = "text";
const DEFAULT_SEARCH_MAX_CANDIDATES: i64 = 5000;
const MIN_SEARCH_MAX_CANDIDATES: i64 = 100;
const MAX_SEARCH_MAX_CANDIDATES: i64 = 100_000;
const DEFAULT_UPLOAD_RATE_LIMIT: usize = 10;
const MAX_UPLOAD_RATE_LIMIT: usize = 600;
const DEFAULT_MEDIA_QUOTA_MB: u64 = 0;
const DEFAULT_DISK_MIN_FREE_MB: u64 = 256;
const MAX_STORAGE_MB: u64 = 10_485_760;
const DEFAULT_METRICS_INTERVAL_SECONDS: u64 = 60;
const MIN_METRICS_INTERVAL_SECONDS: u64 = 5;
const MAX_METRICS_INTERVAL_SECONDS: u64 = 3600;

#[derive(Debug, Default)]
pub struct Overrides {
    pub base_dir: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub host: Option<String>,
    pub host_ipv6: Option<String>,
    pub port: Option<u16>,
    pub debug: bool,
}

#[derive(Debug)]
pub struct Settings {
    pub debug: bool,
    pub host: String,
    /// 空串表示关闭 IPv6 监听；非空时必须填写 IPv6 地址。
    pub host_ipv6: String,
    pub port: u16,
    pub base_dir: PathBuf,
    pub data_dir: PathBuf,
    pub media_dir: PathBuf,
    pub database_path: PathBuf,
    pub secret_key: String,
    /// 密钥轮换过渡期仍可验签的旧密钥列表（不用于签发新令牌）。
    pub previous_secret_keys: Vec<String>,
    pub access_token_ttl: i64,
    pub refresh_token_ttl: i64,
    pub cors_origins: Vec<String>,
    pub login_max_attempts: usize,
    pub login_window_seconds: i64,
    pub lock_seconds: i64,
    pub password_min_length: usize,
    /// 日志格式：`text`（默认）或 `json`；始终只写 `data/server.log`，不提供 HTTP 访问。
    pub log_format: String,
    /// 模糊搜索单次参与内存排序的候选上限。
    pub search_max_candidates: i64,
    /// 单 IP 每分钟最多上传次数；0 表示关闭限流。
    pub upload_rate_limit_per_minute: usize,
    /// 媒体目录总容量配额（MB）；0 表示不限制。
    pub media_quota_mb: u64,
    /// 上传前要求磁盘保留的最小可用空间（MB）；0 表示不检查。
    pub disk_min_free_mb: u64,
    /// metrics.json 写出间隔（秒）；0 表示关闭。
    pub metrics_interval_seconds: u64,
}

impl Settings {
    pub fn load(overrides: Overrides) -> Result<Self, String> {
        let base_dir = match overrides.base_dir {
            Some(dir) => dir,
            None => exe_dir()?,
        };
        let base_dir = absolutize(&base_dir);

        let data_dir = match overrides.data_dir.or_else(|| env_path("MUSIC_SERVER_DATA_DIR")) {
            Some(dir) if dir.is_absolute() => dir,
            Some(dir) => base_dir.join(dir),
            None => base_dir.join("data"),
        };

        fs::create_dir_all(&data_dir)
            .map_err(|err| format!("无法创建数据目录 {}：{err}", data_dir.display()))?;
        let media_dir = data_dir.join("media");
        for sub in ["covers", "avatars", "audio"] {
            fs::create_dir_all(media_dir.join(sub))
                .map_err(|err| format!("无法创建媒体目录：{err}"))?;
        }

        let config = read_config_object(&base_dir.join("config.json"));
        let port = resolve_port(overrides.port, &config);

        let secret_key = load_or_create_secret(&data_dir)?;
        let previous_secret_keys = load_previous_secrets(&data_dir, &secret_key);

        let host = overrides
            .host
            .or_else(|| env_string("MUSIC_SERVER_HOST"))
            .or_else(|| config_string(&config, "host"))
            .unwrap_or_else(|| DEFAULT_HOST.to_string())
            .trim()
            .to_string();
        let host_ipv6 = overrides
            .host_ipv6
            .or_else(|| env_string("MUSIC_SERVER_HOST_IPV6"))
            .or_else(|| config_string(&config, "host_ipv6"))
            .unwrap_or_else(|| DEFAULT_HOST_IPV6.to_string())
            .trim()
            .to_string();
        validate_bind_addresses(&host, &host_ipv6)?;

        let password_min_length = resolve_password_min_length(&config);
        let log_format = resolve_log_format(&config);
        let search_max_candidates = resolve_i64_setting(
            &config,
            "MUSIC_SERVER_SEARCH_MAX_CANDIDATES",
            "search_max_candidates",
            DEFAULT_SEARCH_MAX_CANDIDATES,
            MIN_SEARCH_MAX_CANDIDATES,
            MAX_SEARCH_MAX_CANDIDATES,
        );
        let upload_rate_limit_per_minute = resolve_u64_setting(
            &config,
            "MUSIC_SERVER_UPLOAD_RATE_LIMIT",
            "upload_rate_limit_per_minute",
            DEFAULT_UPLOAD_RATE_LIMIT as u64,
            0,
            MAX_UPLOAD_RATE_LIMIT as u64,
        ) as usize;
        let media_quota_mb = resolve_u64_setting(
            &config,
            "MUSIC_SERVER_MEDIA_QUOTA_MB",
            "media_quota_mb",
            DEFAULT_MEDIA_QUOTA_MB,
            0,
            MAX_STORAGE_MB,
        );
        let disk_min_free_mb = resolve_u64_setting(
            &config,
            "MUSIC_SERVER_DISK_MIN_FREE_MB",
            "disk_min_free_mb",
            DEFAULT_DISK_MIN_FREE_MB,
            0,
            MAX_STORAGE_MB,
        );
        let metrics_interval_seconds = {
            let value = resolve_u64_setting(
                &config,
                "MUSIC_SERVER_METRICS_INTERVAL_SECONDS",
                "metrics_interval_seconds",
                DEFAULT_METRICS_INTERVAL_SECONDS,
                0,
                MAX_METRICS_INTERVAL_SECONDS,
            );
            if value > 0 && value < MIN_METRICS_INTERVAL_SECONDS {
                tracing::error!(
                    "metrics_interval_seconds 必须为 0（关闭）或 {MIN_METRICS_INTERVAL_SECONDS}-{MAX_METRICS_INTERVAL_SECONDS} 秒，已使用默认值 {DEFAULT_METRICS_INTERVAL_SECONDS}"
                );
                DEFAULT_METRICS_INTERVAL_SECONDS
            } else {
                value
            }
        };
        let debug = overrides.debug || env_flag("MUSIC_SERVER_DEBUG");
        let cors_origins = env_string("MUSIC_SERVER_CORS_ORIGINS")
            .map(|raw| {
                raw.split(',')
                    .map(|item| item.trim().to_string())
                    .filter(|item| !item.is_empty())
                    .collect::<Vec<_>>()
            })
            .filter(|list| !list.is_empty())
            .unwrap_or_default();

        Ok(Self {
            debug,
            host,
            host_ipv6,
            port,
            base_dir,
            database_path: data_dir.join("music.db"),
            media_dir,
            data_dir,
            secret_key,
            previous_secret_keys,
            access_token_ttl: 30 * 60,
            refresh_token_ttl: 7 * 24 * 3600,
            cors_origins,
            login_max_attempts: 8,
            login_window_seconds: 300,
            lock_seconds: 300,
            password_min_length,
            log_format,
            search_max_candidates,
            upload_rate_limit_per_minute,
            media_quota_mb,
            disk_min_free_mb,
            metrics_interval_seconds,
        })
    }

    pub fn config_path(&self) -> PathBuf {
        self.base_dir.join("config.json")
    }
}

/// 程序自身所在目录：`config.json` 与 `data/` 默认落在这里，
/// 与启动时的工作目录无关，避免从任意目录启动就多出一份空库。
fn exe_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|err| format!("无法获取程序路径：{err}"))?;
    exe.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("无法确定程序所在目录：{}", exe.display()))
}

fn absolutize(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(path))
        .unwrap_or_else(|_| path.to_path_buf())
}

fn env_string(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn env_flag(name: &str) -> bool {
    env_flag_default(name, false)
}

fn env_flag_default(name: &str, default: bool) -> bool {
    match env_string(name) {
        Some(value) => matches!(
            value.to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        None => default,
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    env_string(name).map(PathBuf::from)
}

/// host 只接受 IPv4，host_ipv6 只接受 IPv6；空串表示关闭对应地址族。
fn validate_bind_addresses(host: &str, host_ipv6: &str) -> Result<(), String> {
    if host.is_empty() && host_ipv6.is_empty() {
        return Err("host 与 host_ipv6 不能同时为空".to_string());
    }
    if !host.is_empty() {
        match host.parse::<IpAddr>() {
            Ok(IpAddr::V4(_)) => {}
            Ok(IpAddr::V6(_)) => return Err(format!("host 必须是 IPv4 地址，当前为：{host}")),
            Err(_) => return Err(format!("host 不是合法 IP 地址：{host}")),
        }
    }
    if !host_ipv6.is_empty() {
        match host_ipv6.parse::<IpAddr>() {
            Ok(IpAddr::V6(_)) => {}
            Ok(IpAddr::V4(_)) => {
                return Err(format!("host_ipv6 必须是 IPv6 地址，当前为：{host_ipv6}"))
            }
            Err(_) => return Err(format!("host_ipv6 不是合法 IP 地址：{host_ipv6}")),
        }
    }
    Ok(())
}

/// 端口优先级：命令行 > MUSIC_SERVER_PORT > config.json backend_port > 8000。
fn resolve_port(cli_port: Option<u16>, config: &Map<String, Value>) -> u16 {
    if let Some(port) = cli_port {
        return port;
    }
    if let Some(raw) = env_string("MUSIC_SERVER_PORT") {
        match raw.parse::<u16>() {
            Ok(port) if port > 0 => return port,
            _ => tracing::error!("环境变量 MUSIC_SERVER_PORT 不是合法端口，已忽略：{raw}"),
        }
    }
    match config.get("backend_port") {
        Some(value) => port_from_value(value, "backend_port").unwrap_or(DEFAULT_PORT),
        None => DEFAULT_PORT,
    }
}

/// 配置文件里的端口值：整数或纯数字字符串，范围 1-65535；非法值记日志后按缺失处理。
fn port_from_value(value: &Value, key: &str) -> Option<u16> {
    let parsed = match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.trim().parse::<u64>().ok(),
        _ => None,
    };
    match parsed {
        Some(port) if (1..=65535).contains(&port) => Some(port as u16),
        _ => {
            tracing::error!("配置项 {key} 的端口必须是 1-65535 的整数，已忽略：{value}");
            None
        }
    }
}

fn parse_password_min_length(raw: &str, key: &str) -> usize {
    match raw.trim().parse::<i64>() {
        Ok(value) if (MIN_PASSWORD_MIN_LENGTH as i64..=MAX_PASSWORD_MIN_LENGTH as i64).contains(&value) => {
            value as usize
        }
        _ => {
            tracing::error!(
                "配置项 {key} 必须是 {MIN_PASSWORD_MIN_LENGTH}-{MAX_PASSWORD_MIN_LENGTH} 的整数，已使用默认值 {DEFAULT_PASSWORD_MIN_LENGTH}"
            );
            DEFAULT_PASSWORD_MIN_LENGTH
        }
    }
}

/// 密码最小长度：环境变量 MUSIC_SERVER_PASSWORD_MIN_LENGTH > config.json 的 password_min_length > 默认 12。
fn resolve_password_min_length(config: &Map<String, Value>) -> usize {
    if let Some(raw) = env_string("MUSIC_SERVER_PASSWORD_MIN_LENGTH") {
        return parse_password_min_length(&raw, "MUSIC_SERVER_PASSWORD_MIN_LENGTH");
    }
    match config.get("password_min_length") {
        Some(Value::Number(number)) => match number.as_i64() {
            Some(value)
                if (MIN_PASSWORD_MIN_LENGTH as i64..=MAX_PASSWORD_MIN_LENGTH as i64)
                    .contains(&value) =>
            {
                value as usize
            }
            _ => {
                tracing::error!(
                    "配置项 password_min_length 必须是 {MIN_PASSWORD_MIN_LENGTH}-{MAX_PASSWORD_MIN_LENGTH} 的整数，已使用默认值 {DEFAULT_PASSWORD_MIN_LENGTH}"
                );
                DEFAULT_PASSWORD_MIN_LENGTH
            }
        },
        Some(Value::String(text)) => parse_password_min_length(text, "password_min_length"),
        Some(Value::Null) | None => DEFAULT_PASSWORD_MIN_LENGTH,
        Some(other) => {
            tracing::error!(
                "配置项 password_min_length 必须是 {MIN_PASSWORD_MIN_LENGTH}-{MAX_PASSWORD_MIN_LENGTH} 的整数，已忽略：{other}"
            );
            DEFAULT_PASSWORD_MIN_LENGTH
        }
    }
}

/// 日志格式：环境变量 `LOG_FORMAT` > `config.json` 的 `log_format` > `text`。
fn resolve_log_format(config: &Map<String, Value>) -> String {
    let raw = env_string("LOG_FORMAT")
        .or_else(|| env_string("MUSIC_SERVER_LOG_FORMAT"))
        .or_else(|| config_string(config, "log_format"));
    match raw {
        None => DEFAULT_LOG_FORMAT.to_string(),
        Some(value) => match value.to_ascii_lowercase().as_str() {
            "text" => "text".to_string(),
            "json" => "json".to_string(),
            _ => {
                tracing::error!("配置项 log_format 只支持 text / json，已使用默认值 text：{value}");
                DEFAULT_LOG_FORMAT.to_string()
            }
        },
    }
}

/// 通用整数配置：环境变量 > config.json > 默认值，越界或非法时记日志并退回默认值。
fn resolve_i64_setting(
    config: &Map<String, Value>,
    env_name: &str,
    key: &str,
    default: i64,
    min: i64,
    max: i64,
) -> i64 {
    let parse = |raw: &str, source: &str| -> Option<i64> {
        match raw.trim().parse::<i64>() {
            Ok(value) if (min..=max).contains(&value) => Some(value),
            _ => {
                tracing::error!(
                    "配置项 {source} 必须是 {min}-{max} 的整数，已使用默认值 {default}"
                );
                None
            }
        }
    };
    if let Some(raw) = env_string(env_name) {
        if let Some(value) = parse(&raw, env_name) {
            return value;
        }
        return default;
    }
    match config.get(key) {
        Some(Value::Number(number)) => match number.as_i64() {
            Some(value) if (min..=max).contains(&value) => value,
            _ => {
                tracing::error!(
                    "配置项 {key} 必须是 {min}-{max} 的整数，已使用默认值 {default}"
                );
                default
            }
        },
        Some(Value::String(text)) => parse(text, key).unwrap_or(default),
        Some(Value::Null) | None => default,
        Some(other) => {
            tracing::error!(
                "配置项 {key} 必须是 {min}-{max} 的整数，已忽略：{other}"
            );
            default
        }
    }
}

fn resolve_u64_setting(
    config: &Map<String, Value>,
    env_name: &str,
    key: &str,
    default: u64,
    min: u64,
    max: u64,
) -> u64 {
    let parse = |raw: &str, source: &str| -> Option<u64> {
        match raw.trim().parse::<i64>() {
            Ok(value) if value >= 0 && (min..=max).contains(&(value as u64)) => Some(value as u64),
            _ => {
                tracing::error!(
                    "配置项 {source} 必须是 {min}-{max} 的整数，已使用默认值 {default}"
                );
                None
            }
        }
    };
    if let Some(raw) = env_string(env_name) {
        if let Some(value) = parse(&raw, env_name) {
            return value;
        }
        return default;
    }
    match config.get(key) {
        Some(Value::Number(number)) => match number.as_u64() {
            Some(value) if (min..=max).contains(&value) => value,
            _ => {
                tracing::error!(
                    "配置项 {key} 必须是 {min}-{max} 的整数，已使用默认值 {default}"
                );
                default
            }
        },
        Some(Value::String(text)) => parse(text, key).unwrap_or(default),
        Some(Value::Null) | None => default,
        Some(other) => {
            tracing::error!(
                "配置项 {key} 必须是 {min}-{max} 的整数，已忽略：{other}"
            );
            default
        }
    }
}

/// 配置文件里的字符串项；空白串与非法类型按缺失处理。
fn config_string(config: &Map<String, Value>, key: &str) -> Option<String> {
    match config.get(key) {
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Some(Value::Null) | None => None,
        Some(other) => {
            tracing::error!("配置项 {key} 必须是字符串，已忽略：{other}");
            None
        }
    }
}

pub fn read_config_object(path: &Path) -> Map<String, Value> {
    match fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(map)) => map,
            Ok(_) => {
                tracing::error!("配置文件顶层必须是对象，已退回默认值：{}", path.display());
                Map::new()
            }
            Err(err) => {
                tracing::error!("配置文件解析失败，已退回默认值：{}：{err}", path.display());
                Map::new()
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Map::new(),
        Err(err) => {
            tracing::error!("配置文件读取失败，已退回默认值：{}：{err}", path.display());
            Map::new()
        }
    }
}

/// 确保唯一配置文件存在且含全部可配置项；已有值一律不动。
///
/// 写入的是**默认值**而不是本次启动的实际值：命令行临时覆盖不该被固化进文件，
/// 否则一次 `--port 9000` 会永久改掉默认端口。
pub fn ensure_config(base_dir: &Path) {
    let path = base_dir.join("config.json");
    let existed = path.exists();
    let mut map = read_config_object(&path);
    let before = map.clone();

    for key in ["allow_registration", "allow_guest"] {
        if !map.contains_key(key) {
            map.insert(key.to_string(), Value::Bool(true));
        }
    }
    if !map.contains_key("password_min_length") {
        map.insert(
            "password_min_length".to_string(),
            Value::from(DEFAULT_PASSWORD_MIN_LENGTH as u64),
        );
    }
    if !map.contains_key("log_format") {
        map.insert("log_format".to_string(), Value::from(DEFAULT_LOG_FORMAT));
    }
    if !map.contains_key("search_max_candidates") {
        map.insert(
            "search_max_candidates".to_string(),
            Value::from(DEFAULT_SEARCH_MAX_CANDIDATES),
        );
    }
    if !map.contains_key("upload_rate_limit_per_minute") {
        map.insert(
            "upload_rate_limit_per_minute".to_string(),
            Value::from(DEFAULT_UPLOAD_RATE_LIMIT as u64),
        );
    }
    if !map.contains_key("media_quota_mb") {
        map.insert("media_quota_mb".to_string(), Value::from(DEFAULT_MEDIA_QUOTA_MB));
    }
    if !map.contains_key("disk_min_free_mb") {
        map.insert("disk_min_free_mb".to_string(), Value::from(DEFAULT_DISK_MIN_FREE_MB));
    }
    if !map.contains_key("metrics_interval_seconds") {
        map.insert(
            "metrics_interval_seconds".to_string(),
            Value::from(DEFAULT_METRICS_INTERVAL_SECONDS),
        );
    }
    if !map.contains_key("backend_port") {
        map.insert("backend_port".to_string(), Value::from(DEFAULT_PORT));
    }
    if !map.contains_key("host") {
        map.insert("host".to_string(), Value::from(DEFAULT_HOST));
    }
    if !map.contains_key("host_ipv6") {
        map.insert("host_ipv6".to_string(), Value::from(DEFAULT_HOST_IPV6));
    }

    if existed && before == map {
        return;
    }
    match serde_json::to_string_pretty(&Value::Object(map)) {
        Ok(text) => {
            if let Err(err) = fs::write(&path, text + "\n") {
                tracing::error!("配置文件写入失败：{}：{err}", path.display());
            }
        }
        Err(err) => tracing::error!("配置文件序列化失败：{err}"),
    }
}

/// 轮换过渡期接受的旧密钥：
/// - 环境变量 `MUSIC_SERVER_SECRET_KEY_PREVIOUS`（逗号分隔，可放多个）；
/// - 或 `data/secret.previous.key`（与主密钥文件同样的单行格式，便于直接重命名旧文件）。
/// 旧密钥只用于验签，不会用于签发新令牌。
fn load_previous_secrets(data_dir: &Path, primary: &str) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    let mut push = |key: &str| {
        let key = key.trim();
        if !key.is_empty() && key != primary && !keys.iter().any(|existing| existing == key) {
            keys.push(key.to_string());
        }
    };
    if let Some(raw) = env_string("MUSIC_SERVER_SECRET_KEY_PREVIOUS") {
        for item in raw.split(',') {
            push(item);
        }
    }
    if let Ok(text) = fs::read_to_string(data_dir.join("secret.previous.key")) {
        push(&text);
    }
    keys
}

/// 密钥持久化到 data/secret.key；环境变量优先。
fn load_or_create_secret(data_dir: &Path) -> Result<String, String> {
    if let Some(key) = env_string("MUSIC_SERVER_SECRET_KEY") {
        return Ok(key);
    }
    let path = data_dir.join("secret.key");
    if let Ok(text) = fs::read_to_string(&path) {
        let key = text.trim().to_string();
        if !key.is_empty() {
            return Ok(key);
        }
    }
    let mut raw = [0u8; 48];
    rand::thread_rng().fill_bytes(&mut raw);
    let key = URL_SAFE_NO_PAD.encode(raw);
    fs::write(&path, &key).map_err(|err| format!("无法写入密钥文件：{err}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(key)
}
