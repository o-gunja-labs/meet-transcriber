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
        Self {
            provider: s.provider.clone(),
            model: s.model.clone(),
            effort: s.effort.clone(),
            openai_base_url: s.openai_base_url.clone(),
            openai_api_key: api_key,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LlmRequest {
    pub system: String,
    pub prompt: String,
    pub json_only: bool,
    /// Подключать ли пользовательские MCP-серверы (для чата ассистента — `true`,
    /// для фоновых текстовых задач итогов/анализа — `false`).
    pub allow_mcp: bool,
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
            let agent = build_http_agent(HTTP_MODELS_TIMEOUT_SECS);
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
    let chosen = resolve_provider(cfg)?;
    let t0 = Instant::now();
    info!(provider = %chosen, model = ?cfg.model, "Запрос к ИИ-провайдеру");

    let text = match chosen.as_str() {
        "agy" => run_agy(cfg, req, &mut on_chunk)?,
        "claude" => run_claude(cfg, req)?,
        "codex" => run_codex(cfg, req)?,
        "openai" => run_openai(cfg, req)?,
        _ => return Err(LlmError::NoProviderAvailable),
    };

    Ok(LlmResponse {
        text: text.trim().to_string(),
        provider: chosen,
        model: cfg.model.clone(),
        elapsed_ms: t0.elapsed().as_millis() as u64,
    })
}

fn normalize_provider_alias(raw: &str) -> String {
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

fn build_http_agent(timeout_secs: u64) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .build();
    ureq::Agent::new_with_config(config)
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

fn run_agy<F>(cfg: &LlmConfig, req: &LlmRequest, on_chunk: &mut F) -> Result<String, LlmError>
where
    F: FnMut(&str),
{
    let bin = find_binary("agy").ok_or_else(|| LlmError::Exec {
        provider: "agy".into(),
        message: "Бинарник agy не найден в PATH".into(),
    })?;

    match run_agy_acp(&bin, cfg, req, on_chunk) {
        Ok(text) => Ok(text),
        Err(acp_err) => {
            let msg = acp_err.to_string();
            // Ошибки авторизации или таймаута самой генерации возвращаем напрямую
            if msg.contains("Authentication")
                || msg.contains("авториз")
                || msg.contains("таймаут")
            {
                return Err(acp_err);
            }
            warn!(error = %msg, "agy acp недоступен, переключаюсь на stream-json");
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

/// Быстрый запуск `agy acp`: для фоновых задач без MCP, для чата — с живыми MCP пользователя
/// (недоступные хосты отсекаются за ≤650 мс) и со стримингом чанков через `agent_message_chunk`.
fn run_agy_acp<F>(
    bin: &std::path::Path,
    cfg: &LlmConfig,
    req: &LlmRequest,
    on_chunk: &mut F,
) -> Result<String, LlmError>
where
    F: FnMut(&str),
{
    let (clean_dir, cli_name) = ensure_clean_agy_dir(req.allow_mcp)?;
    let clean_dir_str = clean_dir.to_string_lossy().into_owned();

    let mut cmd = Command::new(bin);
    cmd.args([
        "acp",
        "--gemini-dir",
        &clean_dir_str,
        "--cli_dir_name",
        cli_name,
        "--disable-telemetry",
        "--include-default-customizations=false",
    ]);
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
                             chunk_cb: &mut F|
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

                    // Обрабатываем запросы разрешений: для чата разрешаем MCP/чтение,
                    // а команды и запись файлов всегда отклоняем в strict-режиме
                    if val.get("method").and_then(|m| m.as_str()) == Some("session/request_permission")
                    {
                        if let Some(req_id) = val.get("id") {
                            let allow_option = if req.allow_mcp {
                                let kind = val
                                    .get("params")
                                    .and_then(|p| p.get("toolCall"))
                                    .and_then(|t| t.get("kind"))
                                    .and_then(|k| k.as_str())
                                    .unwrap_or("");
                                let is_destructive = matches!(
                                    kind.to_lowercase().as_str(),
                                    "execute" | "edit" | "delete" | "write"
                                );
                                if !is_destructive {
                                    val.get("params")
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

                    // Стриминг фрагментов ответа
                    if let Some(update) = val.get("params").and_then(|p| p.get("update")) {
                        if update.get("sessionUpdate").and_then(|s| s.as_str())
                            == Some("agent_message_chunk")
                        {
                            if let Some(delta) = update
                                .get("content")
                                .and_then(|c| c.get("text"))
                                .and_then(|t| t.as_str())
                            {
                                if !delta.is_empty() {
                                    full_text.push_str(delta);
                                    chunk_cb(delta);
                                }
                            }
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
                                    message: "Требуется вход в Antigravity CLI (выполните `agy login`)."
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
    let init_resp = recv_until_id(1, &mut stdin, &mut dummy, on_chunk)?;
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
            "params": { "cwd": clean_dir_str, "mcpServers": mcp_servers }
        }),
    )?;
    let new_resp = recv_until_id(2, &mut stdin, &mut dummy, on_chunk)?;
    let session_id = new_resp
        .get("result")
        .and_then(|r| r.get("sessionId"))
        .and_then(|s| s.as_str())
        .ok_or_else(|| LlmError::Exec {
            provider: "agy".into(),
            message: "agy acp не вернул sessionId".into(),
        })?
        .to_string();

    // 3. Выбор модели
    if let Some(m) = cfg.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        send_acp_rpc(
            &mut stdin,
            &serde_json::json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "session/set_model",
                "params": { "sessionId": session_id, "modelId": m }
            }),
        )?;
        let _ = recv_until_id(3, &mut stdin, &mut dummy, on_chunk);
    }

    // 4. Уровень рассуждений (только если модель сама не фиксирует уровень)
    if let Some(effort) = cfg.effort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        if !model_has_effort_suffix(cfg.model.as_deref()) {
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
                let _ = recv_until_id(4, &mut stdin, &mut dummy, on_chunk);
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
    recv_until_id(5, &mut stdin, &mut full_text, on_chunk)?;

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
    Ok(full_text)
}

fn run_agy_stream_json(
    bin: &std::path::Path,
    cfg: &LlmConfig,
    req: &LlmRequest,
) -> Result<String, LlmError> {
    let prompt = combine_prompt(req);
    let mut cmd = Command::new(bin);
    cmd.args([
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--disable-slash-commands",
        "--print-timeout",
        "240s",
        "--settings",
        r#"{"toolPermission":"strict","permissions":{"deny":["command(*)","write_file(*)","mcp(*)"]}}"#,
    ]);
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
        return Ok(resp);
    }
    if !saw_json_event && !raw.trim().is_empty() {
        return Ok(raw.to_string());
    }
    Err(LlmError::Exec {
        provider: "agy".into(),
        message: "Пустой ответ от agy (событие result не получено)".into(),
    })
}

fn run_claude(cfg: &LlmConfig, req: &LlmRequest) -> Result<String, LlmError> {
    let bin = find_binary("claude").ok_or_else(|| LlmError::Exec {
        provider: "claude".into(),
        message: "Бинарник claude не найден в PATH".into(),
    })?;
    let mut cmd = Command::new(bin);
    cmd.args([
        "-p",
        "--output-format",
        "text",
        "--tools",
        "",
        "--no-session-persistence",
    ]);
    // Убираем ANTHROPIC_API_KEY, чтобы использовалась OAuth-подписка пользователя (как в 0.6.x)
    cmd.env_remove("ANTHROPIC_API_KEY");
    cmd.env_remove("CLAUDECODE");
    if !req.system.trim().is_empty() {
        cmd.args(["--system-prompt", req.system.trim()]);
    }
    if let Some(m) = cfg.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cmd.args(["--model", m]);
    }
    run_cli_with_stdin("claude", cmd, req.prompt.trim())
}

fn run_codex(cfg: &LlmConfig, req: &LlmRequest) -> Result<String, LlmError> {
    let bin = find_binary("codex").ok_or_else(|| LlmError::Exec {
        provider: "codex".into(),
        message: "Бинарник codex не найден в PATH".into(),
    })?;
    let mut cmd = Command::new(bin);
    cmd.args(["exec", "-"]);
    if let Some(m) = cfg.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cmd.args(["--model", m]);
    }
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

fn run_openai(cfg: &LlmConfig, req: &LlmRequest) -> Result<String, LlmError> {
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

    let agent = build_http_agent(HTTP_TIMEOUT_SECS);
    let mut use_response_format = req.json_only;
    let mut attempt = 0u32;

    let raw = loop {
        let body = build_openai_body(model, &messages, req.json_only, use_response_format, is_ollama);
        let payload =
            serde_json::to_string(&body).map_err(|e| LlmError::InvalidJson(e.to_string()))?;

        let mut request = agent.post(&url).header("Content-Type", "application/json");
        if let Some(key) = cfg.openai_api_key.as_deref().filter(|k| !k.is_empty()) {
            request = request.header("Authorization", &format!("Bearer {key}"));
        }

        match request.send(payload) {
            Ok(mut resp) => {
                break resp.body_mut().read_to_string().map_err(|e| LlmError::Exec {
                    provider: "openai".into(),
                    message: e.to_string(),
                })?;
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
    };

    let json: serde_json::Value = serde_json::from_str(&raw).map_err(|e| LlmError::Exec {
        provider: "openai".into(),
        message: e.to_string(),
    })?;

    json.pointer("/choices/0/message/content")
        .and_then(|v| v.as_str())
        .map(String::from)
        .ok_or_else(|| LlmError::Exec {
            provider: "openai".into(),
            message: "Пустой ответ от OpenAI-совместимого API".into(),
        })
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
        };
        assert_eq!(resolve_provider(&cfg1).unwrap(), "claude");

        let cfg2 = LlmConfig {
            provider: " OpenAI-Compatible ".into(),
            model: None,
            effort: None,
            openai_base_url: None,
            openai_api_key: None,
        };
        assert_eq!(resolve_provider(&cfg2).unwrap(), "openai");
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
