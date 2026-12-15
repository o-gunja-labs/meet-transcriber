//! Единый интерфейс ИИ-провайдеров Meet 1.0:
//! Antigravity (`agy`), Claude Code (`claude`), Codex (`codex`) и OpenAI-совместимые API (Ollama, LM Studio, OpenAI).

use meet_core::settings::LlmSettings;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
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
    let chosen = resolve_provider(cfg)?;
    let t0 = Instant::now();
    info!(provider = %chosen, model = ?cfg.model, "Запрос к ИИ-провайдеру");

    let text = match chosen.as_str() {
        "agy" => run_agy(cfg, req)?,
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

fn run_agy(cfg: &LlmConfig, req: &LlmRequest) -> Result<String, LlmError> {
    let bin = find_binary("agy").ok_or_else(|| LlmError::Exec {
        provider: "agy".into(),
        message: "Бинарник agy не найден в PATH".into(),
    })?;
    let prompt = combine_prompt(req);
    let mut cmd = Command::new(bin);
    // Передаём промпт исключительно через stdin (NDJSON stream-json), чтобы не превышать
    // лимит argv на Windows (~32 КБ) и не светить расшифровку в списке процессов `ps`.
    cmd.args([
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--disable-slash-commands",
        "--print-timeout",
        "240s",
        "--settings",
        r#"{"toolPermission":"strict","permissions":{"deny":["command(*)","write_file(*)"]}}"#,
    ]);
    if let Some(m) = cfg.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cmd.args(["--model", m]);
    }
    if let Some(e) = cfg.effort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cmd.args(["--effort", e]);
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
