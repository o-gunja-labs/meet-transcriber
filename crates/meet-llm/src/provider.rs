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

/// Проверить, является ли ошибка провайдера ошибкой авторизации/входа.
/// Используется, чтобы НИКОГДА не спамить интерактивным OAuth-браузером и
/// останавливать фоновые циклы при отсутствии логина.
pub fn is_auth_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    [
        "authentication",
        "unauthenticated",
        "unauthorized",
        "авториз",
        "требуется вход",
        "agy login",
        "agy acp --login",
        "claude login",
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
            .or_else(|| std::env::var("OPENAI_API_KEY").ok())
            .or_else(|| {
                s.extra
                    .get("openai_api_key")
                    .and_then(|v| v.as_str())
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
            model: s.model.clone(),
            effort: s.effort.clone(),
            openai_base_url: s.openai_base_url.clone(),
            openai_api_key: api_key,
            proxy,
        }
    }
}

/// Добавить схему к URL прокси (`http://` по умолчанию), если она не указана.
/// Claude Code и современные HTTP-клиенты отвергают `127.0.0.1:1082` без схемы.
fn normalize_proxy_url(raw: &str, default_scheme: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains("://") {
        Some(trimmed.to_string())
    } else {
        Some(format!("{default_scheme}://{trimmed}"))
    }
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
    match explicit {
        Some(v)
            if v.eq_ignore_ascii_case("off")
                || v.eq_ignore_ascii_case("none")
                || v.eq_ignore_ascii_case("direct") =>
        {
            return None;
        }
        Some(v) if !v.eq_ignore_ascii_case("system") && !v.eq_ignore_ascii_case("auto") => {
            return normalize_proxy_url(v, "http");
        }
        _ => {}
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
    if let Some(raw) = cfg.proxy.as_deref().map(str::trim) {
        if raw.eq_ignore_ascii_case("off")
            || raw.eq_ignore_ascii_case("none")
            || raw.eq_ignore_ascii_case("direct")
        {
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
    }
    if let Some(p) = resolve_proxy(cfg) {
        cmd.env("HTTPS_PROXY", &p)
            .env("HTTP_PROXY", &p)
            .env("https_proxy", &p)
            .env("http_proxy", &p);
        if p.to_ascii_lowercase().starts_with("socks") {
            cmd.env("ALL_PROXY", &p).env("all_proxy", &p);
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
    // Формат реестра может быть `host:port` или `http=1.2.3.4:8080;https=1.2.3.4:8443`
    let picked = if raw.contains('=') {
        raw.split(';')
            .find_map(|entry| {
                let (k, v) = entry.trim().split_once('=')?;
                k.eq_ignore_ascii_case("https").then(|| v.trim().to_string())
            })
            .or_else(|| {
                raw.split(';').find_map(|entry| {
                    let (k, v) = entry.trim().split_once('=')?;
                    k.eq_ignore_ascii_case("http").then(|| v.trim().to_string())
                })
            })?
    } else {
        raw
    };
    if picked.starts_with("http://")
        || picked.starts_with("https://")
        || picked.starts_with("socks")
    {
        Some(picked)
    } else {
        Some(format!("http://{picked}"))
    }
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

/// Найти бинарник CLI в PATH и стандартных пользовательских папках (`~/.local/bin`, `/opt/homebrew/bin` и др.).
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
        dirs.push(home.join(".npm-global").join("bin"));
        dirs.push(home.join(".bun").join("bin"));
        if cfg!(windows) {
            dirs.push(home.join("AppData").join("Roaming").join("npm"));
            dirs.push(home.join("AppData").join("Local").join("Programs").join(name));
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
            let Some(bin) = find_binary("agy") else {
                return Vec::new();
            };
            let mut cmd = Command::new(bin);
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
            ModelOption { id: "gpt-5.4".into(), label: "GPT-5.4".into() },
            ModelOption { id: "o3".into(), label: "o3 (рассуждения)".into() },
            ModelOption { id: "codex-mini".into(), label: "Codex Mini (быстрая)".into() },
        ],
        "openai" => {
            let Some(base) = cfg.openai_base_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                return Vec::new();
            };
            let url = format!("{}/models", base.trim_end_matches('/'));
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
    let is_auto = {
        let p = normalize_provider_alias(&cfg.provider);
        p.is_empty() || p == "auto"
    };
    let t0 = Instant::now();
    info!(provider = %chosen, model = ?cfg.model, "Запрос к ИИ-провайдеру");

    let mut active_provider = chosen.clone();
    let text = match chosen.as_str() {
        "agy" => match run_agy(cfg, req, &mut on_event, &mut on_consent) {
            Ok(t) => {
                clear_agy_auth_failed();
                t
            }
            Err(err) => {
                let err_str = err.to_string();
                if is_auth_error(&err_str) {
                    mark_agy_auth_failed();
                    if is_auto {
                        // В режиме «Авто» при неавторизованном agy сразу пробуем следующий доступный провайдер
                        if let Some(alt) = next_available_provider_after(cfg, "agy") {
                            warn!(
                                from = "agy",
                                to = %alt,
                                "Antigravity CLI не авторизован — в режиме «Авто» переключаюсь на другой провайдер"
                            );
                            active_provider = alt.clone();
                            run_provider_by_id(&alt, cfg, req, &mut on_event, &mut on_consent)?
                        } else {
                            return Err(err);
                        }
                    } else {
                        return Err(err);
                    }
                } else {
                    return Err(err);
                }
            }
        },
        other => run_provider_by_id(other, cfg, req, &mut on_event, &mut on_consent)?,
    };

    Ok(LlmResponse {
        text: text.trim().to_string(),
        provider: active_provider,
        model: cfg.model.clone(),
        elapsed_ms: t0.elapsed().as_millis() as u64,
    })
}

fn run_provider_by_id<FE, FC>(
    provider_id: &str,
    cfg: &LlmConfig,
    req: &LlmRequest,
    on_event: &mut FE,
    on_consent: &mut FC,
) -> Result<String, LlmError>
where
    FE: FnMut(AssistantStreamEvent),
    FC: FnMut(ConsentPrompt) -> bool,
{
    match provider_id {
        "agy" => run_agy(cfg, req, on_event, on_consent),
        "claude" => run_claude(cfg, req, on_event),
        "codex" => run_codex(cfg, req),
        "openai" => {
            let mut chunk_cb = |d: &str| {
                on_event(AssistantStreamEvent::TextDelta {
                    delta: d.to_string(),
                });
            };
            run_openai(cfg, req, &mut chunk_cb)
        }
        _ => Err(LlmError::NoProviderAvailable),
    }
}

fn next_available_provider_after(cfg: &LlmConfig, skip: &str) -> Option<String> {
    detect_providers(cfg)
        .into_iter()
        .find(|p| p.available && p.id != skip)
        .map(|p| p.id)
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
    let providers = detect_providers(cfg);
    // Если agy недавно вернул ошибку авторизации, в режиме auto сначала пробуем другие доступные CLI/API
    if is_agy_auth_on_cooldown() {
        if let Some(alt) = providers.iter().find(|p| p.available && p.id != "agy") {
            return Ok(alt.id.clone());
        }
    }
    for p in providers {
        if p.available {
            return Ok(p.id);
        }
    }
    Err(LlmError::NoProviderAvailable)
}

fn build_http_agent(timeout_secs: u64, proxy: Option<&str>) -> ureq::Agent {
    let mut builder = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout_secs)));
    if let Some(p) = proxy.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(parsed) = ureq::Proxy::new(p) {
            builder = builder.proxy(Some(parsed));
        } else {
            warn!(proxy = %p, "Некорректный URL прокси для OpenAI API — игнорирую");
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

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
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
    let mut cmd = Command::new(bin);
    let session_cwd: PathBuf = if req.allow_mcp {
        // Интерактивный чат: используем реальный `~/.gemini` (все скиллы, плагины, AGENTS.md),
        // не передаём `--include-default-customizations=false`!
        cmd.args(["acp", "--disable-telemetry"]);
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
    let autonomy_mode = crate::consent::AutonomyMode::parse(&req.autonomy);
    apply_proxy_env(&mut cmd, cfg);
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

    // Дренируем stderr, чтобы процесс не заблокировался при большом логе
    let mut stderr_handle = child.0.stderr.take().map(|mut err| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = err.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).trim().to_string()
        })
    });

    let (tx, rx) = mpsc::channel::<String>();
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
                                let touches_excluded = req.kb_exclude.iter().any(|ex| {
                                    let norm = ex.trim().to_lowercase();
                                    !norm.is_empty() && raw_params_str.contains(&norm)
                                });
                                let tc = params.and_then(|p| p.get("toolCall"));
                                let kind = tc
                                    .and_then(|t| t.get("kind"))
                                    .and_then(|k| k.as_str())
                                    .unwrap_or("")
                                    .to_lowercase();
                                let is_write_or_exec = matches!(
                                    kind.as_str(),
                                    "execute" | "edit" | "delete" | "write"
                                );
                                let is_delete = kind == "delete";
                                let permitted = if touches_excluded {
                                    false
                                } else {
                                    match autonomy_mode {
                                        crate::consent::AutonomyMode::Yolo => true,
                                        crate::consent::AutonomyMode::Auto => {
                                            if !is_delete {
                                                true
                                            } else {
                                                let title = tc
                                                    .and_then(|t| t.get("title"))
                                                    .and_then(|s| s.as_str())
                                                    .unwrap_or("Удаление")
                                                    .to_string();
                                                let detail = tc
                                                    .and_then(|t| t.get("rawInput"))
                                                    .map(summarize_json_input)
                                                    .unwrap_or_default();
                                                consent_cb(ConsentPrompt {
                                                    id: uuid::Uuid::new_v4().to_string(),
                                                    tool: if kind.is_empty() { "delete".into() } else { kind.clone() },
                                                    target: title,
                                                    detail,
                                                })
                                            }
                                        }
                                        crate::consent::AutonomyMode::Confirm => {
                                            if !is_write_or_exec {
                                                true
                                            } else {
                                                let title = tc
                                                    .and_then(|t| t.get("title"))
                                                    .and_then(|s| s.as_str())
                                                    .unwrap_or("Действие инструмента")
                                                    .to_string();
                                                let detail = tc
                                                    .and_then(|t| t.get("rawInput"))
                                                    .map(summarize_json_input)
                                                    .unwrap_or_default();
                                                consent_cb(ConsentPrompt {
                                                    id: uuid::Uuid::new_v4().to_string(),
                                                    tool: if kind.is_empty() { "action".into() } else { kind.clone() },
                                                    target: title,
                                                    detail,
                                                })
                                            }
                                        }
                                        crate::consent::AutonomyMode::Readonly => !is_write_or_exec,
                                    }
                                };
                                if permitted {
                                    params
                                        .and_then(|p| p.get("options"))
                                        .and_then(|o| o.as_array())
                                        .and_then(|arr| {
                                            arr.iter().find_map(|opt| {
                                                let okind = opt
                                                    .get("kind")
                                                    .and_then(|v| v.as_str())
                                                    .unwrap_or("");
                                                if okind == "allow_once" || okind == "allow_always" {
                                                    opt.get("optionId")
                                                        .and_then(|v| v.as_str())
                                                        .map(String::from)
                                                } else {
                                                    None
                                                }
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
    let mut cmd = Command::new(bin);
    apply_proxy_env(&mut cmd, cfg);
    // Не даём неинтерактивному дочернему процессу самовольно открывать системный браузер
    cmd.env("NO_BROWSER", "1");
    #[cfg(unix)]
    cmd.env("BROWSER", "/usr/bin/false");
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
    let raw_out = run_cli_with_stdin("agy", cmd, &stdin_line)?;
    parse_agy_stream_json(&raw_out)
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

fn run_claude<FE>(cfg: &LlmConfig, req: &LlmRequest, on_event: &mut FE) -> Result<String, LlmError>
where
    FE: FnMut(AssistantStreamEvent),
{
    let bin = find_binary("claude").ok_or_else(|| LlmError::Exec {
        provider: "claude".into(),
        message: "Бинарник claude не найден в PATH".into(),
    })?;
    let mut cmd = Command::new(bin);
    apply_proxy_env(&mut cmd, cfg);
    let use_stream = req.allow_mcp && !req.json_only;
    if use_stream {
        cmd.args([
            "-p",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            "--no-session-persistence",
        ]);
    } else {
        cmd.args(["-p", "--output-format", "text", "--no-session-persistence"]);
    }
    // Убираем ANTHROPIC_API_KEY, чтобы использовалась OAuth-подписка пользователя (как в 0.6.x)
    cmd.env_remove("ANTHROPIC_API_KEY");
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
                cmd.args(["--permission-mode", "auto"]);
            }
            crate::consent::AutonomyMode::Readonly => {
                cmd.args([
                    "--permission-mode",
                    "default",
                    "--disallowedTools",
                    "Bash,Edit,Write,NotebookEdit",
                ]);
            }
            crate::consent::AutonomyMode::Confirm => {
                cmd.args([
                    "--permission-mode",
                    "default",
                    "--disallowedTools",
                    "Bash,Edit,Write,NotebookEdit",
                ]);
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
    if use_stream {
        run_claude_stream_json(cmd, req.prompt.trim(), on_event)
    } else {
        run_cli_with_stdin("claude", cmd, req.prompt.trim())
    }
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
    let mut stderr_handle = child.0.stderr.take().map(|mut err| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = err.read_to_end(&mut buf);
            String::from_utf8_lossy(&buf).trim().to_string()
        })
    });

    let (tx, rx) = mpsc::channel::<String>();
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

fn run_codex(cfg: &LlmConfig, req: &LlmRequest) -> Result<String, LlmError> {
    let bin = find_binary("codex").ok_or_else(|| LlmError::Exec {
        provider: "codex".into(),
        message: "Бинарник codex не найден в PATH".into(),
    })?;
    let mut cmd = Command::new(bin);
    apply_proxy_env(&mut cmd, cfg);
    cmd.args(["exec", "--skip-git-repo-check"]);
    if let Some(cwd) = req.cwd.as_ref().filter(|d| d.is_dir()) {
        cmd.args(["-C", &cwd.to_string_lossy()]);
    }
    if req.allow_mcp {
        for dir in &req.add_dirs {
            if dir.is_dir() {
                cmd.args(["--add-dir", &dir.to_string_lossy()]);
            }
        }
        match crate::consent::AutonomyMode::parse(&req.autonomy) {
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
        cmd.args(["--sandbox", "read-only"]);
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
            cmd.args(["-c", &format!("model_reasoning_effort={eff}")]);
        }
    }
    cmd.arg("-");
    run_cli_with_stdin("codex", cmd, &combine_prompt(req))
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
    let mut child = cmd
        .stdin(stdin_cfg)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| LlmError::Exec {
            provider: provider.into(),
            message: e.to_string(),
        })?;

    // Дренируем stdout и stderr в отдельных потоках, чтобы большой вывод не заблокировал пайп во время try_wait.
    let stdout_handle = child.stdout.take().map(|mut out| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = out.read_to_end(&mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|mut err| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = err.read_to_end(&mut buf);
            buf
        })
    });

    if let (Some(data), Some(mut stdin)) = (input, child.stdin.take()) {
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
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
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
                let _ = child.kill();
                let _ = child.wait();
                return Err(LlmError::Exec {
                    provider: provider.into(),
                    message: e.to_string(),
                });
            }
        }
    };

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

    let url = if base.ends_with("/chat/completions") {
        base.to_string()
    } else {
        format!("{}/chat/completions", base.trim_end_matches('/'))
    };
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
                if use_stream {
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
                return json
                    .pointer("/choices/0/message/content")
                    .and_then(|v| v.as_str())
                    .map(String::from)
                    .ok_or_else(|| LlmError::Exec {
                        provider: "openai".into(),
                        message: "Пустой ответ от OpenAI-совместимого API".into(),
                    });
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
        // "system" никогда не возвращается буквально строкой "system"
        assert_ne!(resolve_proxy_url(Some("system")).as_deref(), Some("system"));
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
}
