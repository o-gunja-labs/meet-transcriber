//! Доменные типы Meet 1.0, совместимые с форматами папок записей и голосов 0.6.x.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;

/// Краткая запись для списка библиотеки (читается напрямую из SQLite).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingSummary {
    pub id: String,
    pub path: String,
    pub title: String,
    pub title_source: String,
    pub started_at: String,
    pub duration_s: f64,
    pub source: String,
    pub category_id: Option<String>,
    pub group_id: Option<String>,
    pub speakers: Vec<String>,
    pub has_transcript: bool,
    pub has_summary: bool,
    pub has_analysis: bool,
    pub has_assistant_chat: bool,
    pub has_audio: bool,
    pub tracks: AvailableTracks,
    pub kb_export_path: Option<String>,
    pub transcript_phase: Option<String>,
    pub snippet: Option<String>,
}

/// Доступные аудиодорожки в папке записи.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AvailableTracks {
    pub sys: bool,
    pub mic: bool,
    pub source: bool,
    pub playback: bool,
}

/// Полная карточка записи для экрана просмотра.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingDetail {
    pub summary: RecordingSummary,
    pub meta: RecordingMeta,
    pub transcript: Option<Transcript>,
    pub words: Option<Vec<Vec<WordTiming>>>,
    pub summary_md: Option<String>,
    pub analysis: Option<Analysis>,
    pub chat: Vec<ChatEntry>,
}

/// Содержимое `meta.json` с сохранением всех неизвестных полей 0.6.x.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RecordingMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<CategoryRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kb_export: Option<KbExportMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_audio: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_audio_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sleep_gaps: Vec<Vec<String>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CategoryRef {
    pub id: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub confidence: Option<f32>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Десериализатор `kb_export.files`, совместимый со всеми форматами 0.6.x и 1.0:
/// - `{"Итоги.md": "sha256...", "Запись.opus": null}` (0.6.8)
/// - `["Транскрипт.md", "Итоги.md"]` (ранние 0.6.x)
fn deserialize_kb_files<'de, D>(
    deserializer: D,
) -> Result<HashMap<String, Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = Option::<Value>::deserialize(deserializer)?;
    let mut out = HashMap::new();
    match val {
        Some(Value::Object(map)) => {
            for (k, v) in map {
                let hash = v.as_str().map(String::from);
                out.insert(k, hash);
            }
        }
        Some(Value::Array(arr)) => {
            for item in arr {
                if let Some(name) = item.as_str() {
                    out.insert(name.to_string(), None);
                }
            }
        }
        _ => {}
    }
    Ok(out)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KbExportMeta {
    pub path: Option<String>,
    pub at: Option<Value>,
    #[serde(default, deserialize_with = "deserialize_kb_files")]
    pub files: HashMap<String, Option<String>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Структурный транскрипт (`transcript.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Transcript {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub phase: Option<String>,
    #[serde(default)]
    pub diarization: Option<String>,
    #[serde(default)]
    pub asr_note: Option<String>,
    #[serde(default)]
    pub speakers: HashMap<String, String>,
    #[serde(default)]
    pub segments: Vec<Segment>,
    #[serde(default)]
    pub asr: Option<AsrInfo>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AsrInfo {
    pub backend: Option<String>,
    pub device: Option<String>,
    pub model: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    #[serde(default)]
    pub speaker: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub uncertain: bool,
    #[serde(default)]
    pub overlap: bool,
    #[serde(default)]
    pub track: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Одно слово с таймкодом (читается из компактного формата `words.json` 0.6.x).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WordTiming {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// Анализ встречи (`analysis.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Analysis {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub created_at: Option<f64>,
    #[serde(default)]
    pub phrase_types: HashMap<String, String>,
    #[serde(default)]
    pub importance: HashMap<String, f64>,
    #[serde(default)]
    pub chapters: Vec<Chapter>,
    #[serde(default)]
    pub insights: Vec<Insight>,
    #[serde(default)]
    pub category: Option<CategoryRef>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Chapter {
    pub start_i: usize,
    pub end_i: usize,
    pub title: String,
    #[serde(default)]
    pub short: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Insight {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub refs: Vec<usize>,
    #[serde(default)]
    pub why: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Сообщение журнала ассистента (`assistant/chat.jsonl`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatEntry {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub at: Option<f64>,
    #[serde(default)]
    pub seq: Option<u64>,
    #[serde(default)]
    pub after_meeting: bool,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Профиль голоса (`voices/<Имя>.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceProfile {
    pub name: String,
    pub role: Option<String>,
    pub sample_count: usize,
    pub embedding_dim: usize,
    pub last_date: Option<String>,
    #[serde(default)]
    pub has_avatar: bool,
}

/// Полный файл голоса на диске (`voices/<Имя>.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VoiceFile {
    #[serde(default)]
    pub samples: Vec<VoiceSample>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceSample {
    pub embedding: Vec<f32>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub recording: Option<String>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Фильтр списка библиотеки.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LibraryQuery {
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub category_id: Option<String>,
    #[serde(default)]
    pub group_id: Option<String>,
    #[serde(default)]
    pub speaker: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

/// Статистика библиотеки и индекса.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LibraryStats {
    pub total_recordings: usize,
    pub transcribed_count: usize,
    pub total_duration_s: f64,
    pub voices_count: usize,
    pub categories: Vec<String>,
    pub speakers: Vec<String>,
    pub indexed_in_ms: u64,
}

/// Задача или обещание, извлечённое из итогов встречи или добавленное вручную.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionItem {
    pub id: String,
    pub recording_id: String,
    pub recording_title: String,
    pub recording_started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_id: Option<String>,
    pub who: String,
    pub what: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub due: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_s: Option<f64>,
    /// `"open"` | `"done"` | `"dismissed"`
    #[serde(default = "default_action_status")]
    pub status: String,
    #[serde(default)]
    pub is_manual: bool,
    #[serde(default)]
    pub created_at: String,
}

fn default_action_status() -> String {
    "open".to_string()
}

/// Фильтр списка задач и обещаний.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ActionItemsFilter {
    /// `"open"` | `"done"` | `"dismissed"` | `"all"`
    #[serde(default)]
    pub status: Option<String>,
    /// `"all"` | `"mine"` | `"others"`
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub who: Option<String>,
    #[serde(default)]
    pub group_id: Option<String>,
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub owner_name: Option<String>,
}

/// Краткая ссылка на прошлую встречу в брифинге по голосу.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BriefingMeeting {
    pub id: String,
    pub title: String,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

/// Автоматический брифинг по участнику, узнанному по голосу во время звонка.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpeakerBriefing {
    pub speaker: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    pub recent_meetings: Vec<BriefingMeeting>,
    pub open_tasks: Vec<ActionItem>,
    pub detected_at_s: f64,
}

/// Снятый во время встречи слайд или снимок экрана (`slides/slides.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SlideCapture {
    pub id: String,
    pub filename: String,
    pub at_s: f64,
    #[serde(default)]
    pub manual: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
}

/// Пункт живой повестки встречи (`agenda.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgendaItem {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}
