//! Единый интерфейс ИИ-провайдеров Meet 1.0:
//! Antigravity (`agy`), Claude Code (`claude`), Codex (`codex`) и OpenAI-совместимые API (Ollama, LM Studio, OpenAI).

use meet_core::settings::LlmSettings;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use thiserror::Error;
use tracing::{info, warn};

const HTTP_TIMEOUT_SECS: u64 = 180;
const HTTP_MODELS_TIMEOUT_SECS: u64 = 15;
const CLI_TIMEOUT: Duration = Duration::from_secs(240);
const CLI_MODELS_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_CLI_STDERR_BYTES: usize = 256 * 1024;
const MAX_CLI_STDOUT_BYTES: usize = 8 * 1024 * 1024;
const CLI_STDOUT_CHANNEL_CAP: usize = 256;
const HTTP_MAX_RETRIES: u32 = 2;
const AGY_AUTH_COOLDOWN: Duration = Duration::from_secs(300);

static AGY_AUTH_FAILED_AT: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();

fn mark_agy_auth_failed() {
    let cell = AGY_AUTH_FAILED_AT.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = cell.lock() {
        *g = Some(Instant::now());
    }
}

fn clear_agy_auth_failed() {
    if let Some(cell) = AGY_AUTH_FAILED_AT.get() {
        if let Ok(mut g) = cell.lock() {
            *g = None;
        }
    }
}

fn is_agy_auth_on_cooldown() -> bool {
    let Some(cell) = AGY_AUTH_FAILED_AT.get() else {
        return false;
    };
    cell.lock()
        .ok()
        .and_then(|g| *g)
        .is_some_and(|ts| ts.elapsed() < AGY_AUTH_COOLDOWN)
}

/// Запретить дочерним CLI-процессам (`agy`) открывать вкладку системного браузера с OAuth.
fn suppress_cli_browser(cmd: &mut Command) {
    cmd.env("NO_BROWSER", "1");
    #[cfg(unix)]
    cmd.env("BROWSER", "/usr/bin/false");
    #[cfg(windows)]
    cmd.env("BROWSER", "NUL");
}

/// Выбрать `configId` и значение режима исполнения `agy acp` из ответа `session/new`
/// под выбранный режим автономии Meet.
fn resolve_agy_acp_mode(
    new_resp: &serde_json::Value,
    autonomy: crate::consent::AutonomyMode,
) -> Option<(String, String)> {
    let mode_cfg = new_resp
        .pointer("/result/configOptions")
        .and_then(|v| v.as_array())
        .and_then(|opts| {
            opts.iter().find(|opt| {
                opt.get("category").and_then(|c| c.as_str()) == Some("mode")
                    || opt.get("id").and_then(|i| i.as_str()) == Some("mode")
            })
        });
    let cfg_id = mode_cfg
        .and_then(|opt| opt.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or("mode")
        .to_string();

    let mut available: Vec<String> = mode_cfg
        .and_then(|opt| opt.get("options"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.get("value").and_then(|s| s.as_str()))
                .map(|s| s.to_string())
                .collect()
        })
        .unwrap_or_default();

    if available.is_empty() {
        available = new_resp
            .pointer("/result/modes/availableModes")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| item.get("id").and_then(|s| s.as_str()))
                    .map(|s| s.to_string())
                    .collect()
            })
            .unwrap_or_default();
    }

    if available.is_empty() {
        return None;
    }

    let preferred: &[&str] = match autonomy {
        crate::consent::AutonomyMode::Yolo | crate::consent::AutonomyMode::Auto => {
            &["auto", "accept-edits", "default"]
        }
        crate::consent::AutonomyMode::Confirm => &["default"],
        crate::consent::AutonomyMode::Readonly => &["plan", "default"],
    };

    let target = preferred
        .iter()
        .find_map(|cand| available.iter().find(|a| a.eq_ignore_ascii_case(cand)))?;
    Some((cfg_id, target.clone()))
}

/// Проверить, является ли ошибка провайдера ошибкой авторизации/входа.
/// Используется, чтобы НИКОГДА не спамить интерактивным OAuth-браузером и
/// останавливать фоновые циклы при отсутствии логина.
pub fn is_auth_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    [
        "authentication",
        "unauthenticated",
        "unauthorized",
        "http status: 401",
        "status 401",
        "invalid_api_key",
        "incorrect api key",
        "авториз",
        "требуется вход",
        "agy login",
        "agy acp --login",
        "claude login",
        "codex login",
        "not logged in",
        "login required",
        "sign in",
    ]
    .iter()
    .any(|m| lower.contains(m))
}

fn should_fallback_agy_acp_to_stream_json(err_msg: &str) -> bool {
    if is_auth_error(err_msg) {
        return false;
    }
    let lower = err_msg.to_ascii_lowercase();
    lower.contains("unknown command")
        || lower.contains("unrecognized subcommand")
        || lower.contains("unknown subcommand")
        || lower.contains("flag provided but not defined: -acp")
}

#[derive(Debug, Error)]
pub enum LlmError {
    #[error("ИИ-провайдер не найден. Установите agy, claude, codex или укажите URL OpenAI-совместимого API в настройках.")]
    NoProviderAvailable,
    #[error("Ошибка запуска провайдера {provider}: {message}")]
    Exec { provider: String, message: String },
    #[error("Не удалось разобрать JSON-ответ модели: {0}")]
    InvalidJson(String),
    #[error("Ошибка ввода-вывода: {0}")]
    Io(#[from] std::io::Error),
    #[error("Нет расшифровки для этой встречи")]
    NoTranscript,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub available: bool,
    pub binary_path: Option<String>,
    pub hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelOption {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderCheckResult {
    pub provider: String,
    pub ok: bool,
    pub elapsed_ms: u64,
    pub message: String,
    pub model: Option<String>,
    pub proxy_used: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LlmConfig {
    pub provider: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub openai_base_url: Option<String>,
    pub openai_api_key: Option<String>,
    pub proxy: Option<String>,
}

impl From<&LlmSettings> for LlmConfig {
    fn from(s: &LlmSettings) -> Self {
        let api_key = std::env::var("MEET_OPENAI_API_KEY")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| {
                std::env::var("OPENAI_API_KEY")
                    .ok()
                    .filter(|v| !v.trim().is_empty())
            })
            .or_else(|| {
                s.extra
                    .get("openai_api_key")
                    .and_then(|v| v.as_str())
                    .filter(|v| !v.trim().is_empty())
                    .map(String::from)
            });
        let proxy = s
            .proxy
            .clone()
            .filter(|p| !p.trim().is_empty())
            .or_else(|| {
                s.extra
                    .get("proxy")
                    .and_then(|v| v.as_str())
                    .filter(|p| !p.trim().is_empty())
                    .map(String::from)
            });
        Self {
            provider: s.provider.clone(),
            model: s.model.clone().filter(|m| !m.trim().is_empty()),
            effort: s.effort.clone().filter(|e| !e.trim().is_empty()),
            openai_base_url: s.openai_base_url.clone().filter(|u| !u.trim().is_empty()),
            openai_api_key: api_key,
            proxy,
        }
    }
}

/// Проверить, отключён ли прокси явно (`none` / `off` / `direct`).
pub fn is_proxy_disabled(proxy_setting: Option<&str>) -> bool {
    let Some(raw) = proxy_setting.map(str::trim) else {
        return false;
    };
    raw.eq_ignore_ascii_case("off")
        || raw.eq_ignore_ascii_case("none")
        || raw.eq_ignore_ascii_case("direct")
}

/// Проверить валидность и добавить схему к URL прокси (`http://` по умолчанию), если она не указана.
/// Claude Code, Go/Antigravity и современные HTTP-клиенты отвергают адреса без схемы или служебные слова.
fn normalize_proxy_url(raw: &str, default_scheme: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        let valid_scheme = matches!(
            scheme.to_ascii_lowercase().as_str(),
            "http" | "https" | "socks5" | "socks5h" | "socks4" | "socks4a"
        );
        let host_part = rest.split(['/', '?', '#']).next().unwrap_or("").trim();
        let host_only = host_part.rsplit('@').next().unwrap_or(host_part);
        if valid_scheme && !host_only.is_empty() {
            return Some(trimmed.to_string());
        }
        return None;
    }
    // Без схемы принимаем только `host:port` с валидным числовым портом, чтобы случайные
    // служебные слова (например, `system`, `disabled`) никогда не уезжали как `http://system`.
    let authority = trimmed.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let (host, port_str) = host_port.rsplit_once(':')?;
    let host_clean = host.trim_matches(['[', ']']);
    let port: u16 = port_str.parse().ok()?;
    if host_clean.is_empty() || port == 0 {
        return None;
    }
    Some(format!("{default_scheme}://{trimmed}"))
}

fn format_host_port_proxy(host: &str, port: &str, default_scheme: &str) -> Option<String> {
    let h = host.trim();
    if h.is_empty() {
        return None;
    }
    let p = port.trim();
    if h.contains("://") {
        if !p.is_empty() && !h.rsplit_once("://").is_some_and(|(_, rest)| rest.contains(':')) {
            Some(format!("{h}:{p}"))
        } else {
            Some(h.to_string())
        }
    } else if p.is_empty() {
        Some(format!("{default_scheme}://{h}"))
    } else {
        Some(format!("{default_scheme}://{h}:{p}"))
    }
}

/// Разрешить итоговый URL прокси с обязательной схемой (`http://` или `socks5://`).
/// Поддерживает:
/// - `None` / `""` / `"system"` / `"auto"` — системный прокси ОС (или нормализованный env);
/// - `"off"` / `"none"` / `"direct"` — без прокси (`None`);
/// - явный адрес (`"127.0.0.1:1082"`, `"http://..."`, `"socks5://..."`) — всегда нормализуется со схемой.
pub fn resolve_proxy_url(proxy_setting: Option<&str>) -> Option<String> {
    let explicit = proxy_setting.map(str::trim).filter(|s| !s.is_empty());
    if is_proxy_disabled(explicit) {
        return None;
    }
    if let Some(v) = explicit {
        if !v.eq_ignore_ascii_case("system") && !v.eq_ignore_ascii_case("auto") {
            return normalize_proxy_url(v, "http");
        }
    }

    // Проверяем уже заданный прокси в окружении (нормализуя, если там нет схемы)
    for var in ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"] {
        if let Ok(val) = std::env::var(var) {
            if let Some(norm) = normalize_proxy_url(&val, "http") {
                return Some(norm);
            }
        }
    }
    detect_system_proxy()
}

/// Разрешить URL прокси для `LlmConfig`.
fn resolve_proxy(cfg: &LlmConfig) -> Option<String> {
    resolve_proxy_url(cfg.proxy.as_deref())
}

/// Пробросить `llm.proxy` (или системный прокси со схемой) в дочерние CLI-провайдеры.
fn apply_proxy_env(cmd: &mut Command, cfg: &LlmConfig) {
    if is_proxy_disabled(cfg.proxy.as_deref()) {
        for k in [
            "HTTPS_PROXY",
            "HTTP_PROXY",
            "https_proxy",
            "http_proxy",
            "ALL_PROXY",
            "all_proxy",
        ] {
            cmd.env_remove(k);
        }
        return;
    }
    if let Some(p) = resolve_proxy(cfg) {
        cmd.env("HTTPS_PROXY", &p)
            .env("HTTP_PROXY", &p)
            .env("https_proxy", &p)
            .env("http_proxy", &p);
        if p.to_ascii_lowercase().starts_with("socks") {
            cmd.env("ALL_PROXY", &p).env("all_proxy", &p);
        } else {
            cmd.env_remove("ALL_PROXY").env_remove("all_proxy");
        }
    }
}

#[allow(dead_code)]
fn parse_macos_scutil_proxy(text: &str) -> Option<String> {
    let mut https_on = false;
    let mut https_host = String::new();
    let mut https_port = String::new();
    let mut http_on = false;
    let mut http_host = String::new();
    let mut http_port = String::new();
    let mut socks_on = false;
    let mut socks_host = String::new();
    let mut socks_port = String::new();
    for line in text.lines() {
        let t = line.trim();
        if let Some((k, v)) = t.split_once(':') {
            let k = k.trim();
            let v = v.trim();
            match k {
                "HTTPSEnable" => https_on = v == "1",
                "HTTPSProxy" => https_host = v.to_string(),
                "HTTPSPort" => https_port = v.to_string(),
                "HTTPEnable" => http_on = v == "1",
                "HTTPProxy" => http_host = v.to_string(),
                "HTTPPort" => http_port = v.to_string(),
                "SOCKSEnable" => socks_on = v == "1",
                "SOCKSProxy" => socks_host = v.to_string(),
                "SOCKSPort" => socks_port = v.to_string(),
                _ => {}
            }
        }
    }
    if https_on && !https_host.is_empty() {
        return format_host_port_proxy(&https_host, &https_port, "http");
    }
    if http_on && !http_host.is_empty() {
        return format_host_port_proxy(&http_host, &http_port, "http");
    }
    if socks_on && !socks_host.is_empty() {
        return format_host_port_proxy(&socks_host, &socks_port, "socks5");
    }
    None
}

#[cfg(target_os = "macos")]
fn detect_system_proxy() -> Option<String> {
    let out = Command::new("scutil")
        .arg("--proxy")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_macos_scutil_proxy(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(target_os = "windows")]
fn detect_system_proxy() -> Option<String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = Command::new("reg")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_windows_reg_proxy(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn detect_system_proxy() -> Option<String> {
    None
}

#[allow(dead_code)]
fn parse_windows_reg_proxy(text: &str) -> Option<String> {
    let mut enabled = false;
    let mut server: Option<String> = None;
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 3 {
            match parts[0] {
                "ProxyEnable" => {
                    let v = parts[2].trim();
                    enabled = v == "0x1" || v == "1";
                }
                "ProxyServer" => {
                    server = Some(parts[2..].join(" "));
                }
                _ => {}
            }
        }
    }
    if !enabled {
        return None;
    }
    let raw = server?.trim().to_string();
    if raw.is_empty() {
        return None;
    }
    // Формат реестра может быть `host:port` или `http=1.2.3.4:8080;https=1.2.3.4:8443;socks=1.2.3.4:1080`
    let (picked, default_scheme) = if raw.contains('=') {
        if let Some(v) = raw.split(';').find_map(|entry| {
            let (k, v) = entry.trim().split_once('=')?;
            k.eq_ignore_ascii_case("https").then(|| v.trim().to_string())
        }) {
            (v, "http")
        } else if let Some(v) = raw.split(';').find_map(|entry| {
            let (k, v) = entry.trim().split_once('=')?;
            k.eq_ignore_ascii_case("http").then(|| v.trim().to_string())
        }) {
            (v, "http")
        } else {
            let v = raw.split(';').find_map(|entry| {
                let (k, v) = entry.trim().split_once('=')?;
                k.eq_ignore_ascii_case("socks").then(|| v.trim().to_string())
            })?;
            (v, "socks5")
        }
    } else {
        (raw, "http")
    };
    normalize_proxy_url(&picked, default_scheme)
}

#[derive(Debug, Clone, Default)]
pub struct LlmRequest {
    pub system: String,
    pub prompt: String,
    pub json_only: bool,
    /// Интерактивный режим ассистента: подключать пользовательские скиллы, плагины,
    /// MCP-серверы и инструменты окружения (для чата — `true`, для фоновых задач — `false`).
    pub allow_mcp: bool,
    /// Рабочая папка (папка встречи или базы знаний).
    pub cwd: Option<PathBuf>,
    /// Дополнительные директории (`--add-dir`: папка встречи, база знаний, архив записей).
    pub add_dirs: Vec<PathBuf>,
    /// Режим автономности (`"readonly"` | `"confirm"` | `"auto"`).
    pub autonomy: String,
    /// Закрытые папки/пути, к которым ассистенту запрещено обращаться.
    pub kb_exclude: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmResponse {
    pub text: String,
    pub provider: String,
    pub model: Option<String>,
    pub elapsed_ms: u64,
}

/// Найти бинарник CLI в PATH и стандартных пользовательских папках (`~/.local/bin`, `~/.claude/local`,
/// `~/.nvm`, `/opt/homebrew/bin`, `%APPDATA%\npm` и др.).
pub fn find_binary(name: &str) -> Option<PathBuf> {
    let candidates: Vec<String> = if cfg!(windows) {
        vec![format!("{name}.exe"), format!("{name}.cmd"), name.to_string()]
    } else {
        vec![name.to_string()]
    };

    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(path_var) = std::env::var("PATH") {
        dirs.extend(std::env::split_paths(&path_var));
    }
    if let Some(home) = dirs::home_dir() {
        dirs.push(home.join(".local").join("bin"));
        dirs.push(home.join(".claude").join("local"));
        dirs.push(home.join(".npm-global").join("bin"));
        dirs.push(home.join(".bun").join("bin"));
        dirs.push(home.join(".volta").join("bin"));
        dirs.push(home.join(".cargo").join("bin"));
        dirs.push(home.join(".fnm").join("aliases").join("default").join("bin"));
        // Поддержка nvm: сортируем версии по убыванию, чтобы брать актуальный Node
        let nvm_dir = home.join(".nvm").join("versions").join("node");
        if let Ok(entries) = std::fs::read_dir(&nvm_dir) {
            let mut versions: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|x| x.path()))
                .filter(|p| p.is_dir())
                .collect();
            versions.sort();
            versions.reverse();
            for v in versions {
                dirs.push(v.join("bin"));
            }
        }
        if cfg!(windows) {
            dirs.push(home.join("AppData").join("Roaming").join("npm"));
            dirs.push(home.join("AppData").join("Local").join("Programs").join(name));
            dirs.push(home.join("AppData").join("Local").join("Microsoft").join("WinGet").join("Links"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
    }

    for dir in dirs {
        for cand in &candidates {
            let full = dir.join(cand);
            if full.is_file() {
                return Some(full);
            }
        }
    }
    None
}

/// Подготовить `Command` для запуска CLI-провайдера.
/// На Windows npm-обёртки (`*.cmd` / `*.bat`) не принимают многострочные аргументы через `Command::new`
/// (ограничение безопасности Rust на `cmd.exe`), поэтому для npm-шимов извлекаем целевой `.js` и
/// запускаем напрямую через `node`.
fn command_for_cli_binary(bin: &std::path::Path) -> Command {
    #[cfg(windows)]
    {
        let ext = bin
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        if matches!(ext.as_deref(), Some("cmd" | "bat")) {
            if let Some((node_bin, script)) = resolve_windows_npm_cmd_shim(bin) {
                let mut cmd = Command::new(node_bin);
                cmd.arg(script);
                return cmd;
            }
            let mut cmd = Command::new("cmd.exe");
            cmd.arg("/C").arg(bin);
            return cmd;
        }
    }
    Command::new(bin)
}

#[cfg(any(windows, test))]
fn resolve_windows_npm_cmd_shim(cmd_path: &std::path::Path) -> Option<(PathBuf, PathBuf)> {
    let content = std::fs::read_to_string(cmd_path).ok()?;
    let base_dir = cmd_path.parent()?;
    // Типовая строка npm-шима: `"%_prog%"  "%dp0%\node_modules\...\bin\codex.js" %*`
    for line in content.lines() {
        let Some(pos) = line.find("%dp0%") else {
            continue;
        };
        let after = &line[pos + "%dp0%".len()..];
        let rel_end = after.find('"').unwrap_or(after.len());
        let rel_raw = after[..rel_end].trim_start_matches(['\\', '/']);
        if rel_raw.is_empty() {
            continue;
        }
        let lower = rel_raw.to_ascii_lowercase();
        if !(lower.ends_with(".js") || lower.ends_with(".mjs") || lower.ends_with(".cjs")) {
            continue;
        }
        let script = base_dir.join(rel_raw.replace('\\', std::path::MAIN_SEPARATOR_STR));
        if script.is_file() {
            let local_node = base_dir.join("node.exe");
            let node_bin = if local_node.is_file() {
                local_node
            } else {
                find_binary("node").unwrap_or_else(|| PathBuf::from("node"))
            };
            return Some((node_bin, script));
        }
    }
    None
}

/// Нормализовать базовый URL OpenAI-совместимого API в пару `(chat_completions_url, models_url)`.
/// Поддерживает:
/// - `http://127.0.0.1:11434` (Ollama без `/v1` -> автоматически добавляет `/v1`),
/// - `http://127.0.0.1:11434/v1`,
/// - `https://api.example.com/v1/chat/completions` (для `/models` отрезает `/chat/completions`).
fn openai_api_endpoints(base: &str) -> (String, String) {
    let trimmed = base.trim().trim_end_matches('/');
    if let Some(prefix) = trimmed.strip_suffix("/chat/completions") {
        let base_root = prefix.trim_end_matches('/');
        return (trimmed.to_string(), format!("{base_root}/models"));
    }
    // Если указан голый адрес Ollama (`http://127.0.0.1:11434` без пути) — добавляем `/v1`
    let has_path = trimmed
        .split_once("://")
        .map(|(_, rest)| rest.contains('/'))
        .unwrap_or(false);
    let root = if !has_path && trimmed.contains(":11434") {
        format!("{trimmed}/v1")
    } else {
        trimmed.to_string()
    };
    (format!("{root}/chat/completions"), format!("{root}/models"))
}

/// Проверить все поддерживаемые ИИ-провайдеры.
pub fn detect_providers(cfg: &LlmConfig) -> Vec<ProviderInfo> {
    let agy = find_binary("agy");
    let claude = find_binary("claude");
    let codex = find_binary("codex");
    let openai_ok = cfg
        .openai_base_url
        .as_deref()
        .map(str::trim)
        .is_some_and(|u| !u.is_empty());

    vec![
        ProviderInfo {
            id: "agy".into(),
            name: "Antigravity CLI (agy)".into(),
            available: agy.is_some(),
            binary_path: agy.map(|p| p.to_string_lossy().into_owned()),
            hint: "Локальный CLI Antigravity с вашими моделями и авторизацией".into(),
        },
        ProviderInfo {
            id: "claude".into(),
            name: "Claude Code (claude)".into(),
            available: claude.is_some(),
            binary_path: claude.map(|p| p.to_string_lossy().into_owned()),
            hint: "Подписка Claude Pro / Max через CLI без отдельного API-ключа".into(),
        },
        ProviderInfo {
            id: "codex".into(),
            name: "OpenAI Codex (codex)".into(),
            available: codex.is_some(),
            binary_path: codex.map(|p| p.to_string_lossy().into_owned()),
            hint: "Подписка ChatGPT Plus / Pro через Codex CLI".into(),
        },
        ProviderInfo {
            id: "openai".into(),
            name: "Локальная модель или API (OpenAI-compat)".into(),
            available: openai_ok,
            binary_path: cfg.openai_base_url.clone(),
            hint: "Ollama, LM Studio, vLLM, OpenRouter или любой /v1/chat/completions".into(),
        },
    ]
}

/// Получить динамический список доступных моделей для выбранного ИИ-провайдера.
pub fn list_provider_models(cfg: &LlmConfig, provider_override: Option<&str>) -> Vec<ModelOption> {
    let prov = provider_override
        .map(normalize_provider_alias)
        .filter(|s| !s.is_empty() && s != "auto")
        .or_else(|| resolve_provider(cfg).ok())
        .unwrap_or_else(|| "agy".into());

    match prov.as_str() {
        "agy" => {
            if is_agy_auth_on_cooldown() {
                return Vec::new();
            }
            let Some(bin) = find_binary("agy") else {
                return Vec::new();
            };
            let mut cmd = command_for_cli_binary(&bin);
            apply_proxy_env(&mut cmd, cfg);
            suppress_cli_browser(&mut cmd);
            cmd.arg("models");
            let Ok(stdout) = run_cli_with_timeout("agy", cmd, None, CLI_MODELS_TIMEOUT) else {
                return Vec::new();
            };
            stdout
                .lines()
                .filter_map(|line| {
                    let mut parts = line.split('\t');
                    let id = parts.next()?.trim();
                    let label = parts.next()?.trim();
                    if id.is_empty() || id.contains(' ') {
                        return None;
                    }
                    Some(ModelOption {
                        id: id.to_string(),
                        label: label.to_string(),
                    })
                })
                .collect()
        }
        "claude" => vec![
            ModelOption { id: "sonnet".into(), label: "Claude Sonnet (рекомендуется)".into() },
            ModelOption { id: "opus".into(), label: "Claude Opus (максимальное качество)".into() },
            ModelOption { id: "haiku".into(), label: "Claude Haiku (быстрая)".into() },
        ],
        "codex" => vec![
            ModelOption { id: "gpt-5.4".into(), label: "GPT-5.4 (рекомендуется)".into() },
            ModelOption { id: "gpt-5.3-codex".into(), label: "GPT-5.3 Codex".into() },
            ModelOption { id: "gpt-5.4-mini".into(), label: "GPT-5.4 Mini (быстрая)".into() },
            ModelOption { id: "o3".into(), label: "o3 (рассуждения)".into() },
        ],
        "openai" => {
            let Some(base) = cfg.openai_base_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                return Vec::new();
            };
            let (_, url) = openai_api_endpoints(base);
            let proxy = resolve_proxy(cfg);
            let agent = build_http_agent(HTTP_MODELS_TIMEOUT_SECS, proxy.as_deref());
            let mut req = agent.get(&url);
            if let Some(key) = cfg.openai_api_key.as_deref().filter(|k| !k.is_empty()) {
                req = req.header("Authorization", &format!("Bearer {key}"));
            }
            let Ok(mut resp) = req.call() else {
                return Vec::new();
            };
            let Ok(raw) = resp.body_mut().read_to_string() else {
                return Vec::new();
            };
            let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else {
                return Vec::new();
            };
            v.get("data")
                .and_then(|d| d.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| m.get("id").and_then(|s| s.as_str()))
                        .take(50)
                        .map(|id| ModelOption {
                            id: id.to_string(),
                            label: id.to_string(),
                        })
                        .collect()
                })
                .unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

/// Проверить живое подключение и авторизацию выбранного ИИ-провайдера.
/// - `agy`: быстрый ACP handshake (`initialize` + `session/new`) без расхода токенов;
/// - `claude` / `codex`: короткий фоновый запрос без инструментов и MCP;
/// - `openai`: проверка `/models` (или `/chat/completions` при ошибке `/models`) с прокси и ключом.
pub fn test_provider_connection(
    cfg: &LlmConfig,
    provider_override: Option<&str>,
) -> ProviderCheckResult {
    let t0 = Instant::now();
    let proxy_used = resolve_proxy(cfg);
    let target = provider_override
        .map(normalize_provider_alias)
        .filter(|s| !s.is_empty() && s != "auto")
        .or_else(|| resolve_provider(cfg).ok());

    let Some(prov) = target else {
        return ProviderCheckResult {
            provider: "auto".into(),
            ok: false,
            elapsed_ms: t0.elapsed().as_millis() as u64,
            message: "Не найден ни один установленный ИИ-провайдер.".into(),
            model: None,
            proxy_used,
        };
    };

    // Если проверяем провайдер, отличный от выбранного в настройках, сбрасываем `model`,
    // чтобы модель от другого агента (например `gemini-4-*`) не сломала проверку `claude`/`codex`.
    let mut effective_cfg = cfg.clone();
    let configured_prov = normalize_provider_alias(&cfg.provider);
    if !configured_prov.is_empty() && configured_prov != "auto" && configured_prov != prov {
        effective_cfg.model = None;
    }
    let cfg = &effective_cfg;

    match prov.as_str() {
        "agy" => {
            let Some(bin) = find_binary("agy") else {
                return ProviderCheckResult {
                    provider: prov,
                    ok: false,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    message: "Бинарник agy не найден в PATH.".into(),
                    model: None,
                    proxy_used,
                };
            };
            match probe_agy_acp_handshake(&bin, cfg) {
                Ok((model_id, avail_count)) => ProviderCheckResult {
                    provider: prov,
                    ok: true,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    message: format!(
                        "Подключено (доступно моделей: {avail_count})"
                    ),
                    model: model_id,
                    proxy_used,
                },
                Err(e) => ProviderCheckResult {
                    provider: prov,
                    ok: false,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    message: e.to_string(),
                    model: cfg.model.clone(),
                    proxy_used,
                },
            }
        }
        "claude" => {
            let req = LlmRequest {
                system: "Ответь ровно одним словом: OK".into(),
                prompt: "OK?".into(),
                allow_mcp: false,
                ..Default::default()
            };
            match run_claude(cfg, &req, &mut |_| {}, &mut |_| false) {
                Ok(_) => ProviderCheckResult {
                    provider: prov,
                    ok: true,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    message: "Подключено и отвечает.".into(),
                    model: cfg.model.clone(),
                    proxy_used,
                },
                Err(e) => ProviderCheckResult {
                    provider: prov,
                    ok: false,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    message: e.to_string(),
                    model: cfg.model.clone(),
                    proxy_used,
                },
            }
        }
        "codex" => {
            let req = LlmRequest {
                system: "Ответь ровно одним словом: OK".into(),
                prompt: "OK?".into(),
                allow_mcp: false,
                ..Default::default()
            };
            match run_codex(cfg, &req, &mut |_| {}, &mut |_| false) {
                Ok(_) => ProviderCheckResult {
                    provider: prov,
                    ok: true,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    message: "Подключено и отвечает.".into(),
                    model: cfg.model.clone(),
                    proxy_used,
                },
                Err(e) => ProviderCheckResult {
                    provider: prov,
                    ok: false,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    message: e.to_string(),
                    model: cfg.model.clone(),
                    proxy_used,
                },
            }
        }
        "openai" => {
            let Some(base) = cfg
                .openai_base_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return ProviderCheckResult {
                    provider: prov,
                    ok: false,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    message: "Не указан адрес сервера OpenAI / Ollama.".into(),
                    model: None,
                    proxy_used,
                };
            };
            let (_, models_url) = openai_api_endpoints(base);
            let agent = build_http_agent(HTTP_MODELS_TIMEOUT_SECS, proxy_used.as_deref());
            let mut req = agent.get(&models_url);
            if let Some(key) = cfg.openai_api_key.as_deref().filter(|k| !k.is_empty()) {
                req = req.header("Authorization", &format!("Bearer {key}"));
            }
            match req.call() {
                Ok(mut resp) => {
                    let raw = resp.body_mut().read_to_string().unwrap_or_default();
                    let ids: Vec<String> = serde_json::from_str::<serde_json::Value>(&raw)
                        .ok()
                        .and_then(|v| {
                            v.get("data").and_then(|d| d.as_array()).map(|arr| {
                                arr.iter()
                                    .filter_map(|m| m.get("id").and_then(|s| s.as_str()).map(String::from))
                                    .collect()
                            })
                        })
                        .unwrap_or_default();
                    let requested = cfg.model.as_deref().map(str::trim).filter(|s| !s.is_empty());
                    let msg = if let Some(req_m) = requested {
                        if !ids.is_empty() && !ids.iter().any(|id| id == req_m) {
                            format!(
                                "Сервер отвечает (моделей: {}), но модель «{}» не найдена в списке",
                                ids.len(),
                                req_m
                            )
                        } else {
                            format!("Сервер отвечает (моделей: {})", ids.len())
                        }
                    } else if ids.is_empty() {
                        "Сервер отвечает".into()
                    } else {
                        format!("Сервер отвечает (моделей: {})", ids.len())
                    };
                    ProviderCheckResult {
                        provider: prov,
                        ok: true,
                        elapsed_ms: t0.elapsed().as_millis() as u64,
                        message: msg,
                        model: requested.map(String::from).or_else(|| ids.into_iter().next()),
                        proxy_used,
                    }
                }
                Err(e) => ProviderCheckResult {
                    provider: prov,
                    ok: false,
                    elapsed_ms: t0.elapsed().as_millis() as u64,
                    message: format!("Ошибка подключения к {models_url}: {e}"),
                    model: cfg.model.clone(),
                    proxy_used,
                },
            }
        }
        other => ProviderCheckResult {
            provider: other.to_string(),
            ok: false,
            elapsed_ms: t0.elapsed().as_millis() as u64,
            message: format!("Неизвестный провайдер: {other}"),
            model: None,
            proxy_used,
        },
    }
}

/// Быстрая проверка `agy acp` через `initialize` + `session/new` (без отправки промпта).
fn probe_agy_acp_handshake(
    bin: &std::path::Path,
    cfg: &LlmConfig,
) -> Result<(Option<String>, usize), LlmError> {
    let (clean_dir, cli_name) = ensure_clean_agy_dir(false)?;
    let clean_dir_str = clean_dir.to_string_lossy().into_owned();
    let mut cmd = command_for_cli_binary(bin);
    cmd.args([
        "acp",
        "--gemini-dir",
        &clean_dir_str,
        "--cli_dir_name",
        cli_name,
        "--disable-telemetry",
        "--include-default-customizations=false",
    ]);
    apply_proxy_env(&mut cmd, cfg);
    suppress_cli_browser(&mut cmd);
    configure_isolated_process_group(&mut cmd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }

    let mut child = ChildGuard(
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| LlmError::Exec {
                provider: "agy".into(),
                message: e.to_string(),
            })?,
    );
    let mut stdin = child.0.stdin.take().ok_or_else(|| LlmError::Exec {
        provider: "agy".into(),
        message: "Не удалось открыть stdin agy acp".into(),
    })?;
    let stdout = child.0.stdout.take().ok_or_else(|| LlmError::Exec {
        provider: "agy".into(),
        message: "Не удалось открыть stdout agy acp".into(),
    })?;
    let mut stderr_handle = spawn_capped_stderr(child.0.stderr.take());
    let (tx, rx) = mpsc::sync_channel::<String>(CLI_STDOUT_CHANNEL_CAP);
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut wait_id = |target_id: u64| -> Result<serde_json::Value, LlmError> {
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(LlmError::Exec {
                    provider: "agy".into(),
                    message: "Таймаут проверки agy acp (20 с). Проверьте прокси и сеть.".into(),
                });
            }
            match rx.recv_timeout((deadline - now).min(Duration::from_secs(2))) {
                Ok(line) => {
                    let Ok(val) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
                        continue;
                    };
                    if val.get("id").and_then(|v| v.as_u64()) == Some(target_id) {
                        if let Some(err) = val.get("error") {
                            let code = err.get("code").and_then(|c| c.as_i64()).unwrap_or(0);
                            let msg = err
                                .get("message")
                                .and_then(|m| m.as_str())
                                .unwrap_or("Ошибка протокола agy acp");
                            if code == -32000 && msg.contains("Authentication") {
                                mark_agy_auth_failed();
                                return Err(LlmError::Exec {
                                    provider: "agy".into(),
                                    message: "Требуется авторизация в Antigravity CLI (выполните `agy acp --login` в терминале)."
                                        .into(),
                                });
                            }
                            return Err(LlmError::Exec {
                                provider: "agy".into(),
                                message: msg.to_string(),
                            });
                        }
                        return Ok(val);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let stderr = stderr_handle
                        .take()
                        .and_then(|h| h.join().ok())
                        .unwrap_or_default();
                    return Err(LlmError::Exec {
                        provider: "agy".into(),
                        message: if stderr.is_empty() {
                            "Процесс agy acp завершился раньше ответа".into()
                        } else {
                            stderr
                        },
                    });
                }
            }
        }
    };

    send_acp_rpc(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": 1, "clientCapabilities": {} }
        }),
    )?;
    wait_id(1)?;

    send_acp_rpc(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/new",
            "params": { "cwd": clean_dir_str, "mcpServers": [] }
        }),
    )?;
    let new_resp = wait_id(2)?;
    drop(stdin);
    drop(child);

    let avail_count = new_resp
        .pointer("/result/models/availableModels")
        .and_then(|v| v.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    if avail_count == 0 {
        return Err(LlmError::Exec {
            provider: "agy".into(),
            message: "Сессия открылась, но каталог моделей пуст. Проверьте доступ к сети или настройки прокси.".into(),
        });
    }
    let requested = cfg.model.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let (picked, fallback) = resolve_agy_acp_model(&new_resp, requested);
    let current = new_resp
        .pointer("/result/models/currentModelId")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(String::from);
    Ok((picked.or(current).or(fallback), avail_count))
}

/// Событие интерактивного стриминга ассистента (текст, вызов инструмента, результат).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AssistantStreamEvent {
    TextDelta { delta: String },
    ToolUse { id: String, name: String, summary: String },
    ToolResult { id: String, ok: bool, preview: String },
}

/// Запрос подтверждения потенциально изменяющего действия у пользователя (`ConsentGate`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsentPrompt {
    pub id: String,
    pub tool: String,
    pub target: String,
    pub detail: String,
}

/// Выполнить текстовый запрос через выбранный или автоматически подобранный провайдер.
pub fn complete(cfg: &LlmConfig, req: &LlmRequest) -> Result<LlmResponse, LlmError> {
    complete_streaming(cfg, req, |_| {})
}

/// Выполнить текстовый запрос с потоковой передачей фрагментов ответа (где провайдер поддерживает стриминг).
pub fn complete_streaming<F>(
    cfg: &LlmConfig,
    req: &LlmRequest,
    mut on_chunk: F,
) -> Result<LlmResponse, LlmError>
where
    F: FnMut(&str),
{
    complete_interactive(
        cfg,
        req,
        |ev| {
            if let AssistantStreamEvent::TextDelta { delta } = ev {
                on_chunk(&delta);
            }
        },
        |_| false,
    )
}

/// Интерактивный запрос к провайдеру со стримингом текста, событий `tool_use` / `tool_result`
/// и колбэком подтверждения потенциально изменяющих действий (`on_consent`).
pub fn complete_interactive<FE, FC>(
    cfg: &LlmConfig,
    req: &LlmRequest,
    mut on_event: FE,
    mut on_consent: FC,
) -> Result<LlmResponse, LlmError>
where
    FE: FnMut(AssistantStreamEvent),
    FC: FnMut(ConsentPrompt) -> bool,
{
    let chosen = resolve_provider(cfg)?;
    let t0 = Instant::now();
    info!(provider = %chosen, model = ?cfg.model, "Запрос к ИИ-провайдеру");

    let text = match chosen.as_str() {
        "agy" => run_agy(cfg, req, &mut on_event, &mut on_consent)?,
        "claude" => run_claude(cfg, req, &mut on_event, &mut on_consent)?,
        "codex" => run_codex(cfg, req, &mut on_event, &mut on_consent)?,
        "openai" => {
            let mut chunk_cb = |d: &str| {
                on_event(AssistantStreamEvent::TextDelta {
                    delta: d.to_string(),
                });
            };
            run_openai(cfg, req, &mut chunk_cb)?
        }
        _ => return Err(LlmError::NoProviderAvailable),
    };

    Ok(LlmResponse {
        text: text.trim().to_string(),
        provider: chosen,
        model: cfg.model.clone(),
        elapsed_ms: t0.elapsed().as_millis() as u64,
    })
}

pub(crate) fn normalize_provider_alias(raw: &str) -> String {
    match raw.trim().to_lowercase().as_str() {
        "claude-code" => "claude".to_string(),
        "openai-compatible" => "openai".to_string(),
        other => other.to_string(),
    }
}

fn resolve_provider(cfg: &LlmConfig) -> Result<String, LlmError> {
    let pref = normalize_provider_alias(&cfg.provider);
    if pref != "auto" && !pref.is_empty() {
        return Ok(pref);
    }
    for p in detect_providers(cfg) {
        if p.available {
            return Ok(p.id);
        }
    }
    Err(LlmError::NoProviderAvailable)
}

fn build_http_agent(timeout_secs: u64, proxy: Option<&str>) -> ureq::Agent {
    let mut builder = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout_secs)));
    match proxy.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => {
            if let Ok(parsed) = ureq::Proxy::new(p) {
                builder = builder.proxy(Some(parsed));
            } else {
                warn!(proxy = %p, "Некорректный URL прокси для HTTP-клиента — работаю напрямую");
                builder = builder.proxy(None);
            }
        }
        // Явно отключаем авто-подхват env-прокси в ureq 3, чтобы `llm.proxy = "none"`
        // гарантированно ходил напрямую (например, к локальной Ollama).
        None => {
            builder = builder.proxy(None);
        }
    }
    ureq::Agent::new_with_config(builder.build())
}

fn combine_prompt(req: &LlmRequest) -> String {
    if req.system.trim().is_empty() {
        req.prompt.clone()
    } else {
        format!(
            "ИНСТРУКЦИЯ:\n{}\n\nЗАДАЧА:\n{}",
            req.system.trim(),
            req.prompt.trim()
        )
    }
}

fn model_has_effort_suffix(model: Option<&str>) -> bool {
    let Some(m) = model.map(|s| s.trim().to_lowercase()) else {
        return false;
    };
    ["-none", "-minimal", "-low", "-medium", "-high", "-xhigh", "-max"]
        .iter()
        .any(|suf| m.ends_with(suf))
}

/// Вычитывает поток до EOF, сохраняя в памяти не более `max_bytes` байт.
/// Остаток читает и отбрасывает, чтобы дочерний процесс не блокировался на записи в пайп
/// и не раздувал память при шумном выводе.
fn drain_stream_capped<R: Read>(mut reader: R, max_bytes: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(max_bytes.min(8192));
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if out.len() < max_bytes {
                    let take = (max_bytes - out.len()).min(n);
                    out.extend_from_slice(&chunk[..take]);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    out
}

fn spawn_capped_stderr(
    stderr: Option<std::process::ChildStderr>,
) -> Option<std::thread::JoinHandle<String>> {
    stderr.map(|err| {
        std::thread::spawn(move || {
            let buf = drain_stream_capped(err, MAX_CLI_STDERR_BYTES);
            String::from_utf8_lossy(&buf).trim().to_string()
        })
    })
}

/// На Unix помещает CLI-процесс в собственную группу процессов, чтобы `ChildGuard` мог
/// завершить всё дерево дочерних процессов (включая MCP-серверы) разом через `kill(-pgid, SIGKILL)`.
#[allow(unused_variables)]
fn configure_isolated_process_group(cmd: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            extern "C" {
                fn kill(pid: i32, sig: i32) -> i32;
            }
            let pid = self.0.id();
            if pid > 0 && pid <= i32::MAX as u32 {
                // SAFETY: `kill(-pgid, SIGKILL)` завершает изолированную группу процессов,
                // созданную через `configure_isolated_process_group` (`process_group(0)`).
                unsafe {
                    kill(-(pid as i32), 9);
                }
            }
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Подготовить чистую изолированную папку для `agy acp` с отдельным профилем настроек:
/// `meet-chat` (MCP разрешены) или `meet-tasks` (все инструменты и MCP отключены).
fn ensure_clean_agy_dir(allow_mcp: bool) -> Result<(PathBuf, &'static str), LlmError> {
    let base = meet_core::AppPaths::discover().data_dir.join("agy-clean");
    let cli_name = if allow_mcp { "meet-chat" } else { "meet-tasks" };
    let config_dir = base.join("config");
    let cli_dir = base.join("antigravity-cli").join(cli_name);
    std::fs::create_dir_all(&config_dir)?;
    std::fs::create_dir_all(&cli_dir)?;

    let mcp_path = config_dir.join("mcp_config.json");
    if !mcp_path.is_file() {
        let _ = std::fs::write(&mcp_path, "{\"mcpServers\":{}}\n");
    }
    let settings_json = if allow_mcp {
        "{\"toolPermission\":\"strict\",\"permissions\":{\"deny\":[\"command(*)\",\"write_file(*)\"]}}\n"
    } else {
        "{\"toolPermission\":\"strict\",\"permissions\":{\"deny\":[\"command(*)\",\"write_file(*)\",\"mcp(*)\"]}}\n"
    };
    let _ = std::fs::write(cli_dir.join("settings.json"), settings_json);
    Ok((base, cli_name))
}

fn parse_url_host_port(url: &str) -> Option<(String, u16)> {
    let (scheme, rest) = if let Some(r) = url.strip_prefix("https://") {
        ("https", r)
    } else {
        let r = url.strip_prefix("http://")?;
        ("http", r)
    };
    let authority = rest.split(['/', '?', '#']).next()?.trim();
    if authority.is_empty() {
        return None;
    }
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let default_port = if scheme == "https" { 443 } else { 80 };
    if let Some((h, p)) = host_port.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            return Some((h.trim_matches(['[', ']']).to_string(), port));
        }
    }
    Some((host_port.trim_matches(['[', ']']).to_string(), default_port))
}

fn extract_mcp_endpoints(spec: &serde_json::Map<String, serde_json::Value>) -> Vec<(String, u16)> {
    let mut urls: Vec<String> = Vec::new();
    for key in ["url", "serverUrl", "httpUrl"] {
        if let Some(s) = spec.get(key).and_then(|v| v.as_str()) {
            urls.push(s.to_string());
        }
    }
    let collect_from_str = |s: &str, out: &mut Vec<String>| {
        for token in s.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';')) {
            if token.starts_with("http://") || token.starts_with("https://") {
                out.push(token.to_string());
            }
        }
    };
    if let Some(args) = spec.get("args").and_then(|v| v.as_array()) {
        for a in args {
            if let Some(s) = a.as_str() {
                collect_from_str(s, &mut urls);
            }
        }
    }
    if let Some(env) = spec.get("env").and_then(|v| v.as_object()) {
        for v in env.values() {
            if let Some(s) = v.as_str() {
                collect_from_str(s, &mut urls);
            }
        }
    }
    let mut endpoints = Vec::new();
    for u in urls {
        if let Some(ep) = parse_url_host_port(&u) {
            if !endpoints.contains(&ep) {
                endpoints.push(ep);
            }
        }
    }
    endpoints
}

fn json_env_pairs(val: Option<&serde_json::Value>) -> Vec<serde_json::Value> {
    let Some(map) = val.and_then(|v| v.as_object()) else {
        return Vec::new();
    };
    map.iter()
        .filter_map(|(k, v)| {
            let s = match v {
                serde_json::Value::String(st) => st.clone(),
                serde_json::Value::Number(n) => n.to_string(),
                serde_json::Value::Bool(b) => b.to_string(),
                _ => return None,
            };
            Some(serde_json::json!({ "name": k, "value": s }))
        })
        .collect()
}

type McpProbeCacheEntry = (Instant, bool, Vec<serde_json::Value>);

/// Загрузить пользовательские MCP-серверы из `~/.gemini/config/mcp_config.json`,
/// параллельно отсекая недоступные по сети хосты за ≤650 мс (чтобы без VPN чат не вис на 30–60 с).
fn load_reachable_user_mcp_servers(allow_http: bool) -> Vec<serde_json::Value> {
    static CACHE: OnceLock<Mutex<Option<McpProbeCacheEntry>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock() {
        if let Some((ts, cached_http, ref list)) = *guard {
            if cached_http == allow_http && ts.elapsed() < Duration::from_secs(30) {
                return list.clone();
            }
        }
    }

    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let path = home.join(".gemini").join("config").join("mcp_config.json");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(raw.trim_start_matches('\u{feff}')) else {
        return Vec::new();
    };
    let Some(servers_obj) = parsed
        .get("mcpServers")
        .and_then(|v| v.as_object())
        .or_else(|| parsed.as_object())
    else {
        return Vec::new();
    };

    struct Candidate {
        name: String,
        acp_spec: serde_json::Value,
        endpoints: Vec<(String, u16)>,
    }

    let mut candidates = Vec::new();
    for (name, spec_val) in servers_obj {
        let Some(spec) = spec_val.as_object() else {
            continue;
        };
        if spec.get("disabled").and_then(|v| v.as_bool()) == Some(true)
            || spec.get("enabled").and_then(|v| v.as_bool()) == Some(false)
        {
            continue;
        }
        let acp_spec = if let Some(cmd) = spec
            .get("command")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let args: Vec<String> = spec
                .get("args")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            serde_json::json!({
                "name": name,
                "command": cmd,
                "args": args,
                "env": json_env_pairs(spec.get("env")),
            })
        } else if allow_http {
            let Some(url) = spec
                .get("url")
                .or_else(|| spec.get("serverUrl"))
                .or_else(|| spec.get("httpUrl"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            serde_json::json!({
                "type": "http",
                "name": name,
                "url": url,
                "headers": json_env_pairs(spec.get("headers")),
            })
        } else {
            continue;
        };

        let endpoints = extract_mcp_endpoints(spec);
        candidates.push(Candidate {
            name: name.clone(),
            acp_spec,
            endpoints,
        });
    }

    if candidates.is_empty() {
        return Vec::new();
    }

    // Проверяем сетевую доступность хостов параллельно с жёстким общим окном 650 мс
    let (tx, rx) = mpsc::channel::<(usize, bool)>();
    let mut pending = 0usize;
    let mut ready_flags = vec![false; candidates.len()];

    for (idx, cand) in candidates.iter().enumerate() {
        if cand.endpoints.is_empty() {
            ready_flags[idx] = true;
            continue;
        }
        pending += 1;
        let eps = cand.endpoints.clone();
        let tx_clone = tx.clone();
        std::thread::spawn(move || {
            let mut ok = false;
            for (host, port) in eps {
                if let Ok(addrs) = (host.as_str(), port).to_socket_addrs() {
                    for addr in addrs.take(2) {
                        if TcpStream::connect_timeout(&addr, Duration::from_millis(450)).is_ok() {
                            ok = true;
                            break;
                        }
                    }
                }
                if ok {
                    break;
                }
            }
            let _ = tx_clone.send((idx, ok));
        });
    }
    drop(tx);

    let deadline = Instant::now() + Duration::from_millis(650);
    while pending > 0 {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        match rx.recv_timeout(deadline - now) {
            Ok((idx, ok)) => {
                ready_flags[idx] = ok;
                pending -= 1;
            }
            Err(_) => break,
        }
    }

    let mut active = Vec::new();
    let mut skipped = Vec::new();
    for (idx, cand) in candidates.into_iter().enumerate() {
        if ready_flags[idx] {
            active.push(cand.acp_spec);
        } else {
            skipped.push(cand.name);
        }
    }
    if !skipped.is_empty() {
        info!(
            active = active.len(),
            skipped = ?skipped,
            "Отсечены недоступные MCP-серверы для быстрого старта чата"
        );
    }

    if let Ok(mut guard) = cache.lock() {
        *guard = Some((Instant::now(), allow_http, active.clone()));
    }
    active
}

fn run_agy<FE, FC>(
    cfg: &LlmConfig,
    req: &LlmRequest,
    on_event: &mut FE,
    on_consent: &mut FC,
) -> Result<String, LlmError>
where
    FE: FnMut(AssistantStreamEvent),
    FC: FnMut(ConsentPrompt) -> bool,
{
    let bin = find_binary("agy").ok_or_else(|| LlmError::Exec {
        provider: "agy".into(),
        message: "Бинарник agy не найден в PATH".into(),
    })?;

    match run_agy_acp(&bin, cfg, req, on_event, on_consent) {
        Ok(text) => Ok(text),
        Err(acp_err) => {
            let msg = acp_err.to_string();
            // НИКОГДА не откатываемся на интерактивный `stream-json` при ошибке авторизации или
            // рабочей ошибке ACP: `agy --input-format stream-json` сам запускает системный браузер
            // с окном Google OAuth, вызывая спам логина во время встречи.
            if !should_fallback_agy_acp_to_stream_json(&msg) {
                return Err(acp_err);
            }
            warn!(error = %msg, "agy не поддерживает subcommand acp, переключаюсь на stream-json");
            run_agy_stream_json(&bin, cfg, req)
        }
    }
}

fn send_acp_rpc(stdin: &mut std::process::ChildStdin, payload: &serde_json::Value) -> Result<(), LlmError> {
    let line = serde_json::to_string(payload).map_err(|e| LlmError::InvalidJson(e.to_string()))?;
    stdin
        .write_all(line.as_bytes())
        .and_then(|_| stdin.write_all(b"\n"))
        .and_then(|_| stdin.flush())
        .map_err(|e| LlmError::Exec {
            provider: "agy".into(),
            message: format!("Не удалось отправить запрос в agy acp: {e}"),
        })
}

/// Быстрый запуск `agy acp`:
/// - для фоновых задач (`allow_mcp == false`) — изолированный `agy-clean` без скиллов и MCP;
/// - для интерактивного чата (`allow_mcp == true`) — пользовательское окружение `~/.gemini`
///   со всеми скиллами, плагинами, `AGENTS.md`, `--add-dir` и отфильтрованными живыми MCP
///   (недоступные хосты отсекаются за ≤650 мс) + стриминг чанков через `agent_message_chunk`.
fn truncate_tool_preview(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(max_chars).collect();
        s.push('…');
        s
    }
}

fn summarize_json_input(val: &serde_json::Value) -> String {
    if let Some(s) = val.as_str() {
        return truncate_tool_preview(s, 140);
    }
    if let Some(obj) = val.as_object() {
        for key in ["command", "cmd", "path", "file_path", "query", "url", "pattern", "title"] {
            if let Some(v) = obj.get(key).and_then(|v| v.as_str()) {
                return truncate_tool_preview(v, 140);
            }
        }
        return truncate_tool_preview(&val.to_string(), 140);
    }
    String::new()
}

fn run_agy_acp<FE, FC>(
    bin: &std::path::Path,
    cfg: &LlmConfig,
    req: &LlmRequest,
    on_event: &mut FE,
    on_consent: &mut FC,
) -> Result<String, LlmError>
where
    FE: FnMut(AssistantStreamEvent),
    FC: FnMut(ConsentPrompt) -> bool,
{
    let mut cmd = command_for_cli_binary(bin);
    let autonomy_mode = crate::consent::AutonomyMode::parse(&req.autonomy);
    let session_cwd: PathBuf = if req.allow_mcp {
        // не передаём `--include-default-customizations=false`!
        cmd.args(["acp", "--disable-telemetry"]);
        if autonomy_mode == crate::consent::AutonomyMode::Yolo {
            cmd.arg("--dangerously-skip-permissions");
        }
        for dir in &req.add_dirs {
            if dir.is_dir() {
                cmd.args(["--add-dir", &dir.to_string_lossy()]);
            }
        }
        req.cwd
            .as_ref()
            .filter(|d| d.is_dir())
            .cloned()
            .or_else(|| req.add_dirs.iter().find(|d| d.is_dir()).cloned())
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("."))
    } else {
        let (clean_dir, cli_name) = ensure_clean_agy_dir(false)?;
        let clean_dir_str = clean_dir.to_string_lossy().into_owned();
        cmd.args([
            "acp",
            "--gemini-dir",
            &clean_dir_str,
            "--cli_dir_name",
            cli_name,
            "--disable-telemetry",
            "--include-default-customizations=false",
        ]);
        clean_dir
    };
    let session_cwd_str = session_cwd.to_string_lossy().into_owned();
    apply_proxy_env(&mut cmd, cfg);
    suppress_cli_browser(&mut cmd);
    configure_isolated_process_group(&mut cmd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }

    let mut child = ChildGuard(
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| LlmError::Exec {
                provider: "agy".into(),
                message: e.to_string(),
            })?,
    );

    let mut stdin = child.0.stdin.take().ok_or_else(|| LlmError::Exec {
        provider: "agy".into(),
        message: "Не удалось открыть stdin agy acp".into(),
    })?;
    let stdout = child.0.stdout.take().ok_or_else(|| LlmError::Exec {
        provider: "agy".into(),
        message: "Не удалось открыть stdout agy acp".into(),
    })?;

    // Дренируем stderr с лимитом памяти, чтобы процесс не заблокировался при большом логе
    let mut stderr_handle = spawn_capped_stderr(child.0.stderr.take());

    let (tx, rx) = mpsc::sync_channel::<String>(CLI_STDOUT_CHANNEL_CAP);
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + CLI_TIMEOUT;

    let mut recv_until_id = |target_id: u64,
                             stdin_ref: &mut std::process::ChildStdin,
                             full_text: &mut String,
                             event_cb: &mut FE,
                             consent_cb: &mut FC|
     -> Result<serde_json::Value, LlmError> {
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(LlmError::Exec {
                    provider: "agy".into(),
                    message: format!("Превышен таймаут ожидания ответа ({} с)", CLI_TIMEOUT.as_secs()),
                });
            }
            let wait = (deadline - now).min(Duration::from_secs(5));
            match rx.recv_timeout(wait) {
                Ok(line) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
                        continue;
                    };

                    // Обрабатываем запросы разрешений:
                    // - чтение/MCP разрешаем сразу (кроме путей из kb_exclude);
                    // - запись/команды в режиме Confirm (и удаление в Auto) спрашиваем у пользователя через карточку ConsentGate!
                    if val.get("method").and_then(|m| m.as_str()) == Some("session/request_permission")
                    {
                        if let Some(req_id) = val.get("id") {
                            let allow_option = if req.allow_mcp {
                                let params = val.get("params");
                                let raw_params_str = params
                                    .map(|p| p.to_string().to_lowercase())
                                    .unwrap_or_default();
                                let tc = params.and_then(|p| p.get("toolCall"));
                                let kind = tc
                                    .and_then(|t| t.get("kind"))
                                    .and_then(|k| k.as_str())
                                    .unwrap_or("")
                                    .to_lowercase();
                                let title = tc
                                    .and_then(|t| t.get("title"))
                                    .and_then(|s| s.as_str())
                                    .unwrap_or("Действие инструмента")
                                    .to_string();
                                let detail = tc
                                    .and_then(|t| t.get("rawInput"))
                                    .map(summarize_json_input)
                                    .unwrap_or_default();
                                let tool_label = if kind.is_empty() || kind == "other" {
                                    title.clone()
                                } else {
                                    format!("{kind} {title}")
                                };
                                let permitted = decide_tool_consent(
                                    autonomy_mode,
                                    &req.kb_exclude,
                                    &tool_label,
                                    &title,
                                    &detail,
                                    &raw_params_str,
                                    consent_cb,
                                );
                                if permitted {
                                    params
                                        .and_then(|p| p.get("options"))
                                        .and_then(|o| o.as_array())
                                        .and_then(|arr| {
                                            arr.iter()
                                                .find_map(|opt| {
                                                    let okind = opt
                                                        .get("kind")
                                                        .and_then(|v| v.as_str())
                                                        .unwrap_or("");
                                                    if okind == "allow_once"
                                                        || okind == "allow_always"
                                                    {
                                                        opt.get("optionId")
                                                            .and_then(|v| v.as_str())
                                                            .map(String::from)
                                                    } else {
                                                        None
                                                    }
                                                })
                                                .or_else(|| {
                                                    arr.iter().find_map(|opt| {
                                                        let okind = opt
                                                            .get("kind")
                                                            .and_then(|v| v.as_str())
                                                            .unwrap_or("")
                                                            .to_ascii_lowercase();
                                                        let opt_id = opt
                                                            .get("optionId")
                                                            .and_then(|v| v.as_str())
                                                            .unwrap_or("");
                                                        let opt_low = opt_id.to_ascii_lowercase();
                                                        let is_reject = okind.contains("reject")
                                                            || okind.contains("deny")
                                                            || okind.contains("cancel")
                                                            || opt_low.contains("reject")
                                                            || opt_low.contains("deny")
                                                            || opt_low.contains("cancel");
                                                        if !is_reject
                                                            && (okind.starts_with("allow")
                                                                || opt_low.contains("allow"))
                                                            && !opt_id.is_empty()
                                                        {
                                                            Some(opt_id.to_string())
                                                        } else {
                                                            None
                                                        }
                                                    })
                                                })
                                        })
                                } else {
                                    None
                                }
                            } else {
                                None
                            };

                            let outcome = match allow_option {
                                Some(opt_id) => serde_json::json!({
                                    "outcome": "selected",
                                    "optionId": opt_id,
                                }),
                                None => serde_json::json!({ "outcome": "cancelled" }),
                            };
                            let _ = send_acp_rpc(
                                stdin_ref,
                                &serde_json::json!({
                                    "jsonrpc": "2.0",
                                    "id": req_id,
                                    "result": { "outcome": outcome }
                                }),
                            );
                        }
                        continue;
                    }

                    // Стриминг фрагментов ответа и событий инструментов (tool_call / tool_call_update)
                    if let Some(update) = val.get("params").and_then(|p| p.get("update")) {
                        match update.get("sessionUpdate").and_then(|s| s.as_str()) {
                            Some("agent_message_chunk") => {
                                if let Some(delta) = update
                                    .get("content")
                                    .and_then(|c| c.get("text"))
                                    .and_then(|t| t.as_str())
                                {
                                    if !delta.is_empty() {
                                        full_text.push_str(delta);
                                        event_cb(AssistantStreamEvent::TextDelta {
                                            delta: delta.to_string(),
                                        });
                                    }
                                }
                            }
                            Some("tool_call") => {
                                let id = update
                                    .get("toolCallId")
                                    .and_then(|v| v.as_str())
                                    .map(String::from)
                                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                                let name = update
                                    .get("title")
                                    .or_else(|| update.get("kind"))
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("Инструмент")
                                    .to_string();
                                let summary = update
                                    .get("rawInput")
                                    .map(summarize_json_input)
                                    .unwrap_or_default();
                                event_cb(AssistantStreamEvent::ToolUse { id, name, summary });
                            }
                            Some("tool_call_update") => {
                                let status = update
                                    .get("status")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                if status == "completed" || status == "failed" {
                                    let id = update
                                        .get("toolCallId")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_string();
                                    let preview = update
                                        .get("rawOutput")
                                        .map(summarize_json_input)
                                        .or_else(|| {
                                            update
                                                .get("content")
                                                .and_then(|c| c.as_array())
                                                .and_then(|a| a.first())
                                                .and_then(|item| item.pointer("/content/text"))
                                                .and_then(|t| t.as_str())
                                                .map(|s| truncate_tool_preview(s, 180))
                                        })
                                        .unwrap_or_default();
                                    if !id.is_empty() {
                                        event_cb(AssistantStreamEvent::ToolResult {
                                            id,
                                            ok: status == "completed",
                                            preview,
                                        });
                                    }
                                }
                            }
                            _ => {}
                        }
                    }

                    if val.get("id").and_then(|v| v.as_u64()) == Some(target_id) {
                        if let Some(err) = val.get("error") {
                            let code = err.get("code").and_then(|c| c.as_i64()).unwrap_or(0);
                            let msg = err
                                .get("message")
                                .and_then(|m| m.as_str())
                                .unwrap_or("Ошибка протокола agy acp");
                            if code == -32000 && msg.contains("Authentication") {
                                mark_agy_auth_failed();
                                return Err(LlmError::Exec {
                                    provider: "agy".into(),
                                    message: "Требуется авторизация в Antigravity CLI (выполните `agy acp --login` в терминале или выберите другой ИИ-провайдер в настройках)."
                                        .into(),
                                });
                            }
                            return Err(LlmError::Exec {
                                provider: "agy".into(),
                                message: msg.to_string(),
                            });
                        }
                        return Ok(val);
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let stderr = stderr_handle
                        .take()
                        .and_then(|h| h.join().ok())
                        .unwrap_or_default();
                    return Err(LlmError::Exec {
                        provider: "agy".into(),
                        message: if stderr.is_empty() {
                            "Процесс agy acp завершился раньше ответа".into()
                        } else {
                            stderr
                        },
                    });
                }
            }
        }
    };

    let mut dummy = String::new();

    // 1. initialize
    send_acp_rpc(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": 1, "clientCapabilities": {} }
        }),
    )?;
    let init_resp = recv_until_id(1, &mut stdin, &mut dummy, on_event, on_consent)?;
    let supports_http_mcp = init_resp
        .get("result")
        .and_then(|r| r.get("agentCapabilities"))
        .and_then(|c| c.get("mcpCapabilities"))
        .and_then(|m| m.get("http"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    // 2. session/new: для чата — с доступными MCP пользователя, для фоновых задач — без MCP
    let mcp_servers = if req.allow_mcp {
        load_reachable_user_mcp_servers(supports_http_mcp)
    } else {
        Vec::new()
    };
    send_acp_rpc(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/new",
            "params": { "cwd": session_cwd_str, "mcpServers": mcp_servers }
        }),
    )?;
    let new_resp = recv_until_id(2, &mut stdin, &mut dummy, on_event, on_consent)?;
    let session_id = new_resp
        .get("result")
        .and_then(|r| r.get("sessionId"))
        .and_then(|s| s.as_str())
        .ok_or_else(|| LlmError::Exec {
            provider: "agy".into(),
            message: "agy acp не вернул sessionId".into(),
        })?
        .to_string();

    // 3. Выбор модели: проверяем, что запрошенная модель есть в списке ACP, и страхуемся от
    // пустого `currentModelId` (иначе agy падает с `failed to construct executor: plan model not specified`).
    let requested_model = cfg.model.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let (target_model, fallback_model) = resolve_agy_acp_model(&new_resp, requested_model);
    let mut active_model = requested_model.map(String::from);
    if let Some(ref m) = target_model {
        send_acp_rpc(
            &mut stdin,
            &serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "session/set_model",
                "params": { "sessionId": session_id, "modelId": m }
            }),
        )?;
        match recv_until_id(3, &mut stdin, &mut dummy, on_event, on_consent) {
            Ok(_) => {
                active_model = Some(m.clone());
            }
            Err(err) => {
                warn!(model = %m, error = %err, "agy acp отклонил модель, пробую запасную");
                if let Some(ref fb) = fallback_model {
                    if fb != m {
                        send_acp_rpc(
                            &mut stdin,
                            &serde_json::json!({
                                "jsonrpc": "2.0",
                                "id": 31,
                                "method": "session/set_model",
                                "params": { "sessionId": session_id, "modelId": fb }
                            }),
                        )?;
                        if recv_until_id(31, &mut stdin, &mut dummy, on_event, on_consent).is_ok() {
                            active_model = Some(fb.clone());
                        }
                    }
                }
            }
        }
    }

    // 4. Уровень рассуждений (только если модель сама не фиксирует уровень)
    if let Some(effort) = cfg.effort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if !model_has_effort_suffix(active_model.as_deref()) {
            let thought_id = new_resp
                .get("result")
                .and_then(|r| r.get("configOptions"))
                .and_then(|a| a.as_array())
                .and_then(|opts| {
                    opts.iter().find_map(|opt| {
                        if opt.get("category").and_then(|c| c.as_str()) == Some("thought_level") {
                            opt.get("id").and_then(|id| id.as_str()).map(String::from)
                        } else {
                            None
                        }
                    })
                });
            if let Some(cfg_id) = thought_id {
                send_acp_rpc(
                    &mut stdin,
                    &serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": 4,
                        "method": "session/set_config_option",
                        "params": {
                            "sessionId": session_id,
                            "configId": cfg_id,
                            "value": effort
                        }
                    }),
                )?;
                let _ = recv_until_id(4, &mut stdin, &mut dummy, on_event, on_consent);
            }
        }
    }

    // 4.5. Синхронизация режима исполнения агента (`plan` / `default` / `auto`) с правами Meet
    if req.allow_mcp {
        if let Some((mode_cfg_id, target_mode)) = resolve_agy_acp_mode(&new_resp, autonomy_mode) {
            send_acp_rpc(
                &mut stdin,
                &serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": 41,
                    "method": "session/set_config_option",
                    "params": {
                        "sessionId": session_id,
                        "configId": mode_cfg_id,
                        "value": target_mode
                    }
                }),
            )?;
            if let Err(err) = recv_until_id(41, &mut stdin, &mut dummy, on_event, on_consent) {
                warn!(mode = %target_mode, error = %err, "agy acp отклонил переключение режима");
            }
        }
    }

    // 5. Основной промпт со стримингом чанков
    let mut full_text = String::new();
    send_acp_rpc(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "session/prompt",
            "params": {
                "sessionId": session_id,
                "prompt": [{ "type": "text", "text": combine_prompt(req) }]
            }
        }),
    )?;
    recv_until_id(5, &mut stdin, &mut full_text, on_event, on_consent)?;

    drop(stdin);
    drop(child);
    if let Some(h) = stderr_handle {
        let _ = h.join();
    }

    if full_text.trim().is_empty() {
        return Err(LlmError::Exec {
            provider: "agy".into(),
            message: "Пустой ответ от agy acp".into(),
        });
    }
    if let Some(err_msg) = extract_agy_inline_error(&full_text) {
        return Err(LlmError::Exec {
            provider: "agy".into(),
            message: format!("Antigravity CLI вернул ошибку: {err_msg}"),
        });
    }
    clear_agy_auth_failed();
    Ok(full_text)
}

/// Выбрать модель для `agy acp` по ответу `session/new`.
/// Возвращает `(модель_для_set_model, запасная_модель)`.
/// Если текущая модель в сессии уже валидна и пользователь не задал другую — первый элемент `None`.
fn resolve_agy_acp_model(
    new_resp: &serde_json::Value,
    requested: Option<&str>,
) -> (Option<String>, Option<String>) {
    let models_obj = new_resp.get("result").and_then(|r| r.get("models"));
    let current = models_obj
        .and_then(|m| m.get("currentModelId"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let available: Vec<String> = models_obj
        .and_then(|m| m.get("availableModels"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.get("modelId").and_then(|s| s.as_str()))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();

    let preferred_fallback = available
        .iter()
        .find(|id| id.eq_ignore_ascii_case("gemini-4-neon-medium"))
        .or_else(|| {
            available
                .iter()
                .find(|id| id.to_ascii_lowercase().starts_with("gemini-4-neon-"))
        })
        .or_else(|| available.first())
        .cloned();

    let current_is_valid = current.is_some_and(|c| {
        available.is_empty() || available.iter().any(|a| a.eq_ignore_ascii_case(c))
    });

    if let Some(req_id) = requested {
        if available.is_empty() {
            return (Some(req_id.to_string()), preferred_fallback);
        }
        if let Some(exact) = available.iter().find(|a| a.eq_ignore_ascii_case(req_id)) {
            return (Some(exact.clone()), preferred_fallback);
        }
        warn!(
            requested = req_id,
            fallback = ?preferred_fallback,
            "Запрошенная модель отсутствует в agy acp — переключаюсь на доступную"
        );
        if current_is_valid {
            return (None, preferred_fallback);
        }
        return (preferred_fallback.clone(), preferred_fallback);
    }

    if current_is_valid {
        (None, preferred_fallback)
    } else {
        // Если у agy не задана дефолтная модель (например, пустой currentModelId на Windows),
        // выставляем первую валидную модель явно, чтобы не получить `plan model not specified`.
        (preferred_fallback.clone(), preferred_fallback)
    }
}

/// Распознать системную ошибку `agy`, пришедшую обычным текстовым чанком (`⚠ failed to construct executor: ...`),
/// чтобы Meet не сохранял текст ошибки в `summary.md` и базу знаний как готовые итоги.
fn extract_agy_inline_error(text: &str) -> Option<&str> {
    let trimmed = text.trim();
    let rest = trimmed
        .strip_prefix("⚠ ")
        .or_else(|| trimmed.strip_prefix("⚠️ "))?
        .trim();
    if rest.is_empty() || rest.len() > 500 || rest.lines().count() > 3 {
        return None;
    }
    let lower = rest.to_ascii_lowercase();
    const ERROR_MARKERS: &[&str] = &[
        "failed to construct executor",
        "plan model not specified",
        "must specify a valid model",
        "unknown model",
        "invalid model",
        "failed to ",
        "error:",
        "authentication",
        "unauthorized",
        "quota",
        "rate limit",
        "unavailable",
    ];
    if ERROR_MARKERS.iter().any(|m| lower.contains(m)) {
        Some(rest)
    } else {
        None
    }
}

fn run_agy_stream_json(
    bin: &std::path::Path,
    cfg: &LlmConfig,
    req: &LlmRequest,
) -> Result<String, LlmError> {
    let prompt = combine_prompt(req);
    let mut cmd = command_for_cli_binary(bin);
    apply_proxy_env(&mut cmd, cfg);
    // Не даём неинтерактивному дочернему процессу самовольно открывать системный браузер
    suppress_cli_browser(&mut cmd);
    cmd.args([
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--print-timeout",
        "240s",
    ]);
    if req.allow_mcp {
        for dir in &req.add_dirs {
            if dir.is_dir() {
                cmd.args(["--add-dir", &dir.to_string_lossy()]);
            }
        }
        if let Some(cwd) = req.cwd.as_ref().filter(|d| d.is_dir()) {
            cmd.current_dir(cwd);
        }
    } else {
        cmd.args([
            "--disable-slash-commands",
            "--settings",
            r#"{"toolPermission":"strict","permissions":{"deny":["command(*)","write_file(*)","mcp(*)"]}}"#,
        ]);
    }
    if let Some(m) = cfg.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cmd.args(["--model", m]);
    }
    if let Some(e) = cfg.effort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if !model_has_effort_suffix(cfg.model.as_deref()) {
            cmd.args(["--effort", e]);
        }
    }

    let payload = serde_json::json!({
        "event": "user",
        "message": { "content": prompt },
    });
    let stdin_line = format!(
        "{}\n",
        serde_json::to_string(&payload).map_err(|e| LlmError::InvalidJson(e.to_string()))?
    );
    let res = run_cli_with_stdin("agy", cmd, &stdin_line)
        .and_then(|raw_out| parse_agy_stream_json(&raw_out));
    match &res {
        Ok(_) => clear_agy_auth_failed(),
        Err(err) => {
            if is_auth_error(&err.to_string()) {
                mark_agy_auth_failed();
            }
        }
    }
    res
}

fn parse_agy_stream_json(raw: &str) -> Result<String, LlmError> {
    let mut last_response: Option<String> = None;
    let mut last_error: Option<String> = None;
    let mut saw_json_event = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let ev = val
            .get("event")
            .or_else(|| val.get("type"))
            .and_then(|v| v.as_str());
        if ev.is_some() {
            saw_json_event = true;
        }
        match ev {
            Some("result") => {
                let res_obj = val.get("result").unwrap_or(&val);
                let status = res_obj
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let err_msg = res_obj
                    .get("error")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if status.eq_ignore_ascii_case("error") || err_msg.is_some() {
                    last_error = Some(
                        err_msg
                            .unwrap_or("Ошибка выполнения запроса в agy")
                            .to_string(),
                    );
                }
                if let Some(resp) = res_obj.get("response").and_then(|v| v.as_str()) {
                    last_response = Some(resp.to_string());
                }
            }
            Some("error") => {
                let err_msg = val
                    .get("error")
                    .or_else(|| val.get("message"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Неизвестная ошибка потока agy");
                last_error = Some(err_msg.to_string());
            }
            _ => {}
        }
    }

    if let Some(err) = last_error {
        return Err(LlmError::Exec {
            provider: "agy".into(),
            message: err,
        });
    }
    if let Some(resp) = last_response {
        if let Some(err_msg) = extract_agy_inline_error(&resp) {
            return Err(LlmError::Exec {
                provider: "agy".into(),
                message: format!("Antigravity CLI вернул ошибку: {err_msg}"),
            });
        }
        return Ok(resp);
    }
    if !saw_json_event && !raw.trim().is_empty() {
        if let Some(err_msg) = extract_agy_inline_error(raw) {
            return Err(LlmError::Exec {
                provider: "agy".into(),
                message: format!("Antigravity CLI вернул ошибку: {err_msg}"),
            });
        }
        return Ok(raw.to_string());
    }
    Err(LlmError::Exec {
        provider: "agy".into(),
        message: "Пустой ответ от agy (событие result не получено)".into(),
    })
}

/// Определить, является ли вызов инструмента изменяющим (`write`/`exec`) или удаляющим (`delete`).
/// Единая классификация для всех CLI-агентов (Antigravity, Claude Code, Codex).
fn classify_tool_action(tool_name: &str, detail: &str) -> (bool, bool) {
    let tool = tool_name.trim().to_ascii_lowercase();
    let d = detail.trim().to_ascii_lowercase();
    let is_delete = tool.contains("delete")
        || tool.contains("remove")
        || d.contains("rm ")
        || d.starts_with("rm\t")
        || d.contains("rmdir ")
        || d.contains("del ")
        || d.contains("remove-item")
        || d.contains("unlink ");
    let is_write_or_exec = is_delete
        || matches!(
            tool.as_str(),
            "bash"
                | "edit"
                | "write"
                | "notebookedit"
                | "multiedit"
                | "execute"
                | "command_execution"
                | "file_change"
                | "apply_patch"
        )
        || tool.contains("write")
        || tool.contains("edit")
        || tool.contains("exec")
        || tool.contains("shell")
        || tool.contains("bash");
    (is_write_or_exec, is_delete)
}

/// Единое решение `ConsentGate` для любого CLI-агента (`agy`, `claude`, `codex`):
/// - закрытые пути (`kb_exclude`) запрещены всегда;
/// - `Yolo`: всё разрешено (кроме `kb_exclude`);
/// - `Auto`: чтение, запись и команды разрешены; удаление спрашивает карточкой;
/// - `Confirm`: чтение и поиск свободны; запись и команды спрашивают карточкой;
/// - `Readonly`: разрешено только чтение.
#[allow(clippy::too_many_arguments)]
fn decide_tool_consent<FC>(
    autonomy_mode: crate::consent::AutonomyMode,
    kb_exclude: &[String],
    tool_name: &str,
    target: &str,
    detail: &str,
    raw_params_lower: &str,
    on_consent: &mut FC,
) -> bool
where
    FC: FnMut(ConsentPrompt) -> bool,
{
    let touches_excluded = kb_exclude.iter().any(|ex| {
        let norm = ex.trim().to_lowercase();
        !norm.is_empty() && raw_params_lower.contains(&norm)
    });
    if touches_excluded {
        return false;
    }
    let (is_write_or_exec, is_delete) = classify_tool_action(tool_name, detail);
    match autonomy_mode {
        crate::consent::AutonomyMode::Yolo => true,
        crate::consent::AutonomyMode::Auto => {
            if !is_delete {
                true
            } else {
                on_consent(ConsentPrompt {
                    id: uuid::Uuid::new_v4().to_string(),
                    tool: if tool_name.is_empty() {
                        "delete".into()
                    } else {
                        tool_name.to_string()
                    },
                    target: if target.is_empty() {
                        "Удаление".into()
                    } else {
                        target.to_string()
                    },
                    detail: detail.to_string(),
                })
            }
        }
        crate::consent::AutonomyMode::Confirm => {
            if !is_write_or_exec {
                true
            } else {
                on_consent(ConsentPrompt {
                    id: uuid::Uuid::new_v4().to_string(),
                    tool: if tool_name.is_empty() {
                        "action".into()
                    } else {
                        tool_name.to_string()
                    },
                    target: if target.is_empty() {
                        "Действие инструмента".into()
                    } else {
                        target.to_string()
                    },
                    detail: detail.to_string(),
                })
            }
        }
        crate::consent::AutonomyMode::Readonly => !is_write_or_exec,
    }
}

fn run_claude<FE, FC>(
    cfg: &LlmConfig,
    req: &LlmRequest,
    on_event: &mut FE,
    on_consent: &mut FC,
) -> Result<String, LlmError>
where
    FE: FnMut(AssistantStreamEvent),
    FC: FnMut(ConsentPrompt) -> bool,
{
    let bin = find_binary("claude").ok_or_else(|| LlmError::Exec {
        provider: "claude".into(),
        message: "Бинарник claude не найден в PATH".into(),
    })?;
    let use_stream = req.allow_mcp && !req.json_only;
    let autonomy = crate::consent::AutonomyMode::parse(&req.autonomy);
    let wants_interactive_consent = use_stream
        && matches!(
            autonomy,
            crate::consent::AutonomyMode::Confirm | crate::consent::AutonomyMode::Auto
        );

    if wants_interactive_consent {
        let cmd = build_claude_command(&bin, cfg, req, true, true);
        match run_claude_interactive_consent(cmd, req, autonomy, on_event, on_consent) {
            Ok(out) => return Ok(out),
            Err(err) => {
                let lower = err.to_string().to_ascii_lowercase();
                let unsupported_flag = lower.contains("unknown option")
                    || lower.contains("unrecognized option")
                    || lower.contains("permission-prompt-tool");
                if !unsupported_flag {
                    return Err(err);
                }
                warn!(error = %err, "Версия claude не поддерживает --permission-prompt-tool stdio, откатываюсь на stream-json");
            }
        }
    }

    let cmd = build_claude_command(&bin, cfg, req, use_stream, false);
    if use_stream {
        run_claude_stream_json(cmd, req.prompt.trim(), on_event)
    } else {
        run_cli_with_stdin("claude", cmd, req.prompt.trim())
    }
}

fn build_claude_command(
    bin: &std::path::Path,
    cfg: &LlmConfig,
    req: &LlmRequest,
    use_stream: bool,
    interactive_consent: bool,
) -> Command {
    let mut cmd = command_for_cli_binary(bin);
    apply_proxy_env(&mut cmd, cfg);
    if use_stream {
        cmd.args([
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--no-session-persistence",
        ]);
        if interactive_consent {
            cmd.args(["--input-format", "stream-json", "--permission-prompt-tool", "stdio"]);
        }
    } else {
        cmd.args(["-p", "--output-format", "text", "--no-session-persistence"]);
    }
    // Убираем ANTHROPIC_API_KEY, чтобы использовалась OAuth-подписка пользователя (как в 0.6.x),
    // но сохраняем его, если явно задан корпоративный ANTHROPIC_BASE_URL.
    if std::env::var("ANTHROPIC_BASE_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .is_none()
    {
        cmd.env_remove("ANTHROPIC_API_KEY");
    }
    cmd.env_remove("CLAUDECODE");

    if req.allow_mcp {
        // Интерактивный чат: сохраняем все инструменты, скиллы (`Skill`), плагины и MCP из `~/.claude`,
        // дополняем системный промпт вместо перезаписи (`--append-system-prompt`).
        if !req.system.trim().is_empty() {
            cmd.args(["--append-system-prompt", req.system.trim()]);
        }
        for dir in &req.add_dirs {
            if dir.is_dir() {
                cmd.args(["--add-dir", &dir.to_string_lossy()]);
            }
        }
        if let Some(cwd) = req.cwd.as_ref().filter(|d| d.is_dir()) {
            cmd.current_dir(cwd);
        }
        match crate::consent::AutonomyMode::parse(&req.autonomy) {
            crate::consent::AutonomyMode::Yolo => {
                cmd.arg("--dangerously-skip-permissions");
            }
            crate::consent::AutonomyMode::Auto => {
                if interactive_consent {
                    cmd.args(["--permission-mode", "acceptEdits"]);
                } else {
                    // Фолбэк для старого claude без --permission-prompt-tool stdio:
                    // иначе Bash и MCP блокируются в acceptEdits.
                    cmd.arg("--dangerously-skip-permissions");
                }
            }
            crate::consent::AutonomyMode::Readonly => {
                cmd.args([
                    "--permission-mode",
                    "dontAsk",
                    "--disallowedTools",
                    "Bash,Edit,Write,NotebookEdit",
                ]);
            }
            crate::consent::AutonomyMode::Confirm => {
                if interactive_consent {
                    // В двунаправленном режиме `default` шлёт `control_request(can_use_tool)`
                    // в Meet, где пользователю показывается интерактивная карточка `ConsentGate`.
                    cmd.args(["--permission-mode", "default"]);
                } else {
                    cmd.args([
                        "--permission-mode",
                        "dontAsk",
                        "--disallowedTools",
                        "Bash,Edit,Write,NotebookEdit",
                    ]);
                }
            }
        }
    } else {
        // Фоновые текстовые задачи (итоги, анализ, название): без инструментов и скиллов — быстро и чисто
        cmd.args([
            "--tools",
            "",
            "--disable-slash-commands",
            "--setting-sources",
            "",
            "--strict-mcp-config",
        ]);
        if !req.system.trim().is_empty() {
            cmd.args(["--system-prompt", req.system.trim()]);
        }
    }
    if let Some(m) = cfg.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cmd.args(["--model", m]);
    }
    if let Some(e) = cfg.effort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let norm_e = match e.to_ascii_lowercase().as_str() {
            "low" | "medium" | "high" => Some(e.to_ascii_lowercase()),
            "xhigh" | "max" => Some("high".to_string()),
            _ => None,
        };
        if let Some(eff) = norm_e {
            cmd.args(["--effort", &eff]);
        }
    }
    cmd
}

/// Двунаправленный `claude --input-format stream-json --output-format stream-json --permission-prompt-tool stdio`:
/// стримит текст и `tool_use`/`tool_result`, а на каждый `control_request (can_use_tool)`
/// показывает карточку `ConsentGate` и отправляет `control_response` в stdin.
fn run_claude_interactive_consent<FE, FC>(
    mut cmd: Command,
    req: &LlmRequest,
    autonomy: crate::consent::AutonomyMode,
    on_event: &mut FE,
    on_consent: &mut FC,
) -> Result<String, LlmError>
where
    FE: FnMut(AssistantStreamEvent),
    FC: FnMut(ConsentPrompt) -> bool,
{
    configure_isolated_process_group(&mut cmd);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = ChildGuard(
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| LlmError::Exec {
                provider: "claude".into(),
                message: e.to_string(),
            })?,
    );
    let mut stdin = child.0.stdin.take().ok_or_else(|| LlmError::Exec {
        provider: "claude".into(),
        message: "Не удалось открыть stdin claude".into(),
    })?;
    let stdout = child.0.stdout.take().ok_or_else(|| LlmError::Exec {
        provider: "claude".into(),
        message: "Не удалось открыть stdout claude".into(),
    })?;
    let mut stderr_handle = spawn_capped_stderr(child.0.stderr.take());

    // Отправляем пользовательский промпт в формате stream-json и держим stdin открытым для control_response
    let user_msg = serde_json::json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": req.prompt.trim(),
        }
    });
    send_acp_rpc(&mut stdin, &user_msg).map_err(|_| LlmError::Exec {
        provider: "claude".into(),
        message: "Не удалось передать запрос в claude stream-json".into(),
    })?;

    let (tx, rx) = mpsc::sync_channel::<String>(CLI_STDOUT_CHANNEL_CAP);
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + CLI_TIMEOUT;
    let mut streamed = String::new();
    let mut final_result: Option<String> = None;
    let mut error_msg: Option<String> = None;

    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(LlmError::Exec {
                provider: "claude".into(),
                message: format!("Превышен таймаут ожидания ответа CLI ({} с)", CLI_TIMEOUT.as_secs()),
            });
        }
        let wait = (deadline - now).min(Duration::from_secs(2));
        match rx.recv_timeout(wait) {
            Ok(line) => {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(line.trim()) {
                    if val.get("type").and_then(|v| v.as_str()) == Some("control_request") {
                        let req_id = val
                            .get("request_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let sub = val
                            .pointer("/request/subtype")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        if sub == "can_use_tool" && !req_id.is_empty() {
                            let tool_name = val
                                .pointer("/request/tool_name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("Инструмент");
                            let input_val = val
                                .pointer("/request/input")
                                .cloned()
                                .unwrap_or_else(|| serde_json::json!({}));
                            let detail = summarize_json_input(&input_val);
                            let raw_lower = input_val.to_string().to_lowercase();
                            let permitted = decide_tool_consent(
                                autonomy,
                                &req.kb_exclude,
                                tool_name,
                                tool_name,
                                &detail,
                                &raw_lower,
                                on_consent,
                            );
                            let decision = if permitted {
                                serde_json::json!({
                                    "behavior": "allow",
                                    "updatedInput": input_val,
                                })
                            } else {
                                serde_json::json!({
                                    "behavior": "deny",
                                    "message": "Пользователь отклонил действие в Meet.",
                                })
                            };
                            let reply = serde_json::json!({
                                "type": "control_response",
                                "response": {
                                    "subtype": "success",
                                    "request_id": req_id,
                                    "response": decision,
                                }
                            });
                            let _ = send_acp_rpc(&mut stdin, &reply);
                            continue;
                        }
                    }
                }

                let (events, res, err) = parse_claude_stream_events(&line);
                for ev in events {
                    if let AssistantStreamEvent::TextDelta { ref delta } = ev {
                        streamed.push_str(delta);
                    }
                    on_event(ev);
                }
                if let Some(r) = res {
                    final_result = Some(r);
                    break;
                }
                if let Some(e) = err {
                    error_msg = Some(e);
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    drop(stdin);
    let status = child.0.wait().map_err(|e| LlmError::Exec {
        provider: "claude".into(),
        message: e.to_string(),
    })?;
    drop(child);
    let stderr = stderr_handle
        .take()
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if let Some(err) = error_msg {
        return Err(LlmError::Exec {
            provider: "claude".into(),
            message: err,
        });
    }
    if !status.success() && final_result.is_none() && streamed.is_empty() {
        return Err(LlmError::Exec {
            provider: "claude".into(),
            message: if stderr.is_empty() {
                format!("Код выхода {status}")
            } else {
                stderr
            },
        });
    }
    let out = final_result
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(streamed);
    if out.trim().is_empty() {
        return Err(LlmError::Exec {
            provider: "claude".into(),
            message: if stderr.is_empty() {
                "Пустой ответ от claude".into()
            } else {
                stderr
            },
        });
    }
    Ok(out)
}

/// Извлечь события (`TextDelta`, `ToolUse`, `ToolResult`), финальный результат или ошибку
/// из одной строки `claude --output-format stream-json`.
fn parse_claude_stream_events(
    line: &str,
) -> (Vec<AssistantStreamEvent>, Option<String>, Option<String>) {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
        return (Vec::new(), None, None);
    };
    let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match kind {
        "stream_event" => {
            if let Some(delta) = val
                .pointer("/event/delta/text")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
            {
                return (
                    vec![AssistantStreamEvent::TextDelta {
                        delta: delta.to_string(),
                    }],
                    None,
                    None,
                );
            }
            (Vec::new(), None, None)
        }
        "assistant" => {
            let mut events = Vec::new();
            if let Some(arr) = val.pointer("/message/content").and_then(|v| v.as_array()) {
                for item in arr {
                    if item.get("type").and_then(|v| v.as_str()) == Some("tool_use") {
                        let id = item
                            .get("id")
                            .and_then(|v| v.as_str())
                            .map(String::from)
                            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                        let name = item
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("Инструмент")
                            .to_string();
                        let summary = item
                            .get("input")
                            .map(summarize_json_input)
                            .unwrap_or_default();
                        events.push(AssistantStreamEvent::ToolUse { id, name, summary });
                    }
                }
            }
            (events, None, None)
        }
        "user" => {
            let mut events = Vec::new();
            if let Some(arr) = val.pointer("/message/content").and_then(|v| v.as_array()) {
                for item in arr {
                    if item.get("type").and_then(|v| v.as_str()) == Some("tool_result") {
                        let id = item
                            .get("tool_use_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let is_err = item
                            .get("is_error")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        let preview = match item.get("content") {
                            Some(serde_json::Value::String(s)) => truncate_tool_preview(s, 180),
                            Some(serde_json::Value::Array(parts)) => parts
                                .iter()
                                .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                                .collect::<Vec<_>>()
                                .join(" "),
                            _ => String::new(),
                        };
                        if !id.is_empty() {
                            events.push(AssistantStreamEvent::ToolResult {
                                id,
                                ok: !is_err,
                                preview: truncate_tool_preview(&preview, 180),
                            });
                        }
                    }
                }
            }
            (events, None, None)
        }
        "result" => {
            let is_err = val.get("is_error").and_then(|v| v.as_bool()).unwrap_or(false);
            let res = val
                .get("result")
                .and_then(|v| v.as_str())
                .map(String::from);
            if is_err {
                (Vec::new(), None, res.or_else(|| Some("Ошибка выполнения claude".into())))
            } else {
                (Vec::new(), res, None)
            }
        }
        _ => (Vec::new(), None, None),
    }
}

#[cfg(test)]
fn parse_claude_stream_line(line: &str) -> (Option<String>, Option<String>, Option<String>) {
    let (events, res, err) = parse_claude_stream_events(line);
    let delta = events.into_iter().find_map(|e| match e {
        AssistantStreamEvent::TextDelta { delta } => Some(delta),
        _ => None,
    });
    (delta, res, err)
}

fn run_claude_stream_json<FE>(
    mut cmd: Command,
    input: &str,
    on_event: &mut FE,
) -> Result<String, LlmError>
where
    FE: FnMut(AssistantStreamEvent),
{
    configure_isolated_process_group(&mut cmd);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = ChildGuard(
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| LlmError::Exec {
                provider: "claude".into(),
                message: e.to_string(),
            })?,
    );
    if let Some(mut stdin) = child.0.stdin.take() {
        let bytes = input.as_bytes().to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&bytes);
            let _ = stdin.flush();
        });
    }
    let stdout = child.0.stdout.take().ok_or_else(|| LlmError::Exec {
        provider: "claude".into(),
        message: "Не удалось открыть stdout claude".into(),
    })?;
    let mut stderr_handle = spawn_capped_stderr(child.0.stderr.take());

    let (tx, rx) = mpsc::sync_channel::<String>(CLI_STDOUT_CHANNEL_CAP);
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + CLI_TIMEOUT;
    let mut streamed = String::new();
    let mut final_result: Option<String> = None;
    let mut error_msg: Option<String> = None;

    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(LlmError::Exec {
                provider: "claude".into(),
                message: format!("Превышен таймаут ожидания ответа CLI ({} с)", CLI_TIMEOUT.as_secs()),
            });
        }
        let wait = (deadline - now).min(Duration::from_secs(2));
        match rx.recv_timeout(wait) {
            Ok(line) => {
                let (events, res, err) = parse_claude_stream_events(&line);
                for ev in events {
                    if let AssistantStreamEvent::TextDelta { ref delta } = ev {
                        streamed.push_str(delta);
                    }
                    on_event(ev);
                }
                if let Some(r) = res {
                    final_result = Some(r);
                }
                if let Some(e) = err {
                    error_msg = Some(e);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    let status = child.0.wait().map_err(|e| LlmError::Exec {
        provider: "claude".into(),
        message: e.to_string(),
    })?;
    drop(child);
    let stderr = stderr_handle
        .take()
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if let Some(err) = error_msg {
        return Err(LlmError::Exec {
            provider: "claude".into(),
            message: err,
        });
    }
    if !status.success() && final_result.is_none() && streamed.is_empty() {
        return Err(LlmError::Exec {
            provider: "claude".into(),
            message: if stderr.is_empty() {
                format!("Код выхода {status}")
            } else {
                stderr
            },
        });
    }
    let out = final_result
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(streamed);
    if out.trim().is_empty() {
        return Err(LlmError::Exec {
            provider: "claude".into(),
            message: if stderr.is_empty() {
                "Пустой ответ от claude".into()
            } else {
                stderr
            },
        });
    }
    Ok(out)
}

fn run_codex<FE, FC>(
    cfg: &LlmConfig,
    req: &LlmRequest,
    on_event: &mut FE,
    on_consent: &mut FC,
) -> Result<String, LlmError>
where
    FE: FnMut(AssistantStreamEvent),
    FC: FnMut(ConsentPrompt) -> bool,
{
    let bin = find_binary("codex").ok_or_else(|| LlmError::Exec {
        provider: "codex".into(),
        message: "Бинарник codex не найден в PATH".into(),
    })?;
    let autonomy = crate::consent::AutonomyMode::parse(&req.autonomy);
    let wants_interactive_consent = req.allow_mcp
        && !req.json_only
        && matches!(
            autonomy,
            crate::consent::AutonomyMode::Confirm | crate::consent::AutonomyMode::Auto
        );

    if wants_interactive_consent {
        match run_codex_app_server(&bin, cfg, req, autonomy, on_event, on_consent) {
            Ok(out) => return Ok(out),
            Err(err) => {
                let lower = err.to_string().to_ascii_lowercase();
                let unsupported = lower.contains("unknown subcommand")
                    || lower.contains("unrecognized subcommand")
                    || lower.contains("unknown command")
                    || lower.contains("app-server");
                if !unsupported {
                    return Err(err);
                }
                warn!(error = %err, "Версия codex не поддерживает app-server, откатываюсь на codex exec --json");
            }
        }
    }

    let mut cmd = command_for_cli_binary(&bin);
    apply_proxy_env(&mut cmd, cfg);
    cmd.args(["exec", "--skip-git-repo-check", "--json"]);
    if let Some(cwd) = req.cwd.as_ref().filter(|d| d.is_dir()) {
        cmd.args(["-C", &cwd.to_string_lossy()]);
    }
    if req.allow_mcp {
        for dir in &req.add_dirs {
            if dir.is_dir() {
                cmd.args(["--add-dir", &dir.to_string_lossy()]);
            }
        }
        match autonomy {
            crate::consent::AutonomyMode::Yolo => {
                cmd.arg("--dangerously-bypass-approvals-and-sandbox");
            }
            crate::consent::AutonomyMode::Auto => {
                cmd.args(["--sandbox", "workspace-write"]);
            }
            _ => {
                cmd.args(["--sandbox", "read-only"]);
            }
        }
    } else {
        // Фоновые задачи без инструментов и MCP: быстро и без ожидания недоступных корпоративных серверов
        cmd.args(["--sandbox", "read-only", "-c", "mcp_servers={}"]);
    }
    if let Some(m) = cfg.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cmd.args(["--model", m]);
    }
    if let Some(e) = cfg.effort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let norm_e = match e.to_ascii_lowercase().as_str() {
            "low" | "medium" | "high" | "xhigh" => Some(e.to_ascii_lowercase()),
            "max" => Some("xhigh".to_string()),
            _ => None,
        };
        if let Some(eff) = norm_e {
            // Строго валидный TOML: строковое значение в двойных кавычках
            cmd.args(["-c", &format!("model_reasoning_effort=\"{eff}\"")]);
        }
    }
    cmd.arg("-");
    run_codex_stream_json(cmd, &combine_prompt(req), on_event)
}

/// Двунаправленный `codex app-server` (JSON-RPC 2.0 over stdio):
/// стримит текст (`item/agentMessage/delta`), события инструментов и показывает интерактивные
/// карточки подтверждения `ConsentGate` на `item/commandExecution/requestApproval` и
/// `item/fileChange/requestApproval`.
fn run_codex_app_server<FE, FC>(
    bin: &std::path::Path,
    cfg: &LlmConfig,
    req: &LlmRequest,
    autonomy: crate::consent::AutonomyMode,
    on_event: &mut FE,
    on_consent: &mut FC,
) -> Result<String, LlmError>
where
    FE: FnMut(AssistantStreamEvent),
    FC: FnMut(ConsentPrompt) -> bool,
{
    let mut cmd = command_for_cli_binary(bin);
    apply_proxy_env(&mut cmd, cfg);
    cmd.arg("app-server");
    for dir in &req.add_dirs {
        if dir.is_dir() {
            cmd.args(["--add-dir", &dir.to_string_lossy()]);
        }
    }
    if let Some(cwd) = req.cwd.as_ref().filter(|d| d.is_dir()) {
        cmd.current_dir(cwd);
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    run_codex_app_server_cmd(cmd, cfg, req, autonomy, on_event, on_consent)
}

fn run_codex_app_server_cmd<FE, FC>(
    mut cmd: Command,
    cfg: &LlmConfig,
    req: &LlmRequest,
    autonomy: crate::consent::AutonomyMode,
    on_event: &mut FE,
    on_consent: &mut FC,
) -> Result<String, LlmError>
where
    FE: FnMut(AssistantStreamEvent),
    FC: FnMut(ConsentPrompt) -> bool,
{
    configure_isolated_process_group(&mut cmd);
    let mut child = ChildGuard(
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| LlmError::Exec {
                provider: "codex".into(),
                message: e.to_string(),
            })?,
    );
    let mut stdin = child.0.stdin.take().ok_or_else(|| LlmError::Exec {
        provider: "codex".into(),
        message: "Не удалось открыть stdin codex app-server".into(),
    })?;
    let stdout = child.0.stdout.take().ok_or_else(|| LlmError::Exec {
        provider: "codex".into(),
        message: "Не удалось открыть stdout codex app-server".into(),
    })?;
    let mut stderr_handle = spawn_capped_stderr(child.0.stderr.take());

    let (tx, rx) = mpsc::sync_channel::<String>(CLI_STDOUT_CHANNEL_CAP);
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + CLI_TIMEOUT;
    let mut full_text = String::new();
    let mut turn_done = false;
    let mut turn_err: Option<String> = None;

    let handle_notification_or_request = |val: &serde_json::Value,
                                              stdin_ref: &mut std::process::ChildStdin,
                                              text_acc: &mut String,
                                              done_flag: &mut bool,
                                              err_slot: &mut Option<String>,
                                              ev_cb: &mut FE,
                                              consent_cb: &mut FC| {
        let method = val.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let params = val.get("params");

        // Server-initiated approval request (с `id` и `method` вида `*/requestApproval`)
        if let Some(req_id) = val.get("id") {
            if method.contains("requestApproval") {
                let tool_name = if method.contains("commandExecution") {
                    "Bash"
                } else if method.contains("fileChange") {
                    "Edit"
                } else {
                    "action"
                };
                let detail = params
                    .and_then(|p| {
                        p.get("command")
                            .or_else(|| p.get("path"))
                            .or_else(|| p.get("reason"))
                    })
                    .map(summarize_json_input)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        params
                            .map(summarize_json_input)
                            .unwrap_or_default()
                    });
                let target = if tool_name == "Bash" {
                    "Запуск команды (Codex)"
                } else if tool_name == "Edit" {
                    "Изменение файла (Codex)"
                } else {
                    "Действие инструмента (Codex)"
                };
                let raw_lower = params
                    .map(|p| p.to_string().to_lowercase())
                    .unwrap_or_default();
                let permitted = decide_tool_consent(
                    autonomy,
                    &req.kb_exclude,
                    tool_name,
                    target,
                    &detail,
                    &raw_lower,
                    consent_cb,
                );
                let decision = if permitted { "accept" } else { "decline" };
                let _ = send_acp_rpc(
                    stdin_ref,
                    &serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": { "decision": decision }
                    }),
                );
                return;
            }
        }

        match method {
            "item/agentMessage/delta" => {
                if let Some(delta) = params
                    .and_then(|p| p.get("delta"))
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    text_acc.push_str(delta);
                    ev_cb(AssistantStreamEvent::TextDelta {
                        delta: delta.to_string(),
                    });
                }
            }
            "item/started" => {
                if let Some(item) = params.and_then(|p| p.get("item")) {
                    let (events, _, _) = parse_codex_json_events(
                        &serde_json::json!({ "type": "item.started", "item": item }).to_string(),
                    );
                    for ev in events {
                        ev_cb(ev);
                    }
                }
            }
            "item/completed" => {
                if let Some(item) = params.and_then(|p| p.get("item")) {
                    let item_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    if item_type == "agent_message" || item_type == "agentMessage" {
                        if text_acc.is_empty() {
                            if let Some(t) = item
                                .get("text")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.is_empty())
                            {
                                text_acc.push_str(t);
                                ev_cb(AssistantStreamEvent::TextDelta {
                                    delta: t.to_string(),
                                });
                            }
                        }
                    } else {
                        let (events, _, _) = parse_codex_json_events(
                            &serde_json::json!({ "type": "item.completed", "item": item })
                                .to_string(),
                        );
                        for ev in events {
                            ev_cb(ev);
                        }
                    }
                }
            }
            "turn/completed" => {
                let status = params
                    .and_then(|p| p.get("status").or_else(|| p.pointer("/turn/status")))
                    .and_then(|v| v.as_str())
                    .unwrap_or("completed");
                if status == "failed" {
                    let msg = params
                        .and_then(|p| p.pointer("/error/message").or_else(|| p.pointer("/turn/error/message")))
                        .and_then(|v| v.as_str())
                        .unwrap_or("Ошибка выполнения хода codex app-server")
                        .to_string();
                    *err_slot = Some(msg);
                }
                *done_flag = true;
            }
            "error" => {
                if let Some(msg) = params
                    .and_then(|p| p.get("message").or_else(|| p.pointer("/error/message")))
                    .and_then(|v| v.as_str())
                {
                    *err_slot = Some(msg.to_string());
                    *done_flag = true;
                }
            }
            _ => {}
        }
    };

    let mut wait_rpc_id = |target_id: u64,
                           stdin_ref: &mut std::process::ChildStdin,
                           text_acc: &mut String,
                           done_flag: &mut bool,
                           err_slot: &mut Option<String>,
                           ev_cb: &mut FE,
                           consent_cb: &mut FC|
     -> Result<serde_json::Value, LlmError> {
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(LlmError::Exec {
                    provider: "codex".into(),
                    message: format!("Превышен таймаут ожидания ответа CLI ({} с)", CLI_TIMEOUT.as_secs()),
                });
            }
            match rx.recv_timeout((deadline - now).min(Duration::from_secs(2))) {
                Ok(line) => {
                    let Ok(val) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
                        continue;
                    };
                    if val.get("id").and_then(|v| v.as_u64()) == Some(target_id)
                        && val.get("method").is_none()
                    {
                        if let Some(err) = val.get("error") {
                            let msg = err
                                .get("message")
                                .and_then(|v| v.as_str())
                                .unwrap_or("Ошибка codex app-server");
                            return Err(LlmError::Exec {
                                provider: "codex".into(),
                                message: msg.to_string(),
                            });
                        }
                        return Ok(val);
                    }
                    handle_notification_or_request(
                        &val, stdin_ref, text_acc, done_flag, err_slot, ev_cb, consent_cb,
                    );
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let stderr = stderr_handle
                        .take()
                        .and_then(|h| h.join().ok())
                        .unwrap_or_default();
                    return Err(LlmError::Exec {
                        provider: "codex".into(),
                        message: if stderr.is_empty() {
                            "Процесс codex app-server завершился раньше ответа".into()
                        } else {
                            stderr
                        },
                    });
                }
            }
        }
    };

    // 1. initialize + initialized
    send_acp_rpc(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "clientInfo": { "name": "meet", "title": "Meet", "version": "1.0.0" },
                "capabilities": { "experimentalApi": true }
            }
        }),
    )?;
    wait_rpc_id(
        1,
        &mut stdin,
        &mut full_text,
        &mut turn_done,
        &mut turn_err,
        on_event,
        on_consent,
    )?;
    send_acp_rpc(
        &mut stdin,
        &serde_json::json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
    )?;

    // 2. thread/start
    let mut thread_params = serde_json::Map::new();
    if let Some(m) = cfg.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        thread_params.insert("model".into(), serde_json::json!(m));
    }
    if !req.system.trim().is_empty() {
        thread_params.insert("developerInstructions".into(), serde_json::json!(req.system.trim()));
    }
    if let Some(cwd) = req.cwd.as_ref().filter(|d| d.is_dir()) {
        thread_params.insert("cwd".into(), serde_json::json!(cwd.to_string_lossy()));
    }
    match autonomy {
        crate::consent::AutonomyMode::Yolo => {
            thread_params.insert("approvalPolicy".into(), serde_json::json!("never"));
            thread_params.insert("sandbox".into(), serde_json::json!("danger-full-access"));
        }
        crate::consent::AutonomyMode::Auto | crate::consent::AutonomyMode::Confirm => {
            thread_params.insert("approvalPolicy".into(), serde_json::json!("on-request"));
            thread_params.insert("sandbox".into(), serde_json::json!("workspace-write"));
        }
        crate::consent::AutonomyMode::Readonly => {
            thread_params.insert("approvalPolicy".into(), serde_json::json!("never"));
            thread_params.insert("sandbox".into(), serde_json::json!("read-only"));
        }
    }

    send_acp_rpc(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "thread/start",
            "params": thread_params
        }),
    )?;
    let thread_resp = wait_rpc_id(
        2,
        &mut stdin,
        &mut full_text,
        &mut turn_done,
        &mut turn_err,
        on_event,
        on_consent,
    )?;
    let thread_id = thread_resp
        .pointer("/result/thread/id")
        .or_else(|| thread_resp.pointer("/result/threadId"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| LlmError::Exec {
            provider: "codex".into(),
            message: "codex app-server не вернул threadId".into(),
        })?
        .to_string();

    // 3. turn/start
    let mut turn_params = serde_json::json!({
        "threadId": thread_id,
        "input": [{ "type": "text", "text": req.prompt.trim() }],
    });
    if let Some(e) = cfg.effort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let norm_e = match e.to_ascii_lowercase().as_str() {
            "low" | "medium" | "high" | "xhigh" => Some(e.to_ascii_lowercase()),
            "max" => Some("xhigh".to_string()),
            _ => None,
        };
        if let Some(eff) = norm_e {
            turn_params["effort"] = serde_json::json!(eff);
        }
    }
    send_acp_rpc(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "turn/start",
            "params": turn_params
        }),
    )?;
    wait_rpc_id(
        3,
        &mut stdin,
        &mut full_text,
        &mut turn_done,
        &mut turn_err,
        on_event,
        on_consent,
    )?;

    // 4. Ждём turn/completed, обрабатывая стриминг и карточки подтверждения
    while !turn_done {
        let now = Instant::now();
        if now >= deadline {
            return Err(LlmError::Exec {
                provider: "codex".into(),
                message: format!("Превышен таймаут ожидания ответа CLI ({} с)", CLI_TIMEOUT.as_secs()),
            });
        }
        match rx.recv_timeout((deadline - now).min(Duration::from_secs(2))) {
            Ok(line) => {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(line.trim()) {
                    handle_notification_or_request(
                        &val,
                        &mut stdin,
                        &mut full_text,
                        &mut turn_done,
                        &mut turn_err,
                        on_event,
                        on_consent,
                    );
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    drop(stdin);
    drop(child);
    let stderr = stderr_handle
        .take()
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if let Some(err) = turn_err {
        return Err(LlmError::Exec {
            provider: "codex".into(),
            message: err,
        });
    }
    if full_text.trim().is_empty() {
        return Err(LlmError::Exec {
            provider: "codex".into(),
            message: if stderr.is_empty() {
                "Пустой ответ от codex app-server".into()
            } else {
                stderr
            },
        });
    }
    Ok(full_text)
}

/// Извлечь события (`TextDelta`, `ToolUse`, `ToolResult`), финальный текст или ошибку
/// из одной JSONL-строки `codex exec --json`.
fn parse_codex_json_events(
    line: &str,
) -> (Vec<AssistantStreamEvent>, Option<String>, Option<String>) {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
        return (Vec::new(), None, None);
    };
    let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match kind {
        "item.started" => {
            let Some(item) = val.get("item") else {
                return (Vec::new(), None, None);
            };
            let item_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let id = item
                .get("id")
                .and_then(|v| v.as_str())
                .map(String::from)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            match item_type {
                "command_execution" => {
                    let summary = item
                        .get("command")
                        .and_then(|v| v.as_str())
                        .map(|s| truncate_tool_preview(s, 140))
                        .unwrap_or_default();
                    (
                        vec![AssistantStreamEvent::ToolUse {
                            id,
                            name: "Bash".into(),
                            summary,
                        }],
                        None,
                        None,
                    )
                }
                "mcp_tool_call" => {
                    let name = item
                        .get("tool")
                        .or_else(|| item.get("server"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("MCP")
                        .to_string();
                    let summary = item
                        .get("arguments")
                        .map(summarize_json_input)
                        .unwrap_or_default();
                    (
                        vec![AssistantStreamEvent::ToolUse { id, name, summary }],
                        None,
                        None,
                    )
                }
                _ => (Vec::new(), None, None),
            }
        }
        "item.completed" => {
            let Some(item) = val.get("item") else {
                return (Vec::new(), None, None);
            };
            let item_type = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            let id = item
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            match item_type {
                "agent_message" => {
                    let text = item
                        .get("text")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(String::from);
                    let events = text
                        .as_ref()
                        .map(|t| {
                            vec![AssistantStreamEvent::TextDelta {
                                delta: t.clone(),
                            }]
                        })
                        .unwrap_or_default();
                    (events, text, None)
                }
                "command_execution" if !id.is_empty() => {
                    let status = item.get("status").and_then(|v| v.as_str()).unwrap_or("");
                    let exit_code = item.get("exit_code").and_then(|v| v.as_i64()).unwrap_or(0);
                    let ok = status != "failed" && exit_code == 0;
                    let preview = item
                        .get("aggregated_output")
                        .and_then(|v| v.as_str())
                        .map(|s| truncate_tool_preview(s, 180))
                        .unwrap_or_default();
                    (
                        vec![AssistantStreamEvent::ToolResult { id, ok, preview }],
                        None,
                        None,
                    )
                }
                "mcp_tool_call" if !id.is_empty() => {
                    let status = item.get("status").and_then(|v| v.as_str()).unwrap_or("");
                    let ok = status != "failed" && item.get("error").is_none();
                    let preview = item
                        .get("result")
                        .or_else(|| item.get("error"))
                        .map(summarize_json_input)
                        .unwrap_or_default();
                    (
                        vec![AssistantStreamEvent::ToolResult { id, ok, preview }],
                        None,
                        None,
                    )
                }
                _ => (Vec::new(), None, None),
            }
        }
        "turn.failed" | "error" => {
            let msg = val
                .pointer("/error/message")
                .or_else(|| val.get("message"))
                .or_else(|| val.get("error"))
                .and_then(|v| v.as_str())
                .map(String::from)
                .unwrap_or_else(|| "Ошибка выполнения codex".into());
            (Vec::new(), None, Some(msg))
        }
        _ => (Vec::new(), None, None),
    }
}

fn run_codex_stream_json<FE>(
    mut cmd: Command,
    input: &str,
    on_event: &mut FE,
) -> Result<String, LlmError>
where
    FE: FnMut(AssistantStreamEvent),
{
    configure_isolated_process_group(&mut cmd);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = ChildGuard(
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| LlmError::Exec {
                provider: "codex".into(),
                message: e.to_string(),
            })?,
    );
    if let Some(mut stdin) = child.0.stdin.take() {
        let bytes = input.as_bytes().to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&bytes);
            let _ = stdin.flush();
        });
    }
    let stdout = child.0.stdout.take().ok_or_else(|| LlmError::Exec {
        provider: "codex".into(),
        message: "Не удалось открыть stdout codex".into(),
    })?;
    let mut stderr_handle = spawn_capped_stderr(child.0.stderr.take());

    let (tx, rx) = mpsc::sync_channel::<String>(CLI_STDOUT_CHANNEL_CAP);
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + CLI_TIMEOUT;
    let mut messages: Vec<String> = Vec::new();
    let mut raw_fallback: Vec<String> = Vec::new();
    let mut saw_json = false;
    let mut error_msg: Option<String> = None;

    loop {
        let now = Instant::now();
        if now >= deadline {
            return Err(LlmError::Exec {
                provider: "codex".into(),
                message: format!(
                    "Превышен таймаут ожидания ответа CLI ({} с)",
                    CLI_TIMEOUT.as_secs()
                ),
            });
        }
        let wait = (deadline - now).min(Duration::from_secs(2));
        match rx.recv_timeout(wait) {
            Ok(line) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if trimmed.starts_with('{') && serde_json::from_str::<serde_json::Value>(trimmed).is_ok() {
                    saw_json = true;
                    let (events, text, err) = parse_codex_json_events(trimmed);
                    for ev in events {
                        on_event(ev);
                    }
                    if let Some(t) = text {
                        messages.push(t);
                    }
                    if let Some(e) = err {
                        error_msg = Some(e);
                    }
                } else {
                    raw_fallback.push(line);
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    let status = child.0.wait().map_err(|e| LlmError::Exec {
        provider: "codex".into(),
        message: e.to_string(),
    })?;
    drop(child);
    let stderr = stderr_handle
        .take()
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if let Some(err) = error_msg {
        return Err(LlmError::Exec {
            provider: "codex".into(),
            message: err,
        });
    }
    let joined = if !messages.is_empty() {
        messages.join("\n\n")
    } else if !saw_json {
        raw_fallback.join("\n")
    } else {
        String::new()
    };
    if !status.success() && joined.trim().is_empty() {
        return Err(LlmError::Exec {
            provider: "codex".into(),
            message: if stderr.is_empty() {
                format!("Код выхода {status}")
            } else {
                stderr
            },
        });
    }
    if joined.trim().is_empty() {
        return Err(LlmError::Exec {
            provider: "codex".into(),
            message: if stderr.is_empty() {
                "Пустой ответ от codex".into()
            } else {
                stderr
            },
        });
    }
    Ok(joined)
}

fn run_cli_with_stdin(provider: &str, cmd: Command, input: &str) -> Result<String, LlmError> {
    run_cli_with_timeout(provider, cmd, Some(input), CLI_TIMEOUT)
}

fn run_cli_with_timeout(
    provider: &str,
    mut cmd: Command,
    input: Option<&str>,
    timeout: Duration,
) -> Result<String, LlmError> {
    configure_isolated_process_group(&mut cmd);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let stdin_cfg = if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    };
    let mut child = ChildGuard(
        cmd.stdin(stdin_cfg)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| LlmError::Exec {
                provider: provider.into(),
                message: e.to_string(),
            })?,
    );

    // Дренируем stdout и stderr с лимитом памяти, чтобы большой вывод не заблокировал пайп
    // и не раздувал RAM во время ожидания завершения процесса.
    let stdout_handle = child.0.stdout.take().map(|out| {
        std::thread::spawn(move || drain_stream_capped(out, MAX_CLI_STDOUT_BYTES))
    });
    let stderr_handle = child.0.stderr.take().map(|err| {
        std::thread::spawn(move || drain_stream_capped(err, MAX_CLI_STDERR_BYTES))
    });

    if let (Some(data), Some(mut stdin)) = (input, child.0.stdin.take()) {
        let bytes = data.as_bytes().to_vec();
        // Записываем stdin в отдельном потоке, чтобы не заблокироваться при большом промпте,
        // а BrokenPipe игнорируем — реальную причину падения покажет stderr.
        let _ = std::thread::spawn(move || {
            let _ = stdin.write_all(&bytes);
            let _ = stdin.flush();
        });
    }

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.0.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    drop(child);
                    if let Some(h) = stdout_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    return Err(LlmError::Exec {
                        provider: provider.into(),
                        message: format!(
                            "Превышен таймаут ожидания ответа CLI ({} с)",
                            timeout.as_secs()
                        ),
                    });
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                drop(child);
                return Err(LlmError::Exec {
                    provider: provider.into(),
                    message: e.to_string(),
                });
            }
        }
    };

    drop(child);
    let stdout_bytes = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr_bytes = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_string();
        let stdout = String::from_utf8_lossy(&stdout_bytes).trim().to_string();
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        return Err(LlmError::Exec {
            provider: provider.into(),
            message: if msg.is_empty() {
                format!("Код выхода {status}")
            } else {
                msg
            },
        });
    }
    Ok(String::from_utf8_lossy(&stdout_bytes).into_owned())
}

fn is_retryable_http_error(err: &ureq::Error) -> bool {
    matches!(
        err,
        ureq::Error::StatusCode(429 | 502 | 503 | 504)
            | ureq::Error::Io(_)
            | ureq::Error::Timeout(_)
            | ureq::Error::ConnectionFailed
            | ureq::Error::Protocol(_)
    )
}

fn build_openai_body(
    model: &str,
    messages: &[serde_json::Value],
    json_only: bool,
    include_response_format: bool,
    is_ollama: bool,
) -> serde_json::Value {
    let mut body = serde_json::json!({
        "model": model,
        "messages": messages,
        "temperature": if json_only { 0.1 } else { 0.3 },
    });
    if json_only && include_response_format {
        body["response_format"] = serde_json::json!({ "type": "json_object" });
    }
    if is_ollama {
        body["options"] = serde_json::json!({ "num_ctx": 32768 });
    }
    body
}

fn parse_openai_sse_line(line: &str) -> Option<String> {
    let trimmed = line.trim();
    let data = trimmed.strip_prefix("data:")?.trim();
    if data.is_empty() || data == "[DONE]" {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(data).ok()?;
    val.pointer("/choices/0/delta/content")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
}

fn run_openai<F>(cfg: &LlmConfig, req: &LlmRequest, on_chunk: &mut F) -> Result<String, LlmError>
where
    F: FnMut(&str),
{
    let base = cfg
        .openai_base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| LlmError::Exec {
            provider: "openai".into(),
            message: "Не указан URL OpenAI-совместимого API".into(),
        })?;

    let (url, _) = openai_api_endpoints(base);
    let is_ollama = base.contains(":11434");

    let model = cfg
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("gpt-4o-mini");

    let mut messages = Vec::new();
    if !req.system.trim().is_empty() {
        messages.push(serde_json::json!({
            "role": "system",
            "content": req.system.trim(),
        }));
    }
    messages.push(serde_json::json!({
        "role": "user",
        "content": req.prompt.trim(),
    }));

    let proxy = resolve_proxy(cfg);
    let agent = build_http_agent(HTTP_TIMEOUT_SECS, proxy.as_deref());
    let mut use_stream = req.allow_mcp && !req.json_only;
    let mut use_response_format = req.json_only;
    let mut attempt = 0u32;

    loop {
        let mut body =
            build_openai_body(model, &messages, req.json_only, use_response_format, is_ollama);
        if use_stream {
            body["stream"] = serde_json::json!(true);
        }
        let payload =
            serde_json::to_string(&body).map_err(|e| LlmError::InvalidJson(e.to_string()))?;

        let mut request = agent.post(&url).header("Content-Type", "application/json");
        if let Some(key) = cfg.openai_api_key.as_deref().filter(|k| !k.is_empty()) {
            request = request.header("Authorization", &format!("Bearer {key}"));
        }

        match request.send(payload) {
            Ok(mut resp) => {
                let content_type = resp
                    .headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if use_stream && !content_type.contains("application/json") {
                    let mut full = String::new();
                    let reader = BufReader::new(resp.body_mut().as_reader());
                    for line in reader.lines().map_while(Result::ok) {
                        if let Some(delta) = parse_openai_sse_line(&line) {
                            full.push_str(&delta);
                            on_chunk(&delta);
                        }
                    }
                    if !full.trim().is_empty() {
                        return Ok(full);
                    }
                    // Фолбэк на обычный ответ, если сервер не поддержал SSE
                    use_stream = false;
                    continue;
                }
                let raw = resp.body_mut().read_to_string().map_err(|e| LlmError::Exec {
                    provider: "openai".into(),
                    message: e.to_string(),
                })?;
                let json: serde_json::Value = serde_json::from_str(&raw).map_err(|e| LlmError::Exec {
                    provider: "openai".into(),
                    message: e.to_string(),
                })?;
                let text = json
                    .pointer("/choices/0/message/content")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| {
                        json.pointer("/choices/0/message/reasoning_content")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.trim().is_empty())
                    })
                    .map(String::from)
                    .ok_or_else(|| LlmError::Exec {
                        provider: "openai".into(),
                        message: "Пустой ответ от OpenAI-совместимого API".into(),
                    })?;
                if use_stream {
                    on_chunk(&text);
                }
                return Ok(text);
            }
            Err(ureq::Error::StatusCode(400)) if use_stream => {
                warn!("Сервер OpenAI API вернул HTTP 400 на stream=true — повторяю без стриминга");
                use_stream = false;
                continue;
            }
            Err(ureq::Error::StatusCode(400)) if use_response_format => {
                warn!("Сервер OpenAI API вернул HTTP 400 на response_format=json_object — повторяю без него");
                use_response_format = false;
                continue;
            }
            Err(err) if is_retryable_http_error(&err) && attempt < HTTP_MAX_RETRIES => {
                let backoff = Duration::from_secs(1u64 << attempt);
                attempt += 1;
                warn!(
                    attempt,
                    backoff_s = backoff.as_secs(),
                    error = %err,
                    "Временная ошибка OpenAI API, повторная попытка"
                );
                std::thread::sleep(backoff);
            }
            Err(err) => {
                return Err(LlmError::Exec {
                    provider: "openai".into(),
                    message: err.to_string(),
                });
            }
        }
    }
}

/// Удалить блоки рассуждений `<think>...</think>` (Qwen3, DeepSeek-R1 и др.) без учёта регистра.
pub fn strip_think_blocks(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    loop {
        let lower = rest.to_ascii_lowercase();
        let Some(open_idx) = lower.find("<think>") else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..open_idx]);
        let after_open = &rest[open_idx + "<think>".len()..];
        let after_lower = &lower[open_idx + "<think>".len()..];
        if let Some(close_idx) = after_lower.find("</think>") {
            rest = &after_open[close_idx + "</think>".len()..];
        } else {
            // Незакрытый <think> — отбрасываем хвост рассуждений
            break;
        }
    }
    out
}

/// Удалить висячие запятые перед `}` и `]` вне строковых литералов JSON.
fn strip_trailing_commas(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut in_string = false;
    let mut escape = false;
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        if in_string {
            out.push(ch);
            if escape {
                escape = false;
            } else if ch == '\\' {
                escape = true;
            } else if ch == '"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if ch == '"' {
            in_string = true;
            out.push(ch);
            i += 1;
            continue;
        }
        if ch == ',' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < chars.len() && (chars[j] == '}' || chars[j] == ']') {
                i += 1;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn try_parse_json(candidate: &str) -> Option<serde_json::Value> {
    let s = candidate.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(s) {
        return Some(v);
    }
    let cleaned = strip_trailing_commas(s);
    serde_json::from_str::<serde_json::Value>(&cleaned).ok()
}

/// Извлечь JSON-объект или массив из ответа LLM (с учётом `<think>`, ```json ... ``` и висячих запятых).
pub fn extract_json_block(raw: &str) -> Result<serde_json::Value, LlmError> {
    let without_think = strip_think_blocks(raw);
    let trimmed = without_think.trim();

    if let Some(v) = try_parse_json(trimmed) {
        return Ok(v);
    }

    // Ищем все кодовые блоки ```json ... ``` или ``` ... ```
    let mut search = trimmed;
    while let Some(start) = search.find("```") {
        let rest = &search[start + 3..];
        let body = rest.find('\n').map(|i| &rest[i + 1..]).unwrap_or(rest);
        if let Some(end) = body.find("```") {
            if let Some(v) = try_parse_json(&body[..end]) {
                return Ok(v);
            }
            search = &body[end + 3..];
        } else {
            break;
        }
    }

    // Запасной путь: поддерживаем как объекты `{...}`, так и массивы `[...]`, начиная с более раннего
    let obj_pos = trimmed.find('{');
    let arr_pos = trimmed.find('[');
    let pairs: [(char, char); 2] = match (obj_pos, arr_pos) {
        (Some(o), Some(a)) if a < o => [('[', ']'), ('{', '}')],
        (None, Some(_)) => [('[', ']'), ('{', '}')],
        _ => [('{', '}'), ('[', ']')],
    };

    for (open, close) in pairs {
        if let (Some(a), Some(b)) = (trimmed.find(open), trimmed.rfind(close)) {
            if b > a {
                if let Some(v) = try_parse_json(&trimmed[a..=b]) {
                    return Ok(v);
                }
            }
        }
    }

    Err(LlmError::InvalidJson(
        trimmed.chars().take(240).collect::<String>(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_json_from_markdown_fence_and_prose() {
        let raw = "Вот результат анализа:\n```json\n{\"title\": \"Синхронизация команды\", \"chapters\": []}\n```\nГотово!";
        let val = extract_json_block(raw).unwrap();
        assert_eq!(val["title"], "Синхронизация команды");
    }

    #[test]
    fn strips_think_blocks_before_extracting_json() {
        let raw = "<think>\nСначала подумаю про {\"fake\": 1} и ещё раз проверю.\n</think>\n```json\n{\"title\": \"Итог\", \"ok\": true}\n```";
        let val = extract_json_block(raw).unwrap();
        assert_eq!(val["title"], "Итог");
        assert_eq!(val["ok"], true);
    }

    #[test]
    fn parses_json_with_trailing_commas_and_preserves_strings() {
        let raw = r#"
        Ответ:
        {
          "title": "Текст, } и , ] внутри строки",
          "items": [1, 2, 3,],
          "nested": {"a": "b",},
        }
        "#;
        let val = extract_json_block(raw).unwrap();
        assert_eq!(val["title"], "Текст, } и , ] внутри строки");
        assert_eq!(val["items"].as_array().unwrap().len(), 3);
        assert_eq!(val["nested"]["a"], "b");
    }

    #[test]
    fn extracts_top_level_json_array_from_prose() {
        let raw = "<THINK>мысли</THINK>\nСписок:\n[{\"id\": 1,}, {\"id\": 2,}]\nКонец.";
        let val = extract_json_block(raw).unwrap();
        let arr = val.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[1]["id"], 2);
    }

    #[test]
    fn normalizes_provider_aliases() {
        let cfg1 = LlmConfig {
            provider: "claude-code".into(),
            model: None,
            effort: None,
            openai_base_url: None,
            openai_api_key: None,
            proxy: None,
        };
        assert_eq!(resolve_provider(&cfg1).unwrap(), "claude");

        let cfg2 = LlmConfig {
            provider: " OpenAI-Compatible ".into(),
            model: None,
            effort: None,
            openai_base_url: None,
            openai_api_key: None,
            proxy: None,
        };
        assert_eq!(resolve_provider(&cfg2).unwrap(), "openai");
    }

    #[test]
    fn parses_claude_and_openai_streaming_lines() {
        let (d1, r1, e1) = parse_claude_stream_line(
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Привет"}}}"#,
        );
        assert_eq!(d1.as_deref(), Some("Привет"));
        assert!(r1.is_none() && e1.is_none());

        let (d2, r2, e2) =
            parse_claude_stream_line(r#"{"type":"result","is_error":false,"result":"Итог"}"#);
        assert!(d2.is_none());
        assert_eq!(r2.as_deref(), Some("Итог"));
        assert!(e2.is_none());

        assert_eq!(
            parse_openai_sse_line(
                r#"data: {"choices":[{"delta":{"content":"мир"}}]}"#
            )
            .as_deref(),
            Some("мир")
        );
        assert!(parse_openai_sse_line("data: [DONE]").is_none());
    }

    #[test]
    fn parses_windows_registry_proxy_output() {
        let sample = r#"
HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Internet Settings
    ProxyEnable    REG_DWORD    0x1
    ProxyServer    REG_SZ    http=10.0.0.1:8080;https=10.0.0.1:8443
"#;
        assert_eq!(
            parse_windows_reg_proxy(sample).as_deref(),
            Some("http://10.0.0.1:8443")
        );
        let disabled = "    ProxyEnable    REG_DWORD    0x0\n    ProxyServer    REG_SZ    10.0.0.1:8080\n";
        assert!(parse_windows_reg_proxy(disabled).is_none());
    }

    #[test]
    fn parses_agy_stream_json_result_and_errors() {
        let ok_stream = concat!(
            "{\"event\":\"init\",\"conversation_id\":\"abc\"}\n",
            "{\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\",\"response\":\"Готовый ответ\",\"error\":\"\"}}\n"
        );
        assert_eq!(parse_agy_stream_json(ok_stream).unwrap(), "Готовый ответ");

        let err_stream = concat!(
            "{\"event\":\"init\",\"conversation_id\":\"abc\"}\n",
            "{\"event\":\"result\",\"result\":{\"status\":\"ERROR\",\"response\":\"\",\"error\":\"Quota exceeded\"}}\n"
        );
        let err = parse_agy_stream_json(err_stream).unwrap_err();
        assert!(err.to_string().contains("Quota exceeded"));
    }

    #[test]
    fn parses_claude_tool_use_and_tool_result_events() {
        let (ev1, _, _) = parse_claude_stream_events(
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"tu_1","name":"Read","input":{"file_path":"/tmp/summary.md"}}]}}"#,
        );
        assert_eq!(ev1.len(), 1);
        match &ev1[0] {
            AssistantStreamEvent::ToolUse { id, name, summary } => {
                assert_eq!(id, "tu_1");
                assert_eq!(name, "Read");
                assert_eq!(summary, "/tmp/summary.md");
            }
            _ => panic!("expected ToolUse"),
        }

        let (ev2, _, _) = parse_claude_stream_events(
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"tu_1","is_error":false,"content":"Готово"}]}}"#,
        );
        assert_eq!(ev2.len(), 1);
        match &ev2[0] {
            AssistantStreamEvent::ToolResult { id, ok, preview } => {
                assert_eq!(id, "tu_1");
                assert!(*ok);
                assert_eq!(preview, "Готово");
            }
            _ => panic!("expected ToolResult"),
        }
    }

    #[test]
    fn resolves_agy_acp_model_and_detects_inline_executor_error() {
        let new_resp_empty_current = serde_json::json!({
            "result": {
                "sessionId": "s1",
                "models": {
                    "currentModelId": "",
                    "availableModels": [
                        { "modelId": "gemini-4-neon-high" },
                        { "modelId": "gemini-4-neon-medium" }
                    ]
                }
            }
        });
        // Пустая модель в конфиге + пустой currentModelId -> выбираем gemini-4-neon-medium
        let (target, fb) = resolve_agy_acp_model(&new_resp_empty_current, None);
        assert_eq!(target.as_deref(), Some("gemini-4-neon-medium"));
        assert_eq!(fb.as_deref(), Some("gemini-4-neon-medium"));

        // Устаревшая/чужая модель (например sonnet) -> fallback на валидную модель
        let (target2, _) = resolve_agy_acp_model(&new_resp_empty_current, Some("sonnet"));
        assert_eq!(target2.as_deref(), Some("gemini-4-neon-medium"));

        // Валидная запрошенная модель -> передаётся как есть
        let (target3, _) =
            resolve_agy_acp_model(&new_resp_empty_current, Some("gemini-4-neon-high"));
        assert_eq!(target3.as_deref(), Some("gemini-4-neon-high"));

        // Распознаём inline-ошибку agy и не ломаем обычные markdown-итоги
        assert_eq!(
            extract_agy_inline_error(
                "⚠ failed to construct executor: plan model not specified; you must specify a valid model"
            ),
            Some("failed to construct executor: plan model not specified; you must specify a valid model")
        );
        assert!(extract_agy_inline_error("## Главное\nВстреча прошла успешно.").is_none());
        assert!(extract_agy_inline_error("⚠ Важный риск по срокам релиза").is_none());
    }

    #[test]
    fn auth_error_never_falls_back_to_interactive_stream_json() {
        assert!(is_auth_error("Authentication required"));
        assert!(is_auth_error("Требуется авторизация в Antigravity CLI (выполните `agy acp --login`)"));
        assert!(is_auth_error("Требуется вход в Antigravity CLI (выполните `agy login`)."));
        assert!(!is_auth_error("Превышен таймаут ожидания ответа"));

        assert!(!should_fallback_agy_acp_to_stream_json("Authentication required"));
        assert!(!should_fallback_agy_acp_to_stream_json(
            "Требуется авторизация в Antigravity CLI (выполните `agy acp --login`)"
        ));
        assert!(!should_fallback_agy_acp_to_stream_json("failed to construct executor"));
        assert!(should_fallback_agy_acp_to_stream_json("Error: unknown command \"acp\" for \"agy\""));
    }

    #[test]
    fn suppress_cli_browser_sets_no_browser_env() {
        let mut cmd = Command::new("echo");
        suppress_cli_browser(&mut cmd);
        let envs: std::collections::HashMap<_, _> = cmd
            .get_envs()
            .filter_map(|(k, v)| v.map(|val| (k.to_string_lossy().into_owned(), val.to_string_lossy().into_owned())))
            .collect();
        assert_eq!(envs.get("NO_BROWSER").map(String::as_str), Some("1"));
        #[cfg(unix)]
        assert_eq!(envs.get("BROWSER").map(String::as_str), Some("/usr/bin/false"));
        #[cfg(windows)]
        assert_eq!(envs.get("BROWSER").map(String::as_str), Some("NUL"));
    }

    #[test]
    fn resolves_agy_acp_mode_per_autonomy() {
        let new_resp = serde_json::json!({
            "result": {
                "configOptions": [
                    {
                        "id": "mode",
                        "category": "mode",
                        "options": [
                            { "value": "default" },
                            { "value": "accept-edits" },
                            { "value": "auto" },
                            { "value": "plan" }
                        ]
                    }
                ]
            }
        });
        assert_eq!(
            resolve_agy_acp_mode(&new_resp, crate::consent::AutonomyMode::Auto),
            Some(("mode".into(), "auto".into()))
        );
        assert_eq!(
            resolve_agy_acp_mode(&new_resp, crate::consent::AutonomyMode::Yolo),
            Some(("mode".into(), "auto".into()))
        );
        assert_eq!(
            resolve_agy_acp_mode(&new_resp, crate::consent::AutonomyMode::Confirm),
            Some(("mode".into(), "default".into()))
        );
        assert_eq!(
            resolve_agy_acp_mode(&new_resp, crate::consent::AutonomyMode::Readonly),
            Some(("mode".into(), "plan".into()))
        );
    }

    #[cfg(unix)]
    #[test]
    fn mock_agy_acp_sets_mode_and_enforces_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let script = tmp.path().join("mock-agy");
        std::fs::write(
            &script,
            r#"#!/usr/bin/env python3
import sys, json, os
assert os.environ.get("NO_BROWSER") == "1"
saw_skip = "--dangerously-skip-permissions" in sys.argv
saw_mode = None
for line in sys.stdin:
    msg = json.loads(line)
    m = msg.get("method")
    mid = msg.get("id")
    if m == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"agentCapabilities":{"mcpCapabilities":{"http":False}}}}), flush=True)
    elif m == "session/new":
        print(json.dumps({
            "jsonrpc":"2.0","id":mid,
            "result":{
                "sessionId":"s1",
                "models":{"currentModelId":"m1","availableModels":[{"modelId":"m1"}]},
                "configOptions":[{"id":"mode","category":"mode","options":[{"value":"default"},{"value":"auto"},{"value":"plan"}]}]
            }
        }), flush=True)
    elif m == "session/set_config_option":
        saw_mode = msg["params"]["value"]
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{}}), flush=True)
    elif m == "session/prompt":
        print(json.dumps({
            "jsonrpc":"2.0","id":77,"method":"session/request_permission",
            "params":{
                "toolCall":{"kind":"write","title":"Edit file","rawInput":{"path":"note.md"}},
                "options":[{"kind":"allow_once","optionId":"opt_allow"},{"kind":"reject_once","optionId":"opt_reject"}]
            }
        }), flush=True)
        perm_resp = json.loads(sys.stdin.readline())
        outcome = perm_resp["result"]["outcome"]["outcome"]
        print(json.dumps({
            "jsonrpc":"2.0","method":"session/update",
            "params":{"update":{"sessionUpdate":"agent_message_chunk","content":{"text":f"mode={saw_mode};skip={saw_skip};perm={outcome}"}}}
        }), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{}}), flush=True)
        break
"#,
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let cfg = LlmConfig {
            provider: "agy".into(),
            model: None,
            effort: None,
            openai_base_url: None,
            openai_api_key: None,
            proxy: Some("none".into()),
        };

        let out_auto = run_agy_acp(
            &script,
            &cfg,
            &LlmRequest {
                prompt: "Правь".into(),
                allow_mcp: true,
                autonomy: "auto".into(),
                ..Default::default()
            },
            &mut |_| {},
            &mut |_| false,
        )
        .unwrap();
        assert_eq!(out_auto, "mode=auto;skip=False;perm=selected");

        let out_ro = run_agy_acp(
            &script,
            &cfg,
            &LlmRequest {
                prompt: "Правь".into(),
                allow_mcp: true,
                autonomy: "readonly".into(),
                ..Default::default()
            },
            &mut |_| {},
            &mut |_| true,
        )
        .unwrap();
        assert_eq!(out_ro, "mode=plan;skip=False;perm=cancelled");

        let out_yolo = run_agy_acp(
            &script,
            &cfg,
            &LlmRequest {
                prompt: "Правь".into(),
                allow_mcp: true,
                autonomy: "yolo".into(),
                ..Default::default()
            },
            &mut |_| {},
            &mut |_| false,
        )
        .unwrap();
        assert_eq!(out_yolo, "mode=auto;skip=True;perm=selected");
    }

    #[test]
    fn resolves_and_normalizes_proxy_urls_with_scheme() {
        // macOS scutil --proxy: HTTPS -> http://, HTTP -> http://, SOCKS -> socks5://
        let scutil_https = "<dictionary> {\n  HTTPSEnable : 1\n  HTTPSPort : 1082\n  HTTPSProxy : 127.0.0.1\n  SOCKSEnable : 1\n  SOCKSPort : 1080\n  SOCKSProxy : 127.0.0.1\n}\n";
        assert_eq!(
            parse_macos_scutil_proxy(scutil_https).as_deref(),
            Some("http://127.0.0.1:1082")
        );

        let scutil_socks = "<dictionary> {\n  HTTPSEnable : 0\n  HTTPEnable : 0\n  SOCKSEnable : 1\n  SOCKSPort : 1080\n  SOCKSProxy : 127.0.0.1\n}\n";
        assert_eq!(
            parse_macos_scutil_proxy(scutil_socks).as_deref(),
            Some("socks5://127.0.0.1:1080")
        );

        let scutil_http = "<dictionary> {\n  HTTPEnable : 1\n  HTTPPort : 8080\n  HTTPProxy : proxy.local\n}\n";
        assert_eq!(
            parse_macos_scutil_proxy(scutil_http).as_deref(),
            Some("http://proxy.local:8080")
        );

        // Явные значения без схемы получают http://, со схемой не дублируются, off/none -> None
        assert_eq!(
            resolve_proxy_url(Some("127.0.0.1:1082")).as_deref(),
            Some("http://127.0.0.1:1082")
        );
        assert_eq!(
            resolve_proxy_url(Some("http://127.0.0.1:1082")).as_deref(),
            Some("http://127.0.0.1:1082")
        );
        assert_eq!(
            resolve_proxy_url(Some("socks5://127.0.0.1:1080")).as_deref(),
            Some("socks5://127.0.0.1:1080")
        );
        assert_eq!(resolve_proxy_url(Some("off")), None);
        assert_eq!(resolve_proxy_url(Some("none")), None);
        assert_eq!(resolve_proxy_url(Some("direct")), None);
        assert!(is_proxy_disabled(Some("none")));
        assert!(is_proxy_disabled(Some("OFF")));
        assert!(!is_proxy_disabled(Some("system")));
        // "system" и невалидные слова никогда не возвращаются буквально как прокси
        assert_ne!(resolve_proxy_url(Some("system")).as_deref(), Some("system"));
        assert_eq!(resolve_proxy_url(Some("not-a-proxy")), None);
        assert_eq!(resolve_proxy_url(Some("ftp://127.0.0.1:21")), None);
    }

    #[test]
    fn parses_codex_json_events_and_tools() {
        let (ev1, text1, err1) = parse_codex_json_events(
            r#"{"type":"item.started","item":{"id":"item_1","type":"command_execution","command":"ls -la","status":"in_progress"}}"#,
        );
        assert!(text1.is_none() && err1.is_none());
        assert_eq!(ev1.len(), 1);
        match &ev1[0] {
            AssistantStreamEvent::ToolUse { id, name, summary } => {
                assert_eq!(id, "item_1");
                assert_eq!(name, "Bash");
                assert_eq!(summary, "ls -la");
            }
            _ => panic!("expected ToolUse"),
        }

        let (ev2, _, _) = parse_codex_json_events(
            r#"{"type":"item.completed","item":{"id":"item_1","type":"command_execution","command":"ls -la","aggregated_output":"ok","exit_code":0,"status":"completed"}}"#,
        );
        assert_eq!(ev2.len(), 1);
        match &ev2[0] {
            AssistantStreamEvent::ToolResult { id, ok, preview } => {
                assert_eq!(id, "item_1");
                assert!(*ok);
                assert_eq!(preview, "ok");
            }
            _ => panic!("expected ToolResult"),
        }

        let (ev3, text3, err3) = parse_codex_json_events(
            r#"{"type":"item.completed","item":{"id":"item_2","type":"agent_message","text":"Готово"}}"#,
        );
        assert_eq!(text3.as_deref(), Some("Готово"));
        assert!(err3.is_none());
        assert_eq!(ev3.len(), 1);

        let (_, _, err4) = parse_codex_json_events(
            r#"{"type":"turn.failed","error":{"message":"Authentication required"}}"#,
        );
        assert_eq!(err4.as_deref(), Some("Authentication required"));
    }

    #[test]
    fn normalizes_openai_endpoints_and_resolves_npm_shim() {
        assert_eq!(
            openai_api_endpoints("http://127.0.0.1:11434"),
            (
                "http://127.0.0.1:11434/v1/chat/completions".to_string(),
                "http://127.0.0.1:11434/v1/models".to_string()
            )
        );
        assert_eq!(
            openai_api_endpoints("https://api.example.com/v1/chat/completions"),
            (
                "https://api.example.com/v1/chat/completions".to_string(),
                "https://api.example.com/v1/models".to_string()
            )
        );
        assert_eq!(
            openai_api_endpoints("https://openrouter.ai/api/v1/"),
            (
                "https://openrouter.ai/api/v1/chat/completions".to_string(),
                "https://openrouter.ai/api/v1/models".to_string()
            )
        );

        let tmp = tempfile::tempdir().unwrap();
        let script_dir = tmp.path().join("node_modules").join("codex").join("bin");
        std::fs::create_dir_all(&script_dir).unwrap();
        let script = script_dir.join("codex.js");
        std::fs::write(&script, "console.log('ok');").unwrap();
        let shim = tmp.path().join("codex.cmd");
        std::fs::write(
            &shim,
            "@ECHO off\r\n\"%_prog%\"  \"%dp0%\\node_modules\\codex\\bin\\codex.js\" %*\r\n",
        )
        .unwrap();
        let (_, resolved_script) = resolve_windows_npm_cmd_shim(&shim).unwrap();
        assert_eq!(resolved_script, script);
    }

    #[test]
    fn openai_mock_server_validates_models_check_and_sse_streaming() {
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let server = std::thread::spawn(move || {
            for _ in 0..3 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut req_buf = Vec::new();
                let mut tmp = [0u8; 4096];
                let mut header_end: Option<usize> = None;
                let mut content_len: usize = 0;
                while let Ok(n) = stream.read(&mut tmp) {
                    if n == 0 {
                        break;
                    }
                    req_buf.extend_from_slice(&tmp[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = req_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let hdr = String::from_utf8_lossy(&req_buf[..pos]);
                            for line in hdr.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.trim().eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(he) = header_end {
                        if req_buf.len() >= he + content_len {
                            break;
                        }
                    }
                }
                let req_str = String::from_utf8_lossy(&req_buf);
                if req_str.starts_with("GET /v1/models") {
                    let body = r#"{"data":[{"id":"qwen3:8b"},{"id":"llama3.3"}]}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                } else if req_str.contains("\"stream\":true") {
                    let body = concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"При\"}}]}\n\n",
                        "data: {\"choices\":[{\"delta\":{\"content\":\"вет\"}}]}\n\n",
                        "data: [DONE]\n\n"
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                } else {
                    let body = r#"{"choices":[{"message":{"content":"OK"}}]}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
                let _ = stream.flush();
            }
        });

        let cfg = LlmConfig {
            provider: "openai".into(),
            model: Some("qwen3:8b".into()),
            effort: None,
            openai_base_url: Some(format!("http://{addr}/v1")),
            openai_api_key: Some("test-key".into()),
            proxy: Some("none".into()),
        };

        // 1. list_provider_models
        let models = list_provider_models(&cfg, Some("openai"));
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "qwen3:8b");

        // 2. test_provider_connection
        let check = test_provider_connection(&cfg, Some("openai"));
        assert!(check.ok, "unexpected error: {}", check.message);
        assert_eq!(check.model.as_deref(), Some("qwen3:8b"));

        // 3. complete_interactive (SSE streaming)
        let mut chunks = Vec::new();
        let resp = complete_interactive(
            &cfg,
            &LlmRequest {
                prompt: "Скажи привет".into(),
                allow_mcp: true,
                ..Default::default()
            },
            |ev| {
                if let AssistantStreamEvent::TextDelta { delta } = ev {
                    chunks.push(delta);
                }
            },
            |_| false,
        )
        .unwrap();
        assert_eq!(resp.text, "Привет");
        assert_eq!(chunks, vec!["При", "вет"]);

        let _ = server.join();
    }

    #[cfg(unix)]
    #[test]
    fn mock_cli_validates_claude_and_codex_streaming_flags_and_proxy() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let claude_script = tmp.path().join("mock-claude");
        std::fs::write(
            &claude_script,
            r#"#!/bin/sh
# Проверяем, что прокси пришёл со схемой, а не буквально "system"
case "$HTTPS_PROXY" in
  http://127.0.0.1:1082) ;;
  *) echo "BAD_PROXY:$HTTPS_PROXY" >&2; exit 2 ;;
esac
cat >/dev/null
printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"summary.md"}}]}}'
printf '%s\n' '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","is_error":false,"content":"ok"}]}}'
printf '%s\n' '{"type":"stream_event","event":{"delta":{"text":"Привет от Claude"}}}'
printf '%s\n' '{"type":"result","is_error":false,"result":"Привет от Claude"}'
"#,
        )
        .unwrap();
        std::fs::set_permissions(&claude_script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let codex_script = tmp.path().join("mock-codex");
        std::fs::write(
            &codex_script,
            r#"#!/bin/sh
# Проверяем, что при proxy="none" переменные прокси очищены
if [ -n "$HTTPS_PROXY" ] || [ -n "$HTTP_PROXY" ]; then
  echo "PROXY_NOT_CLEARED:$HTTPS_PROXY" >&2
  exit 3
fi
cat >/dev/null
printf '%s\n' '{"type":"item.started","item":{"id":"c1","type":"command_execution","command":"ls","status":"in_progress"}}'
printf '%s\n' '{"type":"item.completed","item":{"id":"c1","type":"command_execution","command":"ls","aggregated_output":"transcript.md","exit_code":0,"status":"completed"}}'
printf '%s\n' '{"type":"item.completed","item":{"id":"m1","type":"agent_message","text":"Привет от Codex"}}'
"#,
        )
        .unwrap();
        std::fs::set_permissions(&codex_script, std::fs::Permissions::from_mode(0o755)).unwrap();

        // 1. Claude stream-json + proxy
        let cfg_claude = LlmConfig {
            provider: "claude".into(),
            model: Some("sonnet".into()),
            effort: Some("medium".into()),
            openai_base_url: None,
            openai_api_key: None,
            proxy: Some("127.0.0.1:1082".into()),
        };
        let mut cmd_claude = command_for_cli_binary(&claude_script);
        apply_proxy_env(&mut cmd_claude, &cfg_claude);
        let mut claude_events = Vec::new();
        let claude_out =
            run_claude_stream_json(cmd_claude, "Тест", &mut |ev| claude_events.push(ev)).unwrap();
        assert_eq!(claude_out, "Привет от Claude");
        assert_eq!(claude_events.len(), 3);

        // 2. Codex --json + proxy=none
        let cfg_codex = LlmConfig {
            provider: "codex".into(),
            model: Some("gpt-5.4".into()),
            effort: Some("high".into()),
            openai_base_url: None,
            openai_api_key: None,
            proxy: Some("none".into()),
        };
        let mut cmd_codex = command_for_cli_binary(&codex_script);
        cmd_codex.env("HTTPS_PROXY", "http://should-be-removed:9999");
        apply_proxy_env(&mut cmd_codex, &cfg_codex);
        let mut codex_events = Vec::new();
        let codex_out =
            run_codex_stream_json(cmd_codex, "Тест", &mut |ev| codex_events.push(ev)).unwrap();
        assert_eq!(codex_out, "Привет от Codex");
        assert_eq!(codex_events.len(), 3);
    }

    #[cfg(unix)]
    #[test]
    fn mock_cli_validates_interactive_consent_cards_for_claude_and_codex() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();

        // 1. Mock Claude с двунаправленным control_request (can_use_tool) -> control_response
        let claude_consent = tmp.path().join("mock-claude-consent");
        std::fs::write(
            &claude_consent,
            r#"#!/usr/bin/env python3
import sys, json
user_line = sys.stdin.readline()
assert '"type": "user"' in user_line or '"type":"user"' in user_line
# Шлём запрос разрешения на Bash
print(json.dumps({
    "type": "control_request",
    "request_id": "perm_42",
    "request": {"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "echo hi"}}
}), flush=True)
resp = json.loads(sys.stdin.readline())
assert resp["type"] == "control_response"
assert resp["response"]["request_id"] == "perm_42"
behavior = resp["response"]["response"]["behavior"]
print(json.dumps({"type": "result", "is_error": False, "result": f"decision={behavior}"}), flush=True)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&claude_consent, std::fs::Permissions::from_mode(0o755)).unwrap();

        let req = LlmRequest {
            prompt: "Выполни команду".into(),
            allow_mcp: true,
            autonomy: "confirm".into(),
            ..Default::default()
        };
        let mut prompted_tools = Vec::new();
        let out_allow = run_claude_interactive_consent(
            command_for_cli_binary(&claude_consent),
            &req,
            crate::consent::AutonomyMode::Confirm,
            &mut |_| {},
            &mut |p| {
                prompted_tools.push((p.tool, p.detail));
                true
            },
        )
        .unwrap();
        assert_eq!(out_allow, "decision=allow");
        assert_eq!(prompted_tools, vec![("Bash".into(), "echo hi".into())]);

        let out_deny = run_claude_interactive_consent(
            command_for_cli_binary(&claude_consent),
            &req,
            crate::consent::AutonomyMode::Confirm,
            &mut |_| {},
            &mut |_| false,
        )
        .unwrap();
        assert_eq!(out_deny, "decision=deny");

        // 2. Mock Codex app-server с server-initiated item/commandExecution/requestApproval
        let codex_app = tmp.path().join("mock-codex-app");
        std::fs::write(
            &codex_app,
            r#"#!/usr/bin/env python3
import sys, json
for line in sys.stdin:
    msg = json.loads(line)
    m = msg.get("method")
    mid = msg.get("id")
    if m == "initialize":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"serverInfo": {"name": "codex"}}}), flush=True)
    elif m == "thread/start":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"thread": {"id": "th_1"}}}), flush=True)
    elif m == "turn/start":
        print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"turn": {"id": "tu_1"}}}), flush=True)
        print(json.dumps({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "item/commandExecution/requestApproval",
            "params": {"approvalId": "ap_1", "command": "mkdir test_dir"}
        }), flush=True)
        ans = json.loads(sys.stdin.readline())
        assert ans["id"] == 99
        dec = ans["result"]["decision"]
        print(json.dumps({"jsonrpc": "2.0", "method": "item/agentMessage/delta", "params": {"delta": f"codex={dec}"}}), flush=True)
        print(json.dumps({"jsonrpc": "2.0", "method": "turn/completed", "params": {"status": "completed"}}), flush=True)
        break
"#,
        )
        .unwrap();
        std::fs::set_permissions(&codex_app, std::fs::Permissions::from_mode(0o755)).unwrap();

        let cfg = LlmConfig {
            provider: "codex".into(),
            model: Some("gpt-5.4".into()),
            effort: Some("medium".into()),
            openai_base_url: None,
            openai_api_key: None,
            proxy: Some("none".into()),
        };
        let mut codex_prompts = Vec::new();
        let codex_allow = run_codex_app_server_cmd(
            command_for_cli_binary(&codex_app),
            &cfg,
            &req,
            crate::consent::AutonomyMode::Confirm,
            &mut |_| {},
            &mut |p| {
                codex_prompts.push((p.tool, p.detail));
                true
            },
        )
        .unwrap();
        assert_eq!(codex_allow, "codex=accept");
        assert_eq!(codex_prompts, vec![("Bash".into(), "mkdir test_dir".into())]);

        let codex_deny = run_codex_app_server_cmd(
            command_for_cli_binary(&codex_app),
            &cfg,
            &req,
            crate::consent::AutonomyMode::Confirm,
            &mut |_| {},
            &mut |_| false,
        )
        .unwrap();
        assert_eq!(codex_deny, "codex=decline");
    }

    #[test]
    #[ignore = "Живая проверка локально установленного Antigravity CLI (agy)"]
    fn live_agy_provider_validation() {
        let cfg = LlmConfig {
            provider: "agy".into(),
            model: Some("gemini-4-neon-low".into()),
            effort: None,
            openai_base_url: None,
            openai_api_key: None,
            proxy: Some("system".into()),
        };
        let check = test_provider_connection(&cfg, Some("agy"));
        assert!(check.ok, "agy handshake failed: {}", check.message);
        let models = list_provider_models(&cfg, Some("agy"));
        assert!(!models.is_empty(), "agy models returned empty list");
        let resp = complete(
            &cfg,
            &LlmRequest {
                system: "Ответь ровно одним словом: OK".into(),
                prompt: "OK?".into(),
                allow_mcp: false,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            resp.text.to_uppercase().contains("OK"),
            "unexpected agy reply: {}",
            resp.text
        );
    }

    #[test]
    fn ollama_body_includes_num_ctx() {
        let msgs = vec![serde_json::json!({"role": "user", "content": "hi"})];
        let body = build_openai_body("qwen3:8b", &msgs, true, true, true);
        assert_eq!(body["options"]["num_ctx"], 32768);
        assert_eq!(body["response_format"]["type"], "json_object");

        let body_no_rf = build_openai_body("qwen3:8b", &msgs, true, false, false);
        assert!(body_no_rf.get("response_format").is_none());
        assert!(body_no_rf.get("options").is_none());
    }

    #[test]
    fn drain_stream_capped_limits_memory_and_drains_rest() {
        let payload = vec![b'x'; 1024 * 1024];
        let mut cursor = std::io::Cursor::new(payload);
        let kept = drain_stream_capped(&mut cursor, 1024);
        assert_eq!(kept.len(), 1024);
        assert!(kept.iter().all(|&b| b == b'x'));
        assert_eq!(cursor.position(), 1024 * 1024);
    }
}
