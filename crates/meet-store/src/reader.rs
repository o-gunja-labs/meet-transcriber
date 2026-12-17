//! Чтение самодостаточных папок записей Meet 0.6.x / 1.0 с диска.

use meet_core::{
    ActionItem, AgendaItem, Analysis, AvailableTracks, ChatEntry, RecordingDetail, RecordingMeta,
    RecordingSummary, SlideCapture, Transcript, WordTiming,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use unicode_normalization::UnicodeNormalization;

const DISCARDED_MARK: &str = ".meet-discarded";
const AUDIO_EXTS: &[&str] = &[
    "opus", "webm", "wav", "ogg", "m4a", "mp3", "flac", "mp4", "mkv", "mov",
];

/// Сырые проиндексированные данные одной папки записи для записи в SQLite.
pub struct ScannedRecording {
    pub summary: RecordingSummary,
    pub transcript_text: String,
    pub summary_text: String,
    pub action_items: Vec<ActionItem>,
    pub mtime_key: i64,
}

/// Является ли папка валидной записью Meet (не временной/удаляемой).
pub fn is_recording_dir(path: &Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name.starts_with('.') || name.starts_with("tmp-") {
        return false;
    }
    if path.join(DISCARDED_MARK).exists() {
        return false;
    }
    // Папка записи либо имеет имя YYYY-MM-DD_HH-MM..., либо содержит знакомые файлы Meet
    looks_like_date_id(name)
        || path.join("meta.json").exists()
        || path.join("transcript.json").exists()
        || find_track_file(path, "sys").is_some()
        || find_track_file(path, "mic").is_some()
        || find_track_file(path, "source").is_some()
}

fn looks_like_date_id(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() >= 16
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'_'
        && b[13] == b'-'
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
        && b[11..13].iter().all(u8::is_ascii_digit)
        && b[14..16].iter().all(u8::is_ascii_digit)
}

/// Быстрый отпечаток времени изменения ключевых файлов папки (для инкрементальной синхронизации).
pub fn folder_mtime_key(dir: &Path) -> i64 {
    let mut best = file_mtime_ms(dir);
    for rel in [
        "meta.json",
        "transcript.json",
        "summary.md",
        "analysis.json",
        "agenda.json",
        "slides/slides.json",
        "assistant",
        "assistant/chat.jsonl",
        "playback.json",
        "sys.opus",
        "mic.opus",
        "source.opus",
        "source.mp3",
        "source.m4a",
        "source.wav",
        "source.mp4",
        "playback.opus",
        "webm-playback.webm",
    ] {
        let m = file_mtime_ms(&dir.join(rel));
        if m > best {
            best = m;
        }
    }
    best
}

fn file_mtime_ms(path: &Path) -> i64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn find_track_file(dir: &Path, stem: &str) -> Option<PathBuf> {
    for ext in AUDIO_EXTS {
        let p = dir.join(format!("{stem}.{ext}"));
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Найти файл для воспроизведения выбранной дорожки (`both` | `sys` | `mic`).
pub fn resolve_audio_file(dir: &Path, track: &str) -> Option<PathBuf> {
    let prefer_webm = cfg!(target_os = "macos");
    match track {
        "sys" => find_track_file(dir, "sys").or_else(|| find_track_file(dir, "source")),
        "mic" => find_track_file(dir, "mic"),
        _ => {
            // «both» (сведённая дорожка): на macOS Safari/WKWebView отлично играет webm/opus,
            // fallback — playback.opus -> sys.opus -> source.* -> mic.opus
            if prefer_webm {
                let webm = dir.join("webm-playback.webm");
                if webm.is_file() {
                    return Some(webm);
                }
            }
            find_track_file(dir, "playback")
                .or_else(|| {
                    let webm = dir.join("webm-playback.webm");
                    webm.is_file().then_some(webm)
                })
                .or_else(|| find_track_file(dir, "sys"))
                .or_else(|| find_track_file(dir, "source"))
                .or_else(|| find_track_file(dir, "mic"))
        }
    }
}

pub fn read_meta(dir: &Path) -> RecordingMeta {
    let path = dir.join("meta.json");
    fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<RecordingMeta>(&s).ok())
        .unwrap_or_default()
}

/// Безопасное чтение `meta.json` перед записью:
/// если файл существует, но не парсится, возвращает ошибку, чтобы не перезаписать данные дефолтами.
pub fn read_meta_checked(dir: &Path) -> Result<RecordingMeta, crate::StoreError> {
    let path = dir.join("meta.json");
    if !path.is_file() {
        return Ok(RecordingMeta::default());
    }
    let raw = fs::read_to_string(&path)?;
    let meta = serde_json::from_str::<RecordingMeta>(&raw)?;
    Ok(meta)
}

pub fn read_transcript(dir: &Path) -> Option<Transcript> {
    let path = dir.join("transcript.json");
    let raw = fs::read_to_string(&path).ok()?;
    serde_json::from_str::<Transcript>(&raw).ok()
}

/// Читает `words.json` формата 0.6.x: `{ version, items: [ [seg_start, seg_end, [[w_start, w_end, text], ...]], ... ] }`.
pub fn read_words(dir: &Path) -> Option<Vec<Vec<WordTiming>>> {
    let path = dir.join("words.json");
    let raw = fs::read_to_string(&path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let items = val.get("items")?.as_array()?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let mut seg_words = Vec::new();
        if let Some(arr) = item.as_array() {
            // Формат 0.6.x: [seg_start, seg_end, [[start, end, text], ...]]
            if let Some(words_arr) = arr.get(2).and_then(Value::as_array) {
                for w in words_arr {
                    if let Some(wa) = w.as_array() {
                        let start = wa.first().and_then(Value::as_f64).unwrap_or(0.0);
                        let end = wa.get(1).and_then(Value::as_f64).unwrap_or(start);
                        let text = wa
                            .get(2)
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if !text.is_empty() {
                            seg_words.push(WordTiming { start, end, text });
                        }
                    }
                }
            }
        }
        out.push(seg_words);
    }
    Some(out)
}

pub fn read_summary_md(dir: &Path) -> Option<String> {
    let path = dir.join("summary.md");
    let raw = fs::read_to_string(&path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(raw)
    }
}

pub fn read_analysis(dir: &Path) -> Option<Analysis> {
    let path = dir.join("analysis.json");
    let raw = fs::read_to_string(&path).ok()?;
    serde_json::from_str::<Analysis>(&raw).ok()
}

/// Читает `assistant/chat.jsonl`, схлопывая патчи `rec: "patch"` (`set`) из 0.6.x и 1.0 по `id`.
pub fn read_chat(dir: &Path) -> Vec<ChatEntry> {
    let path = dir.join("assistant").join("chat.jsonl");
    let Ok(raw) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    parse_chat_jsonl(&raw)
}

/// Единый парсер `chat.jsonl`, совместимый с event-sourcing форматом 0.6.8 (`rec: "msg"` / `rec: "patch"`).
pub fn parse_chat_jsonl(raw: &str) -> Vec<ChatEntry> {
    let mut order: Vec<String> = Vec::new();
    let mut by_id: HashMap<String, ChatEntry> = HashMap::new();
    let mut fallback_idx = 0usize;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let Some(obj) = val.as_object() else {
            continue;
        };
        let is_patch = obj.get("rec").and_then(Value::as_str) == Some("patch");
        if is_patch {
            let Some(id) = obj.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                continue;
            };
            if let Some(existing) = by_id.get_mut(id) {
                if let Some(set_obj) = obj.get("set").and_then(Value::as_object) {
                    apply_chat_patch(existing, set_obj);
                } else {
                    apply_chat_patch(existing, obj);
                }
            }
            continue;
        }

        let Ok(entry) = serde_json::from_value::<ChatEntry>(val) else {
            continue;
        };
        let key = if entry.id.is_empty() {
            fallback_idx += 1;
            format!("_anon_{fallback_idx}")
        } else {
            entry.id.clone()
        };
        if let Some(existing) = by_id.get_mut(&key) {
            if entry.text.is_some() {
                existing.text = entry.text;
            }
            if !entry.kind.is_empty() {
                existing.kind = entry.kind;
            }
            if entry.at.is_some() {
                existing.at = entry.at;
            }
            if entry.seq.is_some() {
                existing.seq = entry.seq;
            }
            if entry.after_meeting {
                existing.after_meeting = true;
            }
            for (k, v) in entry.extra {
                existing.extra.insert(k, v);
            }
        } else {
            order.push(key.clone());
            by_id.insert(key, entry);
        }
    }

    order
        .into_iter()
        .filter_map(|k| by_id.remove(&k))
        .collect()
}

fn apply_chat_patch(target: &mut ChatEntry, patch: &serde_json::Map<String, Value>) {
    for (k, v) in patch {
        match k.as_str() {
            "rec" | "v" | "id" => {}
            "text" => {
                target.text = v.as_str().map(String::from);
            }
            "kind" => {
                if let Some(s) = v.as_str() {
                    target.kind = s.to_string();
                }
            }
            "at" => {
                if let Some(n) = v.as_f64() {
                    target.at = Some(n);
                }
            }
            "seq" => {
                if let Some(n) = v.as_u64() {
                    target.seq = Some(n);
                }
            }
            "after_meeting" => {
                if let Some(b) = v.as_bool() {
                    target.after_meeting = b;
                }
            }
            other => {
                target.extra.insert(other.to_string(), v.clone());
            }
        }
    }
}

/// Полное сканирование папки записи для SQLite FTS5.
pub fn scan_recording(dir: &Path) -> Option<ScannedRecording> {
    if !is_recording_dir(dir) {
        return None;
    }
    let id = dir.file_name()?.to_str()?.to_string();
    let mtime_key = folder_mtime_key(dir);
    let meta = read_meta(dir);
    let transcript = read_transcript(dir);
    let summary_md = read_summary_md(dir);
    let has_analysis = dir.join("analysis.json").is_file();
    let has_assistant_chat = dir.join("assistant").join("chat.jsonl").is_file();

    let tracks = AvailableTracks {
        sys: find_track_file(dir, "sys").is_some(),
        mic: find_track_file(dir, "mic").is_some(),
        source: find_track_file(dir, "source").is_some(),
        playback: find_track_file(dir, "playback").is_some()
            || dir.join("webm-playback.webm").is_file(),
    };
    let has_audio = tracks.sys || tracks.mic || tracks.source || tracks.playback;

    let started_at = extract_started_at(&id, transcript.as_ref());
    let (title, title_source) = resolve_title(&id, &meta, transcript.as_ref());

    let mut duration_s = 0.0_f64;
    let mut speakers = Vec::new();
    let mut seen = HashSet::new();
    let mut transcript_text = String::new();
    let mut transcript_phase = None;

    if let Some(ref tr) = transcript {
        transcript_phase = tr.phase.clone();
        for seg in &tr.segments {
            if seg.end > duration_s {
                duration_s = seg.end;
            }
            let spk: String = seg.speaker.trim().nfc().collect();
            if !spk.is_empty() && seen.insert(spk.clone()) {
                speakers.push(spk);
            }
            if !seg.text.is_empty() {
                if !transcript_text.is_empty() {
                    transcript_text.push(' ');
                }
                transcript_text.push_str(seg.text.trim());
            }
        }
    }

    // Если транскрипта ещё нет — берём длительность из meta.json (`duration_s`), затем из playback.json
    if duration_s == 0.0 {
        if let Some(d) = meta
            .extra
            .get("duration_s")
            .and_then(|v| v.as_f64())
            .filter(|&d| d > 0.0)
        {
            duration_s = d;
        } else if let Some(d) = read_playback_duration(dir) {
            duration_s = d;
        }
    }

    let summary = RecordingSummary {
        id,
        path: dir.to_string_lossy().into_owned(),
        title,
        title_source,
        started_at,
        duration_s,
        source: meta
            .source
            .clone()
            .or_else(|| transcript.as_ref().and_then(|t| t.source.clone()))
            .unwrap_or_else(|| "record".to_string()),
        category_id: meta.category.as_ref().and_then(|c| c.id.clone()),
        group_id: meta.group.clone(),
        speakers,
        has_transcript: transcript.is_some(),
        has_summary: summary_md.is_some(),
        has_analysis,
        has_assistant_chat,
        has_audio,
        tracks,
        kb_export_path: meta.kb_export.as_ref().and_then(|k| k.path.clone()),
        transcript_phase,
        snippet: None,
    };

    let summary_text = summary_md.unwrap_or_default();
    let mut action_items = crate::tasks::extract_action_items(
        &summary.id,
        &summary.title,
        &summary.started_at,
        summary.group_id.as_deref(),
        (!summary_text.is_empty()).then_some(summary_text.as_str()),
        None,
        transcript.as_ref(),
    );
    if action_items.is_empty() && has_analysis {
        let analysis = read_analysis(dir);
        action_items = crate::tasks::extract_action_items(
            &summary.id,
            &summary.title,
            &summary.started_at,
            summary.group_id.as_deref(),
            None,
            analysis.as_ref(),
            transcript.as_ref(),
        );
    }

    Some(ScannedRecording {
        summary,
        transcript_text,
        summary_text,
        action_items,
        mtime_key,
    })
}

/// Прочитать список снятых слайдов встречи из `<dir>/slides/slides.json`.
pub fn read_slides(dir: &Path) -> Vec<SlideCapture> {
    let slides_dir = dir.join("slides");
    let path = slides_dir.join("slides.json");
    let raw = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    let items: Vec<SlideCapture> = serde_json::from_str(&raw).unwrap_or_default();
    items
        .into_iter()
        .filter(|s| {
            !s.filename.is_empty()
                && !s.filename.contains(['/', '\\'])
                && slides_dir.join(&s.filename).is_file()
        })
        .collect()
}

/// Прочитать повестку встречи из `<dir>/agenda.json`.
pub fn read_agenda(dir: &Path) -> Vec<AgendaItem> {
    let path = dir.join("agenda.json");
    fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<AgendaItem>>(&s).ok())
        .unwrap_or_default()
}

/// Загрузить полную карточку записи с диска без повторного чтения `meta.json`/`transcript.json`/`summary.md`.
pub fn load_detail(dir: &Path) -> Option<RecordingDetail> {
    if !is_recording_dir(dir) {
        return None;
    }
    let id = dir.file_name()?.to_str()?.to_string();
    let meta = read_meta(dir);
    let transcript = read_transcript(dir);
    let summary_md = read_summary_md(dir);
    let words = read_words(dir);
    let analysis = read_analysis(dir);
    let chat = read_chat(dir);

    let tracks = AvailableTracks {
        sys: find_track_file(dir, "sys").is_some(),
        mic: find_track_file(dir, "mic").is_some(),
        source: find_track_file(dir, "source").is_some(),
        playback: find_track_file(dir, "playback").is_some()
            || dir.join("webm-playback.webm").is_file(),
    };
    let has_audio = tracks.sys || tracks.mic || tracks.source || tracks.playback;
    let started_at = extract_started_at(&id, transcript.as_ref());
    let (title, title_source) = resolve_title(&id, &meta, transcript.as_ref());

    let mut duration_s = 0.0_f64;
    let mut speakers = Vec::new();
    let mut seen = HashSet::new();
    let mut transcript_phase = None;

    if let Some(ref tr) = transcript {
        transcript_phase = tr.phase.clone();
        for seg in &tr.segments {
            if seg.end > duration_s {
                duration_s = seg.end;
            }
            let spk: String = seg.speaker.trim().nfc().collect();
            if !spk.is_empty() && seen.insert(spk.clone()) {
                speakers.push(spk);
            }
        }
    }
    if duration_s == 0.0 {
        if let Some(d) = meta
            .extra
            .get("duration_s")
            .and_then(|v| v.as_f64())
            .filter(|&d| d > 0.0)
        {
            duration_s = d;
        } else if let Some(d) = read_playback_duration(dir) {
            duration_s = d;
        }
    }

    let summary = RecordingSummary {
        id,
        path: dir.to_string_lossy().into_owned(),
        title,
        title_source,
        started_at,
        duration_s,
        source: meta
            .source
            .clone()
            .or_else(|| transcript.as_ref().and_then(|t| t.source.clone()))
            .unwrap_or_else(|| "record".to_string()),
        category_id: meta.category.as_ref().and_then(|c| c.id.clone()),
        group_id: meta.group.clone(),
        speakers,
        has_transcript: transcript.is_some(),
        has_summary: summary_md.is_some(),
        has_analysis: analysis.is_some(),
        has_assistant_chat: !chat.is_empty() || dir.join("assistant").join("chat.jsonl").is_file(),
        has_audio,
        tracks,
        kb_export_path: meta.kb_export.as_ref().and_then(|k| k.path.clone()),
        transcript_phase,
        snippet: None,
    };

    Some(RecordingDetail {
        summary,
        meta,
        transcript,
        words,
        summary_md,
        analysis,
        chat,
    })
}

fn read_playback_duration(dir: &Path) -> Option<f64> {
    for name in ["playback.json", "webm-playback.json"] {
        if let Ok(raw) = fs::read_to_string(dir.join(name)) {
            if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                if let Some(d) = v.get("duration_s").or_else(|| v.get("duration")).and_then(Value::as_f64) {
                    return Some(d);
                }
            }
        }
    }
    None
}

fn extract_started_at(id: &str, tr: Option<&Transcript>) -> String {
    if looks_like_date_id(id) {
        // "2026-12-15_10-16..." -> "2026-12-15T10:16:00"
        let date = &id[0..10];
        let hh = &id[11..13];
        let mm = &id[14..16];
        return format!("{date}T{hh}:{mm}:00");
    }
    if let Some(created) = tr.and_then(|t| t.created_at.as_deref()) {
        if !created.trim().is_empty() {
            return created.trim().to_string();
        }
    }
    id.to_string()
}

fn resolve_title(id: &str, meta: &RecordingMeta, tr: Option<&Transcript>) -> (String, String) {
    if let Some(t) = meta.title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let src = meta
            .title_source
            .clone()
            .unwrap_or_else(|| "user".to_string());
        return (t.to_string(), src);
    }
    if let Some(t) = tr
        .and_then(|tr| tr.title.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return (t.to_string(), "auto".to_string());
    }
    if looks_like_date_id(id) {
        let d = &id[0..10];
        let hh = &id[11..13];
        let mm = &id[14..16];
        return (format!("Встреча {d} {hh}:{mm}"), "auto".to_string());
    }
    (id.to_string(), "auto".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn uses_meta_duration_before_transcript_exists() {
        let root = tempdir().unwrap();
        let rec = root.path().join("2026-12-16_10-30");
        fs::create_dir_all(&rec).unwrap();
        fs::write(rec.join("mic.opus"), b"OggS-dummy").unwrap();
        fs::write(
            rec.join("meta.json"),
            r#"{ "title": "Синк команды", "title_source": "user", "duration_s": 142.5 }"#,
        )
        .unwrap();

        let scanned = scan_recording(&rec).expect("recording should scan");
        assert!((scanned.summary.duration_s - 142.5).abs() < 0.01);
        assert_eq!(scanned.summary.title, "Синк команды");
        assert_eq!(scanned.summary.title_source, "user");

        let detail = load_detail(&rec).expect("detail should load");
        assert!((detail.summary.duration_s - 142.5).abs() < 0.01);
    }
}
