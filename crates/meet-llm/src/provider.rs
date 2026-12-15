//! Единый интерфейс ИИ-провайдеров Meet 1.0:
//! Antigravity (`agy`), Claude Code (`claude`), Codex (`codex`) и OpenAI-совместимые API (Ollama, LM Studio, OpenAI).

use meet_core::settings::LlmSettings;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Instant;
use thiserror::Error;
use tracing::info;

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
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty() && s != "auto")
        .or_else(|| resolve_provider(cfg).ok())
        .unwrap_or_else(|| "agy".into());

    match prov.as_str() {
        "agy" => {
            let Some(bin) = find_binary("agy") else {
                return Vec::new();
            };
            let Ok(out) = Command::new(bin).arg("models").output() else {
                return Vec::new();
            };
            let stdout = String::from_utf8_lossy(&out.stdout);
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
            let mut req = ureq::get(&url);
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

fn resolve_provider(cfg: &LlmConfig) -> Result<String, LlmError> {
    let pref = cfg.provider.trim().to_lowercase();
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
    cmd.args([
        "--output-format",
        "text",
        "--disable-slash-commands",
        "--settings",
        r#"{"toolPermission":"strict","permissions":{"deny":["command(*)","write_file(*)"]}}"#,
    ]);
    if let Some(m) = cfg.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cmd.args(["--model", m]);
    }
    if let Some(e) = cfg.effort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        cmd.args(["--effort", e]);
    }
    cmd.arg(format!("--print={prompt}"));
    // У agy --print промпт передаётся аргументом, stdin закрываем сразу
    let output = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| LlmError::Exec {
            provider: "agy".into(),
            message: e.to_string(),
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        return Err(LlmError::Exec {
            provider: "agy".into(),
            message: if msg.is_empty() {
                format!("Код выхода {}", output.status)
            } else {
                msg
            },
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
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

fn run_cli_with_stdin(provider: &str, mut cmd: Command, input: &str) -> Result<String, LlmError> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| LlmError::Exec {
            provider: provider.into(),
            message: e.to_string(),
        })?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(input.as_bytes())?;
    }

    let output = child.wait_with_output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let msg = if !stderr.is_empty() { stderr } else { stdout };
        return Err(LlmError::Exec {
            provider: provider.into(),
            message: if msg.is_empty() {
                format!("Код выхода {}", output.status)
            } else {
                msg
            },
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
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

    let mut body = serde_json::json!({
        "model": model,
        "messages": messages,
        "temperature": if req.json_only { 0.1 } else { 0.3 },
    });
    if req.json_only {
        body["response_format"] = serde_json::json!({ "type": "json_object" });
    }

    let mut request = ureq::post(&url).header("Content-Type", "application/json");
    if let Some(key) = cfg.openai_api_key.as_deref().filter(|k| !k.is_empty()) {
        request = request.header("Authorization", &format!("Bearer {key}"));
    }

    let payload = serde_json::to_string(&body).map_err(|e| LlmError::InvalidJson(e.to_string()))?;
    let mut resp = request.send(payload).map_err(|e| LlmError::Exec {
        provider: "openai".into(),
        message: e.to_string(),
    })?;
    let raw = resp.body_mut().read_to_string().map_err(|e| LlmError::Exec {
        provider: "openai".into(),
        message: e.to_string(),
    })?;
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

/// Извлечь JSON-объект или массив из ответа LLM (с учётом обёртки ```json ... ```).
pub fn extract_json_block(raw: &str) -> Result<serde_json::Value, LlmError> {
    let trimmed = raw.trim();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
        return Ok(v);
    }
    // Ищем кодовый блок ```json ... ``` или ``` ... ```
    if let Some(start) = trimmed.find("```") {
        let rest = &trimmed[start + 3..];
        let body = rest.find('\n').map(|i| &rest[i + 1..]).unwrap_or(rest);
        if let Some(end) = body.find("```") {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(body[..end].trim()) {
                return Ok(v);
            }
        }
    }
    // Запасной путь: от первой '{' до последней '}'
    if let (Some(a), Some(b)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if b > a {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&trimmed[a..=b]) {
                return Ok(v);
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
}
