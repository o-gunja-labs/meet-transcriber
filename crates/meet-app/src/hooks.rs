//! Исполнение пользовательских хуков (`hooks` в `config.json`).
//!
//! 100% обратная совместимость с 0.6.8 (`post_record`, `command`, `prompt`, `recurring_window`,
//! `recurring_prompt`, плейсхолдеры `{folder}`, `{project}`, `{date}`, `{prompt}` с экранированием
//! для Windows Terminal / PowerShell) + расширение:
//! - события `post_transcribe` и `post_summary`;
//! - дополнительные плейсхолдеры `{id}`, `{title}`, `{event}`;
//! - переменные окружения `MEET_EVENT`, `MEET_RECORDING_*`, `MEET_API_URL`, `MEET_API_TOKEN_FILE`;
//! - журнал последних запусков и тестовый прогон из настроек.

use meet_core::settings::HooksSettings;
use meet_core::{AppPaths, Settings};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use tracing::{info, warn};

#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookEvent {
    PostRecord,
    PostTranscribe,
    PostSummary,
}

impl HookEvent {
    pub fn as_str(self) -> &'static str {
        match self {
            HookEvent::PostRecord => "post_record",
            HookEvent::PostTranscribe => "post_transcribe",
            HookEvent::PostSummary => "post_summary",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "post_transcribe" | "transcribe" => HookEvent::PostTranscribe,
            "post_summary" | "summary" => HookEvent::PostSummary,
            _ => HookEvent::PostRecord,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct HookRunReport {
    pub event: String,
    pub recording_id: String,
    pub launched: bool,
    pub command: Vec<String>,
    pub message: String,
    pub at: f64,
}

static HOOK_HISTORY: OnceLock<Mutex<Vec<HookRunReport>>> = OnceLock::new();

fn history_store() -> &'static Mutex<Vec<HookRunReport>> {
    HOOK_HISTORY.get_or_init(|| Mutex::new(Vec::new()))
}

fn push_history(report: &HookRunReport) {
    let mut guard = history_store().lock().unwrap();
    guard.insert(0, report.clone());
    guard.truncate(20);
}

pub fn recent_hook_runs() -> Vec<HookRunReport> {
    history_store().lock().unwrap().clone()
}

/// Проверить, включён ли хук для указанного события.
pub fn is_hook_enabled(hooks: &HooksSettings, event: HookEvent) -> bool {
    match event {
        HookEvent::PostRecord => hooks.post_record,
        HookEvent::PostTranscribe => hooks.post_transcribe,
        HookEvent::PostSummary => hooks.post_summary,
    }
}

/// Выбрать шаблон команды для события (с фолбэком на `hooks.command`).
pub fn command_template_for(hooks: &HooksSettings, event: HookEvent) -> &[String] {
    match event {
        HookEvent::PostRecord => &hooks.command,
        HookEvent::PostTranscribe => {
            if hooks.post_transcribe_command.is_empty() {
                &hooks.command
            } else {
                &hooks.post_transcribe_command
            }
        }
        HookEvent::PostSummary => {
            if hooks.post_summary_command.is_empty() {
                &hooks.command
            } else {
                &hooks.post_summary_command
            }
        }
    }
}

/// Экранирование для Windows Terminal (`;` — разделитель подкоманд) и PowerShell-строки в `'...'`.
fn wt_safe(text: &str) -> String {
    text.replace(';', ",").replace('\'', "''")
}

/// Извлечь дату (`YYYY-MM-DD`) и время (`HH:MM`) из имени папки записи `YYYY-MM-DD_HH-MM...`.
fn extract_folder_date_time(folder: &Path) -> (String, Option<String>) {
    let name = folder
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let date = name
        .split('_')
        .next()
        .filter(|s| s.chars().count() >= 10)
        .map(|s| s.chars().take(10).collect::<String>())
        .unwrap_or_default();
    let time = name.split('_').nth(1).and_then(|part| {
        let hhmm = part.get(0..5)?;
        let mut split = hhmm.split('-');
        let hh = split.next()?;
        let mm = split.next()?;
        if hh.len() == 2
            && mm.len() == 2
            && hh.chars().all(|c| c.is_ascii_digit())
            && mm.chars().all(|c| c.is_ascii_digit())
        {
            Some(format!("{hh}:{mm}"))
        } else {
            None
        }
    });
    (date, time)
}

fn in_recurring_window(time_hhmm: Option<&str>, window: Option<&(String, String)>) -> bool {
    let (Some(t), Some((lo, hi))) = (time_hhmm, window) else {
        return false;
    };
    let lo = lo.trim();
    let hi = hi.trim();
    if lo.is_empty() || hi.is_empty() {
        return false;
    }
    t >= lo && t <= hi
}

/// Собрать финальный массив argv с подстановкой всех плейсхолдеров (100% совместимо с 0.6.8).
pub fn build_hook_argv(
    hooks: &HooksSettings,
    event: HookEvent,
    folder: &Path,
    project_dir: &Path,
    recording_id: &str,
    title: Option<&str>,
) -> Vec<String> {
    let template = command_template_for(hooks, event);
    if template.is_empty() {
        return Vec::new();
    }
    let folder_str = folder.to_string_lossy().into_owned();
    let project_str = project_dir.to_string_lossy().into_owned();
    let (date_str, time_hhmm) = extract_folder_date_time(folder);
    let title_str = title.unwrap_or(recording_id);

    let mut prompt = hooks
        .prompt
        .replace("{folder}", &folder_str)
        .replace("{project}", &project_str)
        .replace("{date}", &date_str)
        .replace("{id}", recording_id)
        .replace("{title}", title_str)
        .replace("{event}", event.as_str());

    if in_recurring_window(time_hhmm.as_deref(), hooks.recurring_window.as_ref()) {
        let extra = hooks.recurring_prompt.trim();
        if !extra.is_empty() {
            let expanded_extra = extra
                .replace("{folder}", &folder_str)
                .replace("{date}", &date_str)
                .replace("{id}", recording_id)
                .replace("{title}", title_str);
            prompt.push(' ');
            prompt.push_str(&expanded_extra);
        }
    }
    let prog_lower = Path::new(&template[0])
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&template[0])
        .to_ascii_lowercase();
    let needs_wt_escape = matches!(
        prog_lower.as_str(),
        "wt" | "wt.exe" | "powershell" | "powershell.exe" | "pwsh" | "pwsh.exe"
    );
    let safe_prompt = if needs_wt_escape {
        wt_safe(&prompt)
    } else {
        prompt
    };

    template
        .iter()
        .map(|arg| {
            arg.replace("{folder}", &folder_str)
                .replace("{project}", &project_str)
                .replace("{date}", &date_str)
                .replace("{id}", recording_id)
                .replace("{title}", title_str)
                .replace("{event}", event.as_str())
                .replace("{prompt}", &safe_prompt)
        })
        .collect()
}

/// Запустить хук для события, если он включён в настройках (или принудительно для теста).
pub fn fire_hook(
    paths: &AppPaths,
    settings: &Settings,
    event: HookEvent,
    folder: &Path,
    recording_id: &str,
    title: Option<&str>,
    force: bool,
) -> Option<HookRunReport> {
    if !force && !is_hook_enabled(&settings.hooks, event) {
        return None;
    }

    let project_dir = settings.knowledge_dir().unwrap_or_else(|| {
        let recs = settings.recordings_dir(paths);
        recs.parent().map(PathBuf::from).unwrap_or(recs)
    });

    let argv = build_hook_argv(
        &settings.hooks,
        event,
        folder,
        &project_dir,
        recording_id,
        title,
    );
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);

    if argv.is_empty() {
        let report = HookRunReport {
            event: event.as_str().into(),
            recording_id: recording_id.into(),
            launched: false,
            command: Vec::new(),
            message: "Команда хука не задана в настройках".into(),
            at: now,
        };
        if force {
            push_history(&report);
            return Some(report);
        }
        return None;
    }

    let (date_str, _) = extract_folder_date_time(folder);
    let api_url = format!("http://127.0.0.1:{}", settings.developer.http_api_port);

    let mut cmd = {
        #[cfg(target_os = "windows")]
        {
            let lower = argv[0].to_ascii_lowercase();
            if lower.ends_with(".cmd") || lower.ends_with(".bat") {
                let mut c = Command::new("cmd");
                c.arg("/C").arg(&argv[0]);
                if argv.len() > 1 {
                    c.args(&argv[1..]);
                }
                c
            } else {
                let mut c = Command::new(&argv[0]);
                if argv.len() > 1 {
                    c.args(&argv[1..]);
                }
                c
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let mut c = Command::new(&argv[0]);
            if argv.len() > 1 {
                c.args(&argv[1..]);
            }
            c
        }
    };
    cmd.env("MEET_EVENT", event.as_str())
        .env("MEET_RECORDING_ID", recording_id)
        .env("MEET_RECORDING_FOLDER", folder.to_string_lossy().as_ref())
        .env("MEET_RECORDING_DATE", &date_str)
        .env("MEET_RECORDING_TITLE", title.unwrap_or(recording_id))
        .env("MEET_DATA_DIR", paths.data_dir.to_string_lossy().as_ref())
        .env("MEET_API_URL", &api_url)
        .env(
            "MEET_API_TOKEN_FILE",
            paths.api_token_path().to_string_lossy().as_ref(),
        )
        .env(
            "MEET_DAEMON_JSON",
            paths.daemon_json_path().to_string_lossy().as_ref(),
        );

    let report = match cmd.spawn() {
        Ok(child) => {
            let pid = child.id();
            info!(
                event = event.as_str(),
                recording_id,
                pid,
                program = %argv[0],
                "Хук запущен"
            );
            HookRunReport {
                event: event.as_str().into(),
                recording_id: recording_id.into(),
                launched: true,
                command: argv,
                message: format!("Запущено (PID {pid})"),
                at: now,
            }
        }
        Err(e) => {
            warn!(
                event = event.as_str(),
                recording_id,
                program = %argv[0],
                error = %e,
                "Не удалось запустить хук"
            );
            HookRunReport {
                event: event.as_str().into(),
                recording_id: recording_id.into(),
                launched: false,
                command: argv,
                message: format!("Ошибка запуска: {e}"),
                at: now,
            }
        }
    };

    push_history(&report);
    Some(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_068_compatible_hook_argv_with_recurring_window_and_wt_escape() {
        let hooks = HooksSettings {
            post_record: true,
            command: vec![
                "wt".into(),
                "-d".into(),
                "{project}".into(),
                "powershell".into(),
                "-NoExit".into(),
                "-Command".into(),
                "claude --permission-mode auto '{prompt}'".into(),
            ],
            prompt: "Готово: {folder}; проверь 'итоги'.".into(),
            recurring_window: Some(("11:00".into(), "12:00".into())),
            recurring_prompt: "Это дейлик за {date}.".into(),
            ..Default::default()
        };
        let folder = Path::new("/tmp/recs/2026-12-16_11-15");
        let project = Path::new("/tmp/kb");
        let argv = build_hook_argv(
            &hooks,
            HookEvent::PostRecord,
            folder,
            project,
            "2026-12-16_11-15",
            Some("Дейлик"),
        );
        assert_eq!(argv[0], "wt");
        assert_eq!(argv[2], "/tmp/kb");
        assert!(argv[6].contains("/tmp/recs/2026-12-16_11-15, проверь ''итоги''. Это дейлик за 2026-12-16."));
        assert!(!argv[6].contains(';'));
    }

    #[test]
    fn skips_recurring_prompt_outside_time_window() {
        let hooks = HooksSettings {
            post_record: true,
            command: vec!["echo".into(), "{prompt}".into()],
            prompt: "Встреча {id}".into(),
            recurring_window: Some(("11:00".into(), "12:00".into())),
            recurring_prompt: "РЕГУЛЯРНАЯ".into(),
            ..Default::default()
        };
        let folder = Path::new("/tmp/recs/2026-12-16_15-30");
        let argv = build_hook_argv(
            &hooks,
            HookEvent::PostRecord,
            folder,
            Path::new("/tmp"),
            "2026-12-16_15-30",
            None,
        );
        assert_eq!(argv, vec!["echo", "Встреча 2026-12-16_15-30"]);
    }
}
