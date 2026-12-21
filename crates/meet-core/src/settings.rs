//! Настройки Meet 1.0 (схема v3) с прозрачным чтением `config.json` из 0.6.x (v0–v2),
//! сохранением неизвестных ключей и мгновенным атомарным автосохранением.

use crate::paths::{expand_tilde, write_atomic, AppPaths};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::PathBuf;

pub const SCHEMA_VERSION: u32 = 3;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub version: u32,
    pub ui: UiSettings,
    pub recording: RecordingSettings,
    pub auto_record: AutoRecordSettings,
    pub asr: AsrSettings,
    pub llm: LlmSettings,
    pub assist: AssistSettings,
    pub export: ExportSettings,
    pub hooks: HooksSettings,
    pub developer: DeveloperSettings,
    /// Сохраняем все старые/неизвестные секции (integrations, agent и др.)
    /// без потерь при чтении и записи.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SCHEMA_VERSION,
            ui: UiSettings::default(),
            recording: RecordingSettings::default(),
            auto_record: AutoRecordSettings::default(),
            asr: AsrSettings::default(),
            llm: LlmSettings::default(),
            assist: AssistSettings::default(),
            export: ExportSettings::default(),
            hooks: HooksSettings::default(),
            developer: DeveloperSettings::default(),
            extra: Map::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    /// "system" | "dark" | "light"
    pub theme: String,
    /// "blue" | "violet" | "green" | "red" | "amber"
    pub aurora: String,
    pub motion: bool,
    pub autostart: bool,
    /// Показывать красную иконку и таймер записи в трее/строке меню.
    pub tray_recording_indicator: bool,
    pub terms_accepted: Option<String>,
    pub wizard_completed: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            theme: "system".to_string(),
            aurora: "blue".to_string(),
            motion: true,
            autostart: false,
            tray_recording_indicator: true,
            terms_accepted: None,
            wizard_completed: false,
            extra: Map::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordingSettings {
    pub out_dir: Option<String>,
    pub voices: Option<String>,
    pub models_dir: Option<String>,
    pub mic_device: Option<String>,
    pub sys_device: Option<String>,
    /// macOS: "process_tap" | "screencapturekit"
    pub mac_capture: String,
    pub skip_bluetooth_mic: bool,
    /// Битрейт Opus на дорожку, кбит/с (64 кбит/с студийный голос по умолчанию в 1.0, 48 кГц Fullband)
    pub opus_bitrate_kbps: u32,
    /// Автоматически завершать запись после N минут полной тишины на обеих дорожках (0 — выключено)
    pub auto_stop_silence_minutes: u32,
    /// Автоматически сохранять слайды экрана при сильном изменении картинки во время записи
    pub auto_slides: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for RecordingSettings {
    fn default() -> Self {
        Self {
            out_dir: None,
            voices: None,
            models_dir: None,
            mic_device: None,
            sys_device: None,
            mac_capture: "process_tap".to_string(),
            skip_bluetooth_mic: true,
            opus_bitrate_kbps: 64,
            auto_stop_silence_minutes: 15,
            auto_slides: false,
            extra: Map::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoRecordSettings {
    pub enabled: bool,
    pub grace_minutes: f64,
    pub min_call_seconds: f64,
    pub processes: Vec<String>,
    pub browser_require_site: bool,
    pub call_sites: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for AutoRecordSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            grace_minutes: 10.0,
            min_call_seconds: 120.0,
            processes: default_call_processes(),
            browser_require_site: false,
            call_sites: vec![
                "Google Meet".into(),
                "Meet –".into(),
                "Телемост".into(),
                "Zoom".into(),
                "Dion".into(),
                "Jitsi".into(),
            ],
            extra: Map::new(),
        }
    }
}

fn default_call_processes() -> Vec<String> {
    if cfg!(target_os = "macos") {
        vec![
            "zoom.us".into(),
            "MSTeams".into(),
            "Microsoft Teams".into(),
            "Yandex Telemost".into(),
            "Telemost".into(),
            "Dion".into(),
        ]
    } else {
        vec![
            "Zoom.exe".into(),
            "ms-teams.exe".into(),
            "Teams.exe".into(),
            "YandexTelemost.exe".into(),
            "Telemost.exe".into(),
            "Dion.exe".into(),
        ]
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AsrSettings {
    pub auto_transcribe: bool,
    /// Пресет ASR: "gigaam-v4" | "gigaam-v4-ctc" | "gigaam-v3" | "gigaam-v3-ctc"
    /// | "parakeet-tdt-v3" | "whisper-turbo-ru" | "whisper-turbo" | "whisper-large-v3" | "whisper-medium"
    pub preset: String,
    /// "ru" | "auto" | "en" | ...
    pub language: String,
    /// "auto" | "gpu" | "cpu"
    pub accelerator: String,
    /// Режим декодирования GigaAM: "hybrid" | "beam" | "fast"
    pub decoding_mode: String,
    /// Нейрошумоподавление GTCRN перед ASR: "auto" | "always" | "off"
    pub denoise: String,
    /// Умная Speaker-Aware DP-нарезка по границам смены спикеров из Pyannote
    pub speaker_aware_chunking: bool,
    pub voice_threshold: f32,
    pub mic_dedupe: bool,
    pub mic_speakers: bool,
    pub owner_name: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for AsrSettings {
    fn default() -> Self {
        Self {
            auto_transcribe: true,
            preset: "gigaam-v4".to_string(),
            language: "ru".to_string(),
            accelerator: "auto".to_string(),
            decoding_mode: "hybrid".to_string(),
            denoise: "auto".to_string(),
            speaker_aware_chunking: true,
            voice_threshold: 0.75,
            mic_dedupe: true,
            mic_speakers: true,
            owner_name: "Вы".to_string(),
            extra: Map::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LlmSettings {
    /// "auto" | "claude" | "codex" | "agy" | "openai"
    pub provider: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub openai_base_url: Option<String>,
    pub proxy: Option<String>,
    pub auto_summary: bool,
    pub auto_analysis: bool,
    pub auto_title: bool,
    pub auto_improve: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for LlmSettings {
    fn default() -> Self {
        Self {
            provider: "auto".to_string(),
            model: None,
            effort: None,
            openai_base_url: None,
            proxy: None,
            auto_summary: false,
            auto_analysis: false,
            auto_title: false,
            auto_improve: false,
            extra: Map::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AssistSettings {
    /// "work" | "personal"
    pub profile: String,
    /// "readonly" | "confirm" | "auto"
    pub autonomy: String,
    /// "less" | "normal" | "more"
    pub frequency: String,
    /// Режим живого ассистента на звонке: "fast" (проактивные ходы без MCP) | "agent" (MCP и инструменты на чтение на каждом ходе)
    pub live_mode: String,
    pub kb_map: bool,
    pub kb_exclude: Vec<String>,
    /// Голосовое подтверждение кнопок под сообщениями живого ассистента («Да, проверь», «Глянь»).
    pub voice_buttons: bool,
    /// Пользовательские слова или фразы для голосового вызова ассистента (например, «Джарвис», «Пятница»).
    pub wake_words: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for AssistSettings {
    fn default() -> Self {
        Self {
            profile: "work".to_string(),
            autonomy: "auto".to_string(),
            frequency: "more".to_string(),
            live_mode: "fast".to_string(),
            kb_map: true,
            kb_exclude: Vec::new(),
            voice_buttons: true,
            wake_words: Vec::new(),
            extra: Map::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportSettings {
    pub meetings_dir: Option<String>,
    pub folder_template: String,
    pub transcript_name: String,
    pub summary_name: String,
    pub include_transcript: bool,
    pub include_summary: bool,
    pub auto_export: bool,
    pub include_srt: bool,
    pub include_audio: bool,
    pub jira_base_url: Option<String>,
    pub jira_projects: Vec<String>,
    /// Алиасы ключей проектов Jira (из 0.6.8 `integrations.jira_projects: [{key, aliases}]`),
    /// например `{"SMDEV": ["смдев", "эсэмдев"]}` для устных упоминаний в расшифровке.
    #[serde(default)]
    pub jira_project_aliases: HashMap<String, Vec<String>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            meetings_dir: None,
            folder_template: "{date} - {title}".to_string(),
            transcript_name: "Транскрипт".to_string(),
            summary_name: "Итоги".to_string(),
            include_transcript: true,
            include_summary: true,
            auto_export: false,
            include_srt: false,
            include_audio: false,
            jira_base_url: None,
            jira_projects: Vec::new(),
            jira_project_aliases: HashMap::new(),
            extra: Map::new(),
        }
    }
}

pub const DEFAULT_HOOK_PROMPT: &str =
    "Завершилась запись встречи, папка: {folder}. Предложи её транскрибировать.";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HooksSettings {
    /// Запускать команду после окончания и сохранения записи (совместимо с 0.6.8).
    pub post_record: bool,
    /// Запускать команду после завершения расшифровки и разделения спикеров.
    pub post_transcribe: bool,
    /// Запускать команду после генерации итогов встречи.
    pub post_summary: bool,
    /// Массив argv (без shell): например `["wt", "-d", "{project}", "powershell", ...]`.
    pub command: Vec<String>,
    /// Отдельная команда для `post_transcribe` (если пуста — используется `command`).
    pub post_transcribe_command: Vec<String>,
    /// Отдельная команда для `post_summary` (если пуста — используется `command`).
    pub post_summary_command: Vec<String>,
    /// Текст `{prompt}` для подстановки в команду.
    pub prompt: String,
    /// Временное окно регулярных встреч `[HH:MM, HH:MM]`.
    pub recurring_window: Option<(String, String)>,
    /// Дополнительный текст к `{prompt}`, если встреча началась внутри `recurring_window`.
    pub recurring_prompt: String,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for HooksSettings {
    fn default() -> Self {
        Self {
            post_record: false,
            post_transcribe: false,
            post_summary: false,
            command: Vec::new(),
            post_transcribe_command: Vec::new(),
            post_summary_command: Vec::new(),
            prompt: DEFAULT_HOOK_PROMPT.to_string(),
            recurring_window: None,
            recurring_prompt: String::new(),
            extra: Map::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DeveloperSettings {
    pub enabled: bool,
    pub http_api_enabled: bool,
    pub http_api_port: u16,
    pub worker_idle_seconds: u64,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Default for DeveloperSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            http_api_enabled: true,
            http_api_port: 8766,
            worker_idle_seconds: 600,
            extra: Map::new(),
        }
    }
}

impl Settings {
    /// Загрузить настройки с диска; при отсутствии или ошибке вернуть безопасные дефолты.
    /// Никогда не перезаписывает файл при чтении.
    pub fn load(paths: &AppPaths) -> Self {
        let path = paths.config_path();
        let Ok(raw) = fs::read_to_string(&path) else {
            return Self::default();
        };
        Self::from_json_str(&raw)
    }

    pub fn from_json_str(raw: &str) -> Self {
        let Ok(mut val) = serde_json::from_str::<Value>(raw) else {
            return Self::default();
        };
        migrate_in_memory(&mut val);
        serde_json::from_value::<Settings>(val).unwrap_or_default()
    }

    /// Атомарно сохранить настройки в `config.json`, сохраняя неизвестные ключи 0.6.x.
    pub fn save(&self, paths: &AppPaths) -> io::Result<()> {
        let mut to_save = self.clone();
        to_save.version = SCHEMA_VERSION;
        let path = paths.config_path();
        let bytes = if let Ok(existing_raw) = fs::read_to_string(&path) {
            if let Ok(mut disk_val) = serde_json::from_str::<Value>(&existing_raw) {
                let new_val = serde_json::to_value(&to_save)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                deep_merge(&mut disk_val, new_val);
                serde_json::to_vec_pretty(&disk_val)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
            } else {
                serde_json::to_vec_pretty(&to_save)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
            }
        } else {
            serde_json::to_vec_pretty(&to_save)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?
        };
        write_atomic(&path, &bytes)
    }

    /// Применить частичный JSON-патч (глубокое слияние объектов) для мгновенного автосохранения.
    pub fn apply_patch(&mut self, patch: Value) -> Result<(), serde_json::Error> {
        let mut cur = serde_json::to_value(&*self)?;
        deep_merge(&mut cur, patch);
        *self = serde_json::from_value(cur)?;
        self.version = SCHEMA_VERSION;
        Ok(())
    }

    /// Фактическая папка записей (с учётом настройки `recording.out_dir`).
    pub fn recordings_dir(&self, paths: &AppPaths) -> PathBuf {
        self.recording
            .out_dir
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(expand_tilde)
            .unwrap_or_else(|| paths.default_recordings_dir())
    }

    /// Фактическая папка базы голосов.
    /// Учитывает `recording.voices`, `recording.voices_dir` (0.6.8) и соседнюю папку `voices/`.
    pub fn voices_dir(&self, paths: &AppPaths) -> PathBuf {
        if let Some(v) = self
            .recording
            .voices
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            return expand_tilde(v);
        }
        if let Some(v) = self
            .recording
            .extra
            .get("voices_dir")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            return expand_tilde(v);
        }
        let default_dir = paths.default_voices_dir();
        if default_dir.is_dir() {
            return default_dir;
        }
        // Если у пользователя кастомная `out_dir` (например `~/MeetSync/recordings`),
        // проверяем соседнюю `voices/` рядом с ней.
        if let Some(parent) = self.recordings_dir(paths).parent() {
            let sibling = parent.join("voices");
            if sibling.is_dir() {
                return sibling;
            }
        }
        default_dir
    }

    pub fn models_dir(&self, paths: &AppPaths) -> PathBuf {
        self.recording
            .models_dir
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(expand_tilde)
            .unwrap_or_else(|| paths.default_models_dir())
    }

    /// Папка базы знаний (если настроена в `assist.knowledge_dir` или `export.meetings_dir`).
    pub fn knowledge_dir(&self) -> Option<PathBuf> {
        if let Some(raw) = self
            .assist
            .extra
            .get("knowledge_dir")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            return Some(expand_tilde(raw));
        }
        if let Some(raw) = self
            .export
            .meetings_dir
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            let p = expand_tilde(raw);
            return Some(p.parent().map(PathBuf::from).unwrap_or(p));
        }
        None
    }
}

/// Мягкая миграция конфигов 0.6.x (v0–v2) в структуру 1.0 в памяти.
fn migrate_in_memory(val: &mut Value) {
    let Some(obj) = val.as_object_mut() else {
        return;
    };

    // Удаляем `null` из полей с не-Option типами (чтобы serde не ронял весь config в default)
    strip_nulls_in_section(
        obj,
        "ui",
        &[
            "theme",
            "aurora",
            "motion",
            "minimize_to_tray",
            "autostart",
            "tray_recording_indicator",
            "wizard_completed",
        ],
    );
    strip_nulls_in_section(
        obj,
        "recording",
        &[
            "skip_bluetooth_mic",
            "sample_rate",
            "opus_bitrate_kbps",
            "mac_capture",
        ],
    );
    strip_nulls_in_section(
        obj,
        "auto_record",
        &[
            "enabled",
            "grace_minutes",
            "min_call_seconds",
            "processes",
            "browser_require_site",
            "call_sites",
        ],
    );
    strip_nulls_in_section(
        obj,
        "asr",
        &[
            "preset",
            "model",
            "language",
            "accelerator",
            "voice_threshold",
            "mic_dedupe",
            "mic_speakers",
            "auto_transcribe",
            "owner_name",
        ],
    );
    strip_nulls_in_section(
        obj,
        "hooks",
        &[
            "post_record",
            "post_transcribe",
            "post_summary",
            "command",
            "post_transcribe_command",
            "post_summary_command",
            "prompt",
            "recurring_prompt",
        ],
    );
    if let Some(legacy_flag) = obj.get("post_record_hook").and_then(Value::as_bool) {
        let hooks_obj = obj
            .entry("hooks")
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(m) = hooks_obj.as_object_mut() {
            m.entry("post_record").or_insert(Value::Bool(legacy_flag));
        }
    }
    if let Some(hooks_obj) = obj.get_mut("hooks").and_then(Value::as_object_mut) {
        for key in ["command", "post_transcribe_command", "post_summary_command"] {
            if let Some(s) = hooks_obj.get(key).and_then(Value::as_str).map(String::from) {
                let argv: Vec<Value> = split_command_line(&s)
                    .into_iter()
                    .map(Value::String)
                    .collect();
                hooks_obj.insert(key.into(), Value::Array(argv));
            }
        }
    }
    strip_nulls_in_section(
        obj,
        "llm",
        &[
            "provider",
            "effort",
            "auto_summary",
            "auto_analysis",
            "auto_title",
            "auto_improve",
        ],
    );
    strip_nulls_in_section(
        obj,
        "export",
        &[
            "folder_template",
            "transcript_name",
            "summary_name",
            "include_transcript",
            "include_summary",
            "auto_export",
            "include_srt",
            "include_audio",
            "jira_projects",
        ],
    );
    strip_nulls_in_section(
        obj,
        "assist",
        &[
            "profile",
            "autonomy",
            "frequency",
            "kb_map",
            "kb_exclude",
            "voice_buttons",
        ],
    );
    strip_nulls_in_section(
        obj,
        "developer",
        &[
            "enabled",
            "http_api_enabled",
            "http_api_port",
            "worker_idle_seconds",
        ],
    );

    // 1. UI: terms_accepted / wizard_done -> wizard_completed
    if let Some(ui) = obj.get_mut("ui").and_then(Value::as_object_mut) {
        let wizard_done = ui.get("wizard_done").and_then(Value::as_bool).unwrap_or(false);
        let terms_ok = ui
            .get("terms_accepted")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if (wizard_done || terms_ok) && !ui.contains_key("wizard_completed") {
            ui.insert("wizard_completed".into(), Value::Bool(true));
        }
    }

    // 2. Recording -> ASR и пути 0.6.8
    let mut rec_speaker_name = None;
    let mut rec_auto_transcribe = None;
    if let Some(rec) = obj.get_mut("recording").and_then(Value::as_object_mut) {
        if rec.get("voices").and_then(Value::as_str).is_none() {
            if let Some(vd) = rec.get("voices_dir").and_then(Value::as_str).map(String::from) {
                if !vd.trim().is_empty() {
                    rec.insert("voices".into(), Value::String(vd));
                }
            }
        }
        if rec.get("sys_device").and_then(Value::as_str).is_none() {
            if let Some(od) = rec
                .get("output_device")
                .and_then(Value::as_str)
                .map(String::from)
            {
                if !od.trim().is_empty() {
                    rec.insert("sys_device".into(), Value::String(od));
                }
            }
        }
        rec_speaker_name = rec
            .get("speaker_name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(String::from);
        rec_auto_transcribe = rec.get("auto_transcribe").and_then(Value::as_bool);
    }

    if rec_speaker_name.is_some() || rec_auto_transcribe.is_some() {
        let asr = obj
            .entry("asr")
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(asr_obj) = asr.as_object_mut() {
            if let Some(name) = rec_speaker_name {
                asr_obj.entry("owner_name").or_insert(Value::String(name));
            }
            if let Some(auto_t) = rec_auto_transcribe {
                asr_obj
                    .entry("auto_transcribe")
                    .or_insert(Value::Bool(auto_t));
            }
        }
    }

    // 2б. ASR: миграция выбранной модели из 0.6.8 (`gigaam_model` / `cpu_model` / `cuda_model`) -> `preset`
    if let Some(asr_obj) = obj.get_mut("asr").and_then(Value::as_object_mut) {
        if asr_obj
            .get("preset")
            .and_then(Value::as_str)
            .map(|s| s.trim().is_empty())
            .unwrap_or(true)
        {
            let backend = asr_obj
                .get("cpu_backend")
                .or_else(|| asr_obj.get("cuda_backend"))
                .and_then(Value::as_str)
                .unwrap_or("gigaam");
            let mapped = if backend == "faster-whisper" || backend == "mlx-whisper" {
                let wm = asr_obj
                    .get("cpu_model")
                    .or_else(|| asr_obj.get("cuda_model"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if wm.contains("russian") {
                    Some("whisper-turbo-ru")
                } else if wm.contains("turbo") {
                    Some("whisper-turbo")
                } else if wm.contains("medium") {
                    Some("whisper-medium")
                } else if wm.contains("large-v3") {
                    Some("whisper-large-v3")
                } else {
                    None
                }
            } else {
                match asr_obj.get("gigaam_model").and_then(Value::as_str) {
                    Some("v4_ctc") => Some("gigaam-v4-ctc"),
                    Some("v3_e2e_rnnt") => Some("gigaam-v3"),
                    Some("v3_e2e_ctc") => Some("gigaam-v3-ctc"),
                    Some("v4_rnnt") => Some("gigaam-v4"),
                    _ => None,
                }
            };
            if let Some(p) = mapped {
                asr_obj.insert("preset".into(), Value::String(p.into()));
            }
        }
    }

    // 3. Assist: agent_mode -> autonomy
    if let Some(assist) = obj.get_mut("assist").and_then(Value::as_object_mut) {
        if !assist.contains_key("autonomy") {
            if let Some(mode) = assist.get("agent_mode").and_then(Value::as_str) {
                let mapped = match mode {
                    "confirm" => "confirm",
                    "readonly" => "readonly",
                    _ => "auto",
                };
                assist.insert("autonomy".into(), Value::String(mapped.into()));
            }
        }
    }

    // 4. Integrations (Jira 0.6.8) -> Export
    // В 0.6.8 `integrations.jira_projects` мог быть массивом объектов `[{"key": "SMDEV", "aliases": [...]}]`,
    // а в 1.0 `export.jira_projects` — `Vec<String>`. Нормализуем оба формата, чтобы не уронить десериализацию.
    let jira_url = obj
        .get("integrations")
        .and_then(|v| v.get("jira_base_url"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(String::from);
    let jira_projects_raw = obj
        .get("integrations")
        .and_then(|v| v.get("jira_projects"))
        .and_then(Value::as_array);
    let jira_projects = jira_projects_raw.map(|arr| normalize_jira_projects(arr));
    let mut extracted_aliases: Map<String, Value> = Map::new();
    if let Some(arr) = jira_projects_raw {
        for item in arr {
            if let Some(o) = item.as_object() {
                if let Some(k) = o
                    .get("key")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_uppercase())
                    .filter(|s| !s.is_empty())
                {
                    if let Some(als) = o.get("aliases").and_then(Value::as_array) {
                        let list: Vec<Value> = als
                            .iter()
                            .filter_map(|v| v.as_str().map(str::trim))
                            .filter(|s| !s.is_empty())
                            .map(|s| Value::String(s.to_string()))
                            .collect();
                        if !list.is_empty() {
                            extracted_aliases.insert(k, Value::Array(list));
                        }
                    }
                }
            }
        }
    }
    if let Some(exp_obj) = obj.get_mut("export").and_then(Value::as_object_mut) {
        if let Some(existing) = exp_obj.get("jira_projects").and_then(Value::as_array) {
            let normalized = normalize_jira_projects(existing);
            exp_obj.insert("jira_projects".into(), Value::Array(normalized));
        }
    }
    if jira_url.is_some()
        || jira_projects.as_ref().is_some_and(|p| !p.is_empty())
        || !extracted_aliases.is_empty()
    {
        let exp = obj
            .entry("export")
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(exp_obj) = exp.as_object_mut() {
            if let Some(u) = jira_url {
                if exp_obj
                    .get("jira_base_url")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().is_empty())
                    .unwrap_or(true)
                {
                    exp_obj.insert("jira_base_url".into(), Value::String(u));
                }
            }
            if let Some(projs) = jira_projects {
                let empty = exp_obj
                    .get("jira_projects")
                    .and_then(Value::as_array)
                    .map(|a| a.is_empty())
                    .unwrap_or(true);
                if empty && !projs.is_empty() {
                    exp_obj.insert("jira_projects".into(), Value::Array(projs));
                }
            }
            if !extracted_aliases.is_empty() {
                let empty = exp_obj
                    .get("jira_project_aliases")
                    .and_then(Value::as_object)
                    .map(|m| m.is_empty())
                    .unwrap_or(true);
                if empty {
                    exp_obj.insert(
                        "jira_project_aliases".into(),
                        Value::Object(extracted_aliases),
                    );
                }
            }
        }
    }

    // 5. LLM: флаги из analysis/assistant, алиасы провайдеров, base_url, model, effort
    let auto_analysis = obj
        .get("analysis")
        .and_then(|v| v.get("auto"))
        .and_then(Value::as_bool);
    let auto_improve = obj
        .get("analysis")
        .and_then(|v| v.get("improve_auto"))
        .and_then(Value::as_bool);
    let analysis_title = obj
        .get("analysis")
        .and_then(|v| v.get("title"))
        .and_then(Value::as_bool);
    let auto_title = obj
        .get("assistant")
        .and_then(|v| v.get("auto_title"))
        .and_then(Value::as_bool)
        .or(analysis_title);
    let auto_summary = obj
        .get("assistant")
        .and_then(|v| v.get("auto_summary"))
        .and_then(Value::as_bool);

    let llm = obj
        .entry("llm")
        .or_insert_with(|| Value::Object(Map::new()));
    if let Some(llm_obj) = llm.as_object_mut() {
        // Нормализация алиасов провайдеров из 0.6.8
        if let Some(prov) = llm_obj.get("provider").and_then(Value::as_str) {
            let norm = match prov {
                "claude-code" => Some("claude"),
                "openai-compatible" => Some("openai"),
                _ => None,
            };
            if let Some(n) = norm {
                llm_obj.insert("provider".into(), Value::String(n.into()));
            }
        }
        if llm_obj.get("openai_base_url").and_then(Value::as_str).is_none() {
            if let Some(u) = llm_obj
                .get("base_url")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(String::from)
            {
                llm_obj.insert("openai_base_url".into(), Value::String(u));
            }
        }
        if llm_obj.get("model").and_then(Value::as_str).is_none() {
            let prov = llm_obj
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("auto");
            let fallback_model = match prov {
                "agy" => llm_obj.get("agy_model"),
                "openai" => llm_obj.get("local_model"),
                "codex" => llm_obj.get("codex_model"),
                "claude" => llm_obj.get("claude_model"),
                _ => llm_obj
                    .get("agy_model")
                    .or_else(|| llm_obj.get("local_model")),
            }
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(String::from);
            if let Some(m) = fallback_model {
                llm_obj.insert("model".into(), Value::String(m));
            }
        }
        if !llm_obj.contains_key("effort") {
            let eff = llm_obj
                .get("agy_effort")
                .or_else(|| llm_obj.get("codex_effort"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(String::from);
            if let Some(e) = eff {
                llm_obj.insert("effort".into(), Value::String(e));
            }
        } else if llm_obj
            .get("effort")
            .and_then(Value::as_str)
            .is_some_and(|s| s.trim().is_empty())
        {
            llm_obj.insert("effort".into(), Value::Null);
        }
        // Нормализация служебных значений `llm.proxy` из конфигов 0.x:
        // "system" / "auto" / "" -> null (автоопределение системного прокси),
        // "none" / "off" / "direct" -> "none" (прокси отключён).
        if let Some(raw_proxy) = llm_obj.get("proxy").and_then(Value::as_str).map(str::trim) {
            if raw_proxy.is_empty()
                || raw_proxy.eq_ignore_ascii_case("system")
                || raw_proxy.eq_ignore_ascii_case("auto")
            {
                llm_obj.insert("proxy".into(), Value::Null);
            } else if raw_proxy.eq_ignore_ascii_case("none")
                || raw_proxy.eq_ignore_ascii_case("off")
                || raw_proxy.eq_ignore_ascii_case("direct")
            {
                llm_obj.insert("proxy".into(), Value::String("none".into()));
            }
        }
        if let Some(b) = auto_analysis {
            llm_obj.entry("auto_analysis").or_insert(Value::Bool(b));
        }
        if let Some(b) = auto_improve {
            llm_obj.entry("auto_improve").or_insert(Value::Bool(b));
        }
        if let Some(b) = auto_title {
            llm_obj.entry("auto_title").or_insert(Value::Bool(b));
        }
        if let Some(b) = auto_summary {
            llm_obj.entry("auto_summary").or_insert(Value::Bool(b));
        }
    }
}

fn normalize_jira_projects(arr: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for item in arr {
        let key = item
            .as_str()
            .or_else(|| item.get("key").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(k) = key {
            if !out.iter().any(|v: &Value| v.as_str() == Some(k)) {
                out.push(Value::String(k.to_string()));
            }
        }
    }
    out
}

fn strip_nulls_in_section(root: &mut Map<String, Value>, section: &str, keys: &[&str]) {
    if let Some(sec) = root.get_mut(section).and_then(Value::as_object_mut) {
        for &k in keys {
            if matches!(sec.get(k), Some(Value::Null)) {
                sec.remove(k);
            }
        }
    }
}

/// Разобрать командную строку на argv с учётом одинарных и двойных кавычек (для `hooks.command`).
pub fn split_command_line(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' if !in_double => {
                in_single = !in_single;
            }
            '"' if !in_single => {
                in_double = !in_double;
            }
            '\\' if in_double => {
                if let Some(&next) = chars.peek() {
                    if next == '"' || next == '\\' {
                        cur.push(chars.next().unwrap());
                    } else {
                        cur.push(c);
                    }
                } else {
                    cur.push(c);
                }
            }
            ch if ch.is_whitespace() && !in_single && !in_double => {
                if !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
            }
            other => cur.push(other),
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    args
}

fn deep_merge(dst: &mut Value, src: Value) {
    match (dst, src) {
        (Value::Object(dst_map), Value::Object(src_map)) => {
            for (k, v) in src_map {
                deep_merge(dst_map.entry(k).or_insert(Value::Null), v);
            }
        }
        (dst_slot, src_val) => {
            *dst_slot = src_val;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    #[test]
    fn reads_06x_config_and_preserves_unknown_keys() {
        let raw = r#"{
            "version": 2,
            "recording": { "out_dir": "/tmp/my-recs", "legacy_flag": 42 },
            "ui": { "theme": "dark", "aurora": "violet", "terms_accepted": "2026-10" },
            "assist": { "agent_mode": "confirm" },
            "analysis": { "auto": true },
            "hooks": { "post_record": true }
        }"#;
        let cfg = Settings::from_json_str(raw);
        assert_eq!(cfg.ui.theme, "dark");
        assert_eq!(cfg.ui.aurora, "violet");
        assert!(cfg.ui.wizard_completed);
        assert_eq!(cfg.assist.autonomy, "confirm");
        assert!(cfg.llm.auto_analysis);
        assert_eq!(cfg.recording.out_dir.as_deref(), Some("/tmp/my-recs"));
        assert_eq!(cfg.recording.extra.get("legacy_flag"), Some(&json!(42)));
        assert!(cfg.hooks.post_record);
    }

    #[test]
    fn patch_updates_nested_field_and_persists_atomically() {
        let dir = tempdir().unwrap();
        let paths = AppPaths::from_data_dir(dir.path());
        let mut cfg = Settings::default();
        cfg.apply_patch(json!({
            "ui": { "theme": "light", "aurora": "green" },
            "asr": { "language": "auto" }
        }))
        .unwrap();
        cfg.save(&paths).unwrap();

        let reloaded = Settings::load(&paths);
        assert_eq!(reloaded.version, SCHEMA_VERSION);
        assert_eq!(reloaded.ui.theme, "light");
        assert_eq!(reloaded.ui.aurora, "green");
        assert_eq!(reloaded.asr.language, "auto");
        // Остальные поля не затёрлись
        assert_eq!(reloaded.asr.preset, "gigaam-v4");
    }

    #[test]
    fn migrates_real_068_config_with_jira_object_array_and_nulls() {
        let dir = tempdir().unwrap();
        let paths = AppPaths::from_data_dir(dir.path());
        let raw = r#"{
            "version": 2,
            "ui": {
                "theme": "dark",
                "aurora": "green",
                "motion": null,
                "terms_accepted": ""
            },
            "recording": {
                "out_dir": "/tmp/meet-sync/recordings",
                "voices_dir": "/tmp/meet-sync/voices",
                "output_device": "MacBook Pro Speakers",
                "sample_rate": null,
                "speaker_name": "Андрей"
            },
            "auto_record": {
                "enabled": true,
                "grace_minutes": null,
                "min_call_seconds": 90
            },
            "asr": {
                "preset": null,
                "language": "ru",
                "voice_threshold": null
            },
            "llm": {
                "provider": "claude-code",
                "claude_model": "claude-sonnet-4-6",
                "effort": null
            },
            "integrations": {
                "jira_base_url": "https://tasks.example.ru",
                "jira_projects": [
                    { "key": "SMDEV", "aliases": ["СМДЕВ"] },
                    { "key": "FACTORY", "aliases": [] },
                    "FEATURES"
                ]
            },
            "developer": {
                "http_api_enabled": null,
                "http_api_port": 8766
            },
            "hooks": { "on_finish": "notify" }
        }"#;

        let cfg = Settings::from_json_str(raw);
        // Ни одна пользовательская настройка не должна сброситься в default!
        assert_eq!(cfg.recording.out_dir.as_deref(), Some("/tmp/meet-sync/recordings"));
        assert_eq!(cfg.recording.voices.as_deref(), Some("/tmp/meet-sync/voices"));
        assert_eq!(cfg.recording.sys_device.as_deref(), Some("MacBook Pro Speakers"));
        assert_eq!(cfg.asr.owner_name, "Андрей");
        assert_eq!(cfg.llm.provider, "claude");
        assert_eq!(cfg.llm.model.as_deref(), Some("claude-sonnet-4-6"));
        assert!(cfg.auto_record.enabled);
        assert_eq!(cfg.auto_record.min_call_seconds, 90.0);
        // Пустая строка terms_accepted не считается принятыми условиями
        assert!(!cfg.ui.wizard_completed);
        // Объектный формат integrations.jira_projects из 0.6.8 корректно преобразован в Vec<String>
        assert_eq!(cfg.export.jira_base_url.as_deref(), Some("https://tasks.example.ru"));
        assert_eq!(cfg.export.jira_projects, vec!["SMDEV", "FACTORY", "FEATURES"]);

        // Сохранение на диск и обратное чтение не теряет неизвестные секции 0.6.x
        fs::write(paths.config_path(), raw).unwrap();
        cfg.save(&paths).unwrap();
        let disk_raw = fs::read_to_string(paths.config_path()).unwrap();
        let disk_val: Value = serde_json::from_str(&disk_raw).unwrap();
        assert_eq!(disk_val["hooks"]["on_finish"], json!("notify"));
        assert_eq!(disk_val["integrations"]["jira_projects"][0]["key"], json!("SMDEV"));
    }

    #[test]
    fn normalizes_legacy_llm_proxy_and_empty_effort() {
        let cfg_sys = Settings::from_json_str(
            r#"{"version":3,"llm":{"provider":"agy","model":"gemini-4-hydrogen-medium","effort":"","proxy":"system"}}"#,
        );
        assert_eq!(cfg_sys.llm.proxy, None);
        assert_eq!(cfg_sys.llm.effort, None);

        let cfg_off = Settings::from_json_str(
            r#"{"version":3,"llm":{"provider":"claude","proxy":"OFF"}}"#,
        );
        assert_eq!(cfg_off.llm.proxy.as_deref(), Some("none"));

        let cfg_url = Settings::from_json_str(
            r#"{"version":3,"llm":{"provider":"codex","proxy":"http://127.0.0.1:1082"}}"#,
        );
        assert_eq!(cfg_url.llm.proxy.as_deref(), Some("http://127.0.0.1:1082"));
    }
}
