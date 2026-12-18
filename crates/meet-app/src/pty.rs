//! Встроенный PTY-терминал агента (`xterm.js` + `portable-pty`) внутри карточки встречи.
//!
//! Запускает интерактивный CLI (`claude`, `agy`, `codex` или системную оболочку `shell`)
//! в папке выбранной встречи с подготовленным `transcript.md`, очищенными метками
//! родительской сессии (`SESSION_MARKERS`) и переменными локального API Meet.

use meet_core::{AppPaths, Settings, Transcript};
use meet_llm::detect_providers;
use meet_llm::LlmConfig;
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tracing::{info, warn};
use uuid::Uuid;

/// Инструкция агенту в контексте папки встречи.
pub const AGENT_PROMPT: &str = "Ты помогаешь разобрать встречу. В текущей папке \
transcript.md — расшифровка с именами и таймкодами, summary.md — итоги (если есть), \
analysis.json — разметка встречи (если есть): типы и важность реплик, главы, наблюдения, \
категория и название; issues — задачи Jira, названные в речи. \
База знаний (если подключена) — только для чтения; не изменяй её файлы без явной просьбы.";

/// Метки чужого сеанса Claude Code / Codex, унаследованные оболочкой.
/// Удаляем их, чтобы вложенный агент в карточке встречи корректно сохранял свой сеанс.
pub const SESSION_MARKERS: [&str; 18] = [
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_SESSION_ID",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_BRIDGE_SESSION_ID",
    "CLAUDE_CODE_HOST_SESSION_ID",
    "CLAUDE_CODE_EVAL_INTERVIEW_SESSION",
    "CLAUDE_PID",
    "CLAUDE_EFFORT",
    "AI_AGENT",
    "CODEX_SANDBOX",
    "CODEX_SANDBOX_NETWORK_DISABLED",
];

const MIN_COLS: u16 = 20;
const MAX_COLS: u16 = 500;
const MIN_ROWS: u16 = 5;
const MAX_ROWS: u16 = 300;
const EXIT_GRACE: Duration = Duration::from_millis(150);

struct PtySession {
    recording_id: String,
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
}

#[derive(Clone, Default)]
pub struct PtyManager {
    sessions: Arc<Mutex<HashMap<String, PtySession>>>,
}

impl PtyManager {
    pub fn new() -> Self {
        Self::default()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn spawn(
        &self,
        app: AppHandle,
        recording_id: String,
        folder: PathBuf,
        provider: &str,
        cols: u16,
        rows: u16,
        resume: bool,
        paths: &AppPaths,
        settings: &Settings,
    ) -> Result<String, String> {
        if !folder.is_dir() {
            return Err("Папка встречи не найдена".into());
        }

        // Гарантируем наличие читаемого transcript.md рядом с transcript.json
        ensure_transcript_md(&folder);

        let cols = cols.clamp(MIN_COLS, MAX_COLS);
        let rows = rows.clamp(MIN_ROWS, MAX_ROWS);

        let cmd = build_agent_command(provider, &folder, resume, paths, settings)?;

        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("Не удалось открыть псевдотерминал: {e}"))?;

        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("Не удалось запустить процесс агента: {e}"))?;
        drop(pair.slave);

        let killer = child.clone_killer();
        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| format!("Не удалось подключиться к выводу терминала: {e}"))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| format!("Не удалось подключиться к вводу терминала: {e}"))?;

        let session_id = Uuid::new_v4().simple().to_string();
        if let Ok(mut map) = self.sessions.lock() {
            map.insert(
                session_id.clone(),
                PtySession {
                    recording_id: recording_id.clone(),
                    master: pair.master,
                    writer,
                    killer,
                },
            );
        }

        info!(session_id = %session_id, recording_id = %recording_id, provider = %provider, "Запущен PTY-терминал агента");

        // Поток чтения вывода PTY -> событие `pty:data` с аккуратной склейкой UTF-8
        let app_read = app.clone();
        let sid_read = session_id.clone();
        thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let mut pending: Vec<u8> = Vec::new();
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        pending.extend_from_slice(&buf[..n]);
                        let text = drain_valid_utf8(&mut pending);
                        if !text.is_empty() {
                            let _ = app_read.emit(
                                "pty:data",
                                serde_json::json!({
                                    "session_id": sid_read,
                                    "data": text,
                                }),
                            );
                        }
                    }
                    Err(_) => break,
                }
            }
            if !pending.is_empty() {
                let tail = String::from_utf8_lossy(&pending).into_owned();
                let _ = app_read.emit(
                    "pty:data",
                    serde_json::json!({
                        "session_id": sid_read,
                        "data": tail,
                    }),
                );
            }
        });

        // Поток ожидания завершения процесса -> событие `pty:exit`
        let sessions_wait = self.sessions.clone();
        let sid_wait = session_id.clone();
        thread::spawn(move || {
            let code = child
                .wait()
                .ok()
                .map(|st| st.exit_code() as i32)
                .unwrap_or(-1);
            thread::sleep(EXIT_GRACE);
            if let Ok(mut map) = sessions_wait.lock() {
                map.remove(&sid_wait);
            }
            let _ = app.emit(
                "pty:exit",
                serde_json::json!({
                    "session_id": sid_wait,
                    "code": code,
                }),
            );
        });

        Ok(session_id)
    }

    pub fn write(&self, session_id: &str, data: &str) -> Result<(), String> {
        let mut map = self.sessions.lock().map_err(|e| e.to_string())?;
        let sess = map
            .get_mut(session_id)
            .ok_or_else(|| "Сессия терминала уже завершена".to_string())?;
        sess.writer
            .write_all(data.as_bytes())
            .and_then(|_| sess.writer.flush())
            .map_err(|e| format!("Ошибка записи в терминал: {e}"))
    }

    pub fn resize(&self, session_id: &str, cols: u16, rows: u16) -> Result<(), String> {
        let map = self.sessions.lock().map_err(|e| e.to_string())?;
        let Some(sess) = map.get(session_id) else {
            return Ok(());
        };
        let cols = cols.clamp(MIN_COLS, MAX_COLS);
        let rows = rows.clamp(MIN_ROWS, MAX_ROWS);
        sess.master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| format!("Ошибка изменения размера терминала: {e}"))
    }

    pub fn kill(&self, session_id: &str) {
        let removed = self
            .sessions
            .lock()
            .ok()
            .and_then(|mut map| map.remove(session_id));
        if let Some(mut sess) = removed {
            if let Err(e) = sess.killer.kill() {
                warn!(session_id = %session_id, error = %e, "Не удалось завершить процесс PTY");
            }
        }
    }

    /// Остановить все активные PTY-сессии, открытые в папке конкретной записи
    /// (нужно перед удалением/объединением записи, особенно на Windows).
    pub fn kill_for_recording(&self, recording_id: &str) {
        let ids: Vec<String> = self
            .sessions
            .lock()
            .ok()
            .map(|map| {
                map.iter()
                    .filter(|(_, s)| s.recording_id == recording_id)
                    .map(|(id, _)| id.clone())
                    .collect()
            })
            .unwrap_or_default();
        for id in ids {
            self.kill(&id);
        }
    }

    pub fn kill_all(&self) {
        let all: Vec<PtySession> = self
            .sessions
            .lock()
            .ok()
            .map(|mut map| map.drain().map(|(_, s)| s).collect())
            .unwrap_or_default();
        for mut s in all {
            let _ = s.killer.kill();
        }
    }
}

fn resolve_provider_bin(id: &str, settings: &Settings) -> Option<String> {
    let cfg = LlmConfig::from(&settings.llm);
    detect_providers(&cfg)
        .into_iter()
        .find(|p| p.id == id && p.available)
        .and_then(|p| p.binary_path)
}

fn default_user_shell() -> (String, Vec<&'static str>) {
    #[cfg(target_os = "windows")]
    {
        if which_simple("pwsh.exe").is_some() {
            return ("pwsh.exe".into(), vec!["-NoLogo"]);
        }
        if which_simple("powershell.exe").is_some() {
            return ("powershell.exe".into(), vec!["-NoLogo"]);
        }
        ("cmd.exe".into(), Vec::new())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let sh = std::env::var("SHELL")
            .ok()
            .filter(|s| !s.trim().is_empty() && Path::new(s).is_file())
            .unwrap_or_else(|| "/bin/zsh".into());
        (sh, vec!["-l"])
    }
}

#[cfg(target_os = "windows")]
fn which_simple(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let p = dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn command_builder_for_bin(bin: String) -> CommandBuilder {
    #[cfg(target_os = "windows")]
    {
        let ext = Path::new(&bin)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase());
        if matches!(ext.as_deref(), Some("cmd" | "bat")) {
            let mut c = CommandBuilder::new("cmd.exe");
            c.arg("/C");
            c.arg(&bin);
            return c;
        }
    }
    CommandBuilder::new(bin)
}

fn build_agent_command(
    provider: &str,
    folder: &Path,
    resume: bool,
    paths: &AppPaths,
    settings: &Settings,
) -> Result<CommandBuilder, String> {
    let kb_dir = settings.knowledge_dir().filter(|p| p.is_dir());
    let mut cmd = match provider.trim().to_lowercase().as_str() {
        "claude" | "claude-code" => {
            let bin = resolve_provider_bin("claude", settings).ok_or_else(|| {
                "Claude Code не найден в PATH. Установите `claude` или выберите другую оболочку."
                    .to_string()
            })?;
            let mut c = command_builder_for_bin(bin);
            c.args(["--append-system-prompt", AGENT_PROMPT]);
            if let Some(ref kb) = kb_dir {
                c.args(["--add-dir", &kb.to_string_lossy()]);
            }
            if resume {
                c.arg("--continue");
            }
            if std::env::var("ANTHROPIC_BASE_URL")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .is_none()
            {
                c.env_remove("ANTHROPIC_API_KEY");
            }
            c
        }
        "agy" => {
            let bin = resolve_provider_bin("agy", settings).ok_or_else(|| {
                "Antigravity CLI (`agy`) не найден в PATH. Установите `agy` или выберите другую оболочку."
                    .to_string()
            })?;
            let mut c = command_builder_for_bin(bin);
            if let Some(ref kb) = kb_dir {
                c.args(["--add-dir", &kb.to_string_lossy()]);
            }
            c
        }
        "codex" => {
            let bin = resolve_provider_bin("codex", settings).ok_or_else(|| {
                "OpenAI Codex (`codex`) не найден в PATH. Установите `codex` или выберите другую оболочку."
                    .to_string()
            })?;
            let mut c = command_builder_for_bin(bin);
            let quoted_prompt = serde_json::to_string(AGENT_PROMPT)
                .unwrap_or_else(|_| format!("\"{}\"", AGENT_PROMPT.replace('"', "'")));
            c.args(["-c", &format!("developer_instructions={quoted_prompt}")]);
            if let Some(ref kb) = kb_dir {
                c.args(["--add-dir", &kb.to_string_lossy()]);
            }
            c
        }
        "shell" | "terminal" => {
            let (sh, args) = default_user_shell();
            let mut c = CommandBuilder::new(sh);
            for a in args {
                c.arg(a);
            }
            c
        }
        other => return Err(format!("Неизвестный режим терминала: {other}")),
    };

    cmd.cwd(folder);
    sanitize_pty_env(&mut cmd, folder, paths, settings);
    Ok(cmd)
}

fn sanitize_pty_env(
    cmd: &mut CommandBuilder,
    folder: &Path,
    paths: &AppPaths,
    settings: &Settings,
) {
    for marker in SESSION_MARKERS {
        cmd.env_remove(marker);
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    if let Some(id) = folder.file_name().and_then(|s| s.to_str()) {
        cmd.env("MEET_RECORDING_ID", id);
    }
    cmd.env("MEET_RECORDING_FOLDER", folder.to_string_lossy().as_ref());
    if settings.developer.http_api_enabled {
        let port = settings.developer.http_api_port;
        cmd.env("MEET_API_URL", format!("http://127.0.0.1:{port}"));
        let token_file = paths.data_dir.join("api.token");
        if token_file.is_file() {
            cmd.env("MEET_API_TOKEN_FILE", token_file.to_string_lossy().as_ref());
        }
    }
    if meet_llm::is_proxy_disabled(settings.llm.proxy.as_deref()) {
        for key in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "http_proxy",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
        ] {
            cmd.env_remove(key);
        }
    } else if let Some(proxy) = meet_llm::resolve_proxy_url(settings.llm.proxy.as_deref()) {
        cmd.env("HTTP_PROXY", &proxy);
        cmd.env("HTTPS_PROXY", &proxy);
        cmd.env("http_proxy", &proxy);
        cmd.env("https_proxy", &proxy);
        if proxy.to_ascii_lowercase().starts_with("socks") {
            cmd.env("ALL_PROXY", &proxy);
            cmd.env("all_proxy", &proxy);
        } else {
            cmd.env_remove("ALL_PROXY");
            cmd.env_remove("all_proxy");
        }
    }
}

/// Создать или актуализировать читаемый `transcript.md` из `transcript.json`.
fn ensure_transcript_md(folder: &Path) {
    let md_path = folder.join("transcript.md");
    let tr_path = folder.join("transcript.json");
    if md_path.is_file() {
        let md_mtime = fs::metadata(&md_path).and_then(|m| m.modified()).ok();
        let tr_mtime = fs::metadata(&tr_path).and_then(|m| m.modified()).ok();
        if let (Some(md_t), Some(tr_t)) = (md_mtime, tr_mtime) {
            if md_t >= tr_t {
                return;
            }
        } else {
            return;
        }
    }
    let Ok(raw) = fs::read_to_string(&tr_path) else {
        return;
    };
    let Ok(tr) = serde_json::from_str::<Transcript>(&raw) else {
        return;
    };
    if tr.segments.is_empty() {
        return;
    }
    let mut out = String::from("# Расшифровка встречи\n\n");
    for seg in &tr.segments {
        let mins = (seg.start / 60.0).floor() as u64;
        let secs = (seg.start % 60.0).floor() as u64;
        let spk = if seg.speaker.trim().is_empty() {
            "Спикер"
        } else {
            seg.speaker.trim()
        };
        out.push_str(&format!("[{mins:02}:{secs:02}] **{spk}:** {}\n", seg.text.trim()));
    }
    let _ = fs::write(&md_path, out);
}

/// Извлечь максимальный валидный UTF-8 префикс из `buf`, оставив неполные хвостовые байты
/// многобайтного символа (например, кириллицы) до следующего `read()`.
pub(crate) fn drain_valid_utf8(buf: &mut Vec<u8>) -> String {
    match std::str::from_utf8(buf) {
        Ok(valid) => {
            let out = valid.to_string();
            buf.clear();
            out
        }
        Err(err) => {
            let valid_up_to = err.valid_up_to();
            let mut out = String::new();
            if valid_up_to > 0 {
                if let Ok(prefix) = std::str::from_utf8(&buf[..valid_up_to]) {
                    out.push_str(prefix);
                }
            }
            if let Some(error_len) = err.error_len() {
                // По-настоящему битая последовательность — заменяем и двигаемся дальше
                out.push('\u{FFFD}');
                buf.drain(..valid_up_to + error_len);
                if !buf.is_empty() {
                    out.push_str(&drain_valid_utf8(buf));
                }
            } else {
                // Неполный многобайтный символ в конце чанка — ждём следующий пакет
                buf.drain(..valid_up_to);
            }
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_stream_decoder_preserves_split_cyrillic() {
        let bytes = "Привет, мир!".as_bytes();
        let mut buf = Vec::new();
        // Режем прямо посередине 2-байтного символа «П»
        buf.extend_from_slice(&bytes[..1]);
        assert_eq!(drain_valid_utf8(&mut buf), "");
        assert_eq!(buf.len(), 1);

        buf.extend_from_slice(&bytes[1..5]);
        let part1 = drain_valid_utf8(&mut buf);
        buf.extend_from_slice(&bytes[5..]);
        let part2 = drain_valid_utf8(&mut buf);

        assert_eq!(format!("{part1}{part2}"), "Привет, мир!");
        assert!(buf.is_empty());
    }

    #[test]
    fn session_markers_contains_claude_and_codex_guards() {
        assert!(SESSION_MARKERS.contains(&"CLAUDECODE"));
        assert!(SESSION_MARKERS.contains(&"CLAUDE_CODE_CHILD_SESSION"));
        assert!(SESSION_MARKERS.contains(&"CODEX_SANDBOX"));
        assert_eq!(SESSION_MARKERS.len(), 18);
    }
}
