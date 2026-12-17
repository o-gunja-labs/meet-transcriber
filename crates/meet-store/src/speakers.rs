//! Панель спикеров: статистика по участникам встречи, переименование/объединение,
//! сохранение 256-dim эмбеддинга в базу голосов `voices/*.json` и отмена (Undo).

use crate::StoreError;
use meet_core::paths::write_atomic;
use meet_core::{Transcript, VoiceFile, VoiceSample};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceSuggestion {
    pub name: String,
    pub score_pct: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpeakerStats {
    pub name: String,
    pub segment_count: usize,
    pub duration_s: f64,
    pub share_pct: f64,
    pub sample_quote: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_start: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_end: Option<f64>,
    pub has_embedding: bool,
    pub in_voice_db: bool,
    #[serde(default)]
    pub suggestions: Vec<VoiceSuggestion>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpeakerPanelData {
    pub speakers: Vec<SpeakerStats>,
    pub can_undo: bool,
}

/// Собрать статистику по спикерам записи (доли времени, цитаты, наличие эмбеддинга и профиля в базе голосов).
pub fn list_recording_speakers(folder: &Path, voices_dir: &Path) -> Result<SpeakerPanelData, StoreError> {
    let tr_path = folder.join("transcript.json");
    if !tr_path.is_file() {
        return Ok(SpeakerPanelData {
            speakers: Vec::new(),
            can_undo: folder.join("transcript.json.bak").is_file(),
        });
    }
    let tr: Transcript = serde_json::from_str(&fs::read_to_string(&tr_path)?)?;
    let embeddings = load_recording_embeddings(folder);
    let voice_db = load_voice_db(voices_dir);
    let known_voices: HashSet<String> = voice_db.iter().map(|(n, _)| n.clone()).collect();

    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut durations: HashMap<String, f64> = HashMap::new();
    // (quote_text, start, end, score) — текст и таймкод ВСЕГДА берутся из одной и той же реплики
    let mut samples: HashMap<String, (String, f64, f64, i64)> = HashMap::new();
    let mut total_dur = 0.0f64;

    for seg in &tr.segments {
        let name: String = seg.speaker.nfc().collect();
        let dur = (seg.end - seg.start).max(0.0);
        *counts.entry(name.clone()).or_default() += 1;
        *durations.entry(name.clone()).or_default() += dur;
        total_dur += dur;

        let chars = seg.text.trim().chars().count();
        if chars == 0 {
            continue;
        }
        // Выбираем самую понятную и чистую реплику (без нахлёста, длиннее 1.2 с, 25–200 символов)
        let mut score: i64 = (chars.min(200) as i64) * 10;
        if chars > 220 {
            score -= 600;
        }
        if !seg.overlap {
            score += 500;
        }
        if dur >= 1.2 {
            score += 400;
        }
        if !seg.uncertain {
            score += 200;
        }
        let quote_text = if chars > 200 {
            format!("{}…", seg.text.trim().chars().take(195).collect::<String>())
        } else {
            seg.text.trim().to_string()
        };
        let replace = samples
            .get(&name)
            .is_none_or(|(_, _, _, prev_score)| score > *prev_score);
        if replace {
            samples.insert(name, (quote_text, seg.start, seg.end, score));
        }
    }

    let mut speakers: Vec<SpeakerStats> = counts
        .into_iter()
        .map(|(name, segment_count)| {
            let duration_s = durations.get(&name).copied().unwrap_or(0.0);
            let share_pct = if total_dur > 0.0 {
                (duration_s / total_dur * 1000.0).round() / 10.0
            } else {
                0.0
            };
            let emb_opt = embeddings.get(&name);
            let has_embedding = emb_opt.is_some();
            let in_voice_db = known_voices.contains(&name);
            let suggestions = emb_opt
                .map(|emb| top_voice_suggestions(emb, &voice_db, &name))
                .unwrap_or_default();
            let (sample_quote, sample_start, sample_end) = match samples.remove(&name) {
                Some((q, s, e, _)) => (q, Some(s), Some(e)),
                None => (String::new(), None, None),
            };
            SpeakerStats {
                sample_quote,
                sample_start,
                sample_end,
                name,
                segment_count,
                duration_s: (duration_s * 10.0).round() / 10.0,
                share_pct,
                has_embedding,
                in_voice_db,
                suggestions,
            }
        })
        .collect();

    speakers.sort_by(|a, b| {
        b.duration_s
            .partial_cmp(&a.duration_s)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    Ok(SpeakerPanelData {
        speakers,
        can_undo: folder.join("transcript.json.bak").is_file(),
    })
}

/// Переименовать или слить спикера `old_name` в `new_name` с сохранением резервной копии для Undo
/// и опциональным пополнением базы голосов `voices/<new_name>.json`.
pub fn rename_recording_speaker(
    folder: &Path,
    voices_dir: &Path,
    recording_id: &str,
    old_name: &str,
    new_name: &str,
    save_to_voice_db: bool,
) -> Result<usize, StoreError> {
    let old_nfc: String = old_name.trim().nfc().collect();
    let new_nfc: String = new_name.trim().nfc().collect();
    if old_nfc.is_empty() || new_nfc.is_empty() || old_nfc == new_nfc {
        return Ok(0);
    }

    let tr_path = folder.join("transcript.json");
    let raw = fs::read_to_string(&tr_path)?;
    // Сохраняем одношаговый Undo перед правкой
    write_atomic(&folder.join("transcript.json.bak"), raw.as_bytes())?;

    let mut tr: Transcript = serde_json::from_str(&raw)?;
    let mut updated = 0usize;
    for seg in &mut tr.segments {
        let cur: String = seg.speaker.nfc().collect();
        if cur == old_nfc {
            seg.speaker = new_nfc.clone();
            updated += 1;
        }
    }
    for val in tr.speakers.values_mut() {
        let cur: String = val.nfc().collect();
        if cur == old_nfc {
            *val = new_nfc.clone();
        }
    }

    let out = serde_json::to_string_pretty(&tr)?;
    write_atomic(&tr_path, out.as_bytes())?;

    if save_to_voice_db {
        let embeddings = load_recording_embeddings(folder);
        if let Some(emb) = embeddings.get(&old_nfc) {
            append_voice_sample(voices_dir, &new_nfc, emb.clone(), recording_id)?;
        }
    }

    // Обновляем отображаемое имя в `<date>_speakers.json`, чтобы повторное переименование
    // не потеряло связь с эмбеддингом спикера.
    rename_speaker_in_embeddings_file(folder, &old_nfc, &new_nfc);
    sync_transcript_markdown(folder, &tr.segments);

    Ok(updated)
}

/// Переназначить указанные реплики (`indices`) новому спикеру `new_speaker` с бэкапом для Undo.
pub fn relabel_recording_segments(
    folder: &Path,
    indices: &[usize],
    new_speaker: &str,
) -> Result<usize, StoreError> {
    let new_nfc: String = new_speaker.trim().nfc().collect();
    if new_nfc.is_empty() || indices.is_empty() {
        return Ok(0);
    }
    let tr_path = folder.join("transcript.json");
    let raw = fs::read_to_string(&tr_path)?;
    let mut tr: Transcript = serde_json::from_str(&raw)?;

    write_atomic(&folder.join("transcript.json.bak"), raw.as_bytes())?;

    let mut changed = 0usize;
    for &idx in indices {
        if let Some(seg) = tr.segments.get_mut(idx) {
            if seg.speaker != new_nfc {
                seg.speaker = new_nfc.clone();
                changed += 1;
            }
        }
    }
    if changed > 0 {
        let out = serde_json::to_string_pretty(&tr)?;
        write_atomic(&tr_path, out.as_bytes())?;
        sync_transcript_markdown(folder, &tr.segments);
    }
    Ok(changed)
}

pub fn sync_transcript_markdown(folder: &Path, segments: &[meet_core::Segment]) {
    let folder_name = folder
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("meeting");
    let date_prefix = folder_name.get(0..10).unwrap_or("meeting");
    let md = format_transcript_md(&format!("Встреча — {date_prefix}"), segments);
    let _ = write_atomic(
        &folder.join(format!("{date_prefix}_transcript.md")),
        md.as_bytes(),
    );
}

pub fn format_transcript_md(title: &str, segments: &[meet_core::Segment]) -> String {
    let mut out = format!("# {title}\n\n");
    for seg in segments {
        let ts = fmt_ts_compact(seg.start);
        out.push_str(&format!("**[{ts}] {}:** {}\n\n", seg.speaker, seg.text));
    }
    out
}

pub fn format_transcript_txt(segments: &[meet_core::Segment]) -> String {
    let mut out = String::new();
    for seg in segments {
        let ts = fmt_ts_compact(seg.start);
        out.push_str(&format!("[{ts}] {}: {}\n", seg.speaker, seg.text));
    }
    out
}

pub fn format_transcript_srt(segments: &[meet_core::Segment]) -> String {
    let mut out = String::new();
    for (i, seg) in segments.iter().enumerate() {
        out.push_str(&format!(
            "{}\n{} --> {}\n{}: {}\n\n",
            i + 1,
            fmt_ts_srt(seg.start),
            fmt_ts_srt(seg.end.max(seg.start + 0.5)),
            seg.speaker,
            seg.text
        ));
    }
    out
}

fn fmt_ts_compact(sec: f64) -> String {
    let total = sec.max(0.0).floor() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn fmt_ts_srt(sec: f64) -> String {
    let ms_total = (sec.max(0.0) * 1000.0).round() as u64;
    let ms = ms_total % 1000;
    let s_total = ms_total / 1000;
    let s = s_total % 60;
    let m = (s_total / 60) % 60;
    let h = s_total / 3600;
    format!("{h:02}:{m:02}:{s:02},{ms:03}")
}

fn rename_speaker_in_embeddings_file(folder: &Path, old_nfc: &str, new_nfc: &str) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if !name.ends_with("_speakers.json") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(mut val) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        let mut modified = false;
        if let Some(arr) = val.get_mut("speakers").and_then(|s| s.as_array_mut()) {
            for item in arr {
                let matches = item
                    .get("display")
                    .and_then(|d| d.as_str())
                    .map(|s| s.trim().nfc().collect::<String>() == old_nfc)
                    .unwrap_or(false)
                    || item
                        .get("label")
                        .and_then(|l| l.as_str())
                        .map(|s| s.trim().nfc().collect::<String>() == old_nfc)
                        .unwrap_or(false);
                if matches {
                    if let Some(obj) = item.as_object_mut() {
                        obj.insert("display".into(), serde_json::Value::String(new_nfc.to_string()));
                        modified = true;
                    }
                }
            }
        }
        if modified {
            if let Ok(bytes) = serde_json::to_vec_pretty(&val) {
                let _ = write_atomic(&path, &bytes);
            }
        }
    }
}

/// Отменить последнюю правку спикеров (`transcript.json.bak` -> `transcript.json`).
pub fn undo_speaker_edit(folder: &Path) -> Result<bool, StoreError> {
    let bak = folder.join("transcript.json.bak");
    if !bak.is_file() {
        return Ok(false);
    }
    let raw = fs::read(&bak)?;
    write_atomic(&folder.join("transcript.json"), &raw)?;
    let _ = fs::remove_file(&bak);
    if let Ok(tr) = serde_json::from_slice::<Transcript>(&raw) {
        sync_transcript_markdown(folder, &tr.segments);
    }
    Ok(true)
}

/// Отредактировать текст одной реплики в `transcript.json` с сохранением резервной копии для Undo.
pub fn edit_segment_text(folder: &Path, index: usize, new_text: &str) -> Result<bool, StoreError> {
    let tr_path = folder.join("transcript.json");
    let raw = fs::read_to_string(&tr_path)?;
    let mut tr: Transcript = serde_json::from_str(&raw)?;
    let Some(seg) = tr.segments.get_mut(index) else {
        return Ok(false);
    };
    let clean = new_text.trim();
    if clean.is_empty() || seg.text == clean {
        return Ok(false);
    }
    write_atomic(&folder.join("transcript.json.bak"), raw.as_bytes())?;
    seg.text = clean.to_string();
    let out = serde_json::to_string_pretty(&tr)?;
    write_atomic(&tr_path, out.as_bytes())?;
    invalidate_words_for_indices(folder, &[index]);
    sync_transcript_markdown(folder, &tr.segments);
    Ok(true)
}

/// Очистить пословные таймкоды в `words.json` для отредактированных сегментов,
/// чтобы интерфейс сразу показывал актуальный текст `seg.text` вместо устаревших слов.
pub fn invalidate_words_for_indices(folder: &Path, indices: &[usize]) {
    if indices.is_empty() {
        return;
    }
    let words_path = folder.join("words.json");
    let Ok(raw) = fs::read_to_string(&words_path) else {
        return;
    };
    let Ok(mut val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return;
    };
    let mut changed = false;
    if let Some(items) = val.get_mut("items").and_then(|v| v.as_array_mut()) {
        for &idx in indices {
            if let Some(item) = items.get_mut(idx) {
                if let Some(arr) = item.as_array_mut() {
                    if arr.len() >= 3 {
                        arr[2] = serde_json::json!([]);
                        changed = true;
                    }
                }
            }
        }
    }
    if changed {
        if let Ok(bytes) = serde_json::to_vec(&val) {
            let _ = write_atomic(&words_path, &bytes);
        }
    }
}

fn load_recording_embeddings(folder: &Path) -> HashMap<String, Vec<f32>> {
    let mut map = HashMap::new();
    let Ok(entries) = fs::read_dir(folder) else {
        return map;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if !name.ends_with("_speakers.json") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        if let Some(arr) = v.get("speakers").and_then(|s| s.as_array()) {
            for item in arr {
                let disp = item
                    .get("display")
                    .or_else(|| item.get("label"))
                    .and_then(|s| s.as_str());
                let emb: Option<Vec<f32>> = item
                    .get("embedding")
                    .and_then(|e| serde_json::from_value(e.clone()).ok());
                if let (Some(d), Some(e)) = (disp, emb) {
                    if !e.is_empty() {
                        map.insert(d.nfc().collect(), e);
                    }
                }
            }
        }
    }
    map
}

fn load_voice_db(voices_dir: &Path) -> Vec<(String, Vec<Vec<f32>>)> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(voices_dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let name: String = stem.nfc().collect();
        let vecs = fs::read_to_string(&p)
            .ok()
            .and_then(|s| serde_json::from_str::<VoiceFile>(&s).ok())
            .map(|vf| {
                vf.samples
                    .into_iter()
                    .filter(|s| !s.embedding.is_empty())
                    .map(|mut s| {
                        l2_norm(&mut s.embedding);
                        s.embedding
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        out.push((name, vecs));
    }
    out
}

fn top_voice_suggestions(
    emb: &[f32],
    db: &[(String, Vec<Vec<f32>>)],
    current_name: &str,
) -> Vec<VoiceSuggestion> {
    if emb.is_empty() || db.is_empty() {
        return Vec::new();
    }
    let mut q = emb.to_vec();
    l2_norm(&mut q);

    let mut scored: Vec<(String, f32)> = db
        .iter()
        .filter(|(n, vecs)| n != current_name && !vecs.is_empty())
        .filter_map(|(n, vecs)| {
            let best = vecs
                .iter()
                .filter(|v| v.len() == q.len())
                .map(|v| q.iter().zip(v.iter()).map(|(a, b)| a * b).sum::<f32>())
                .fold(-1.0f32, f32::max);
            if best >= 0.45 {
                Some((n.clone(), best))
            } else {
                None
            }
        })
        .collect();

    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    scored
        .into_iter()
        .take(3)
        .map(|(name, sim)| VoiceSuggestion {
            name,
            score_pct: (sim.clamp(0.0, 1.0) * 100.0).round() as u8,
        })
        .collect()
}

fn l2_norm(v: &mut [f32]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 1e-9 {
        for x in v.iter_mut() {
            *x /= norm;
        }
    }
}

fn append_voice_sample(
    voices_dir: &Path,
    name: &str,
    embedding: Vec<f32>,
    recording_id: &str,
) -> Result<(), StoreError> {
    fs::create_dir_all(voices_dir)?;
    let safe = crate::voices::validate_voice_name(name).unwrap_or_else(|_| {
        name.chars()
            .map(|c| {
                if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                    '_'
                } else {
                    c
                }
            })
            .collect::<String>()
            .trim()
            .trim_end_matches('.')
            .trim()
            .to_string()
    });
    if safe.is_empty() {
        return Ok(());
    }
    let path = voices_dir.join(format!("{safe}.json"));
    let mut vf: VoiceFile = if path.is_file() {
        fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    } else {
        VoiceFile::default()
    };

    let date = recording_id.get(..10).map(String::from);
    vf.samples.push(VoiceSample {
        embedding,
        source: Some("meet-1.0".into()),
        label: Some(name.to_string()),
        date,
        recording: Some(recording_id.to_string()),
        id: Some(Uuid::new_v4().simple().to_string()),
        extra: Default::default(),
    });
    let json = serde_json::to_string_pretty(&vf)?;
    write_atomic(&path, json.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn double_rename_preserves_embedding_and_saves_to_voice_db() {
        let dir = tempdir().unwrap();
        let rec = dir.path().join("2026-12-16_11-00");
        let voices = dir.path().join("voices");
        fs::create_dir_all(&rec).unwrap();
        fs::create_dir_all(&voices).unwrap();

        let transcript = serde_json::json!({
            "segments": [
                { "start": 0.0, "end": 4.0, "speaker": "Спикер 1", "text": "Привет всем" },
                { "start": 4.0, "end": 7.0, "speaker": "Вы", "text": "Начинаем" }
            ],
            "speakers": { "SPEAKER_00": "Спикер 1" }
        });
        fs::write(rec.join("transcript.json"), transcript.to_string()).unwrap();

        let speakers_json = serde_json::json!({
            "speakers": [
                {
                    "label": "SPEAKER_00",
                    "display": "Спикер 1",
                    "embedding": [0.5, 0.5, 0.5, 0.5]
                }
            ]
        });
        fs::write(
            rec.join("2026-12-16_speakers.json"),
            speakers_json.to_string(),
        )
        .unwrap();

        // 1. Первое переименование БЕЗ сохранения в базу голосов
        let n1 = rename_recording_speaker(&rec, &voices, "2026-12-16_11-00", "Спикер 1", "Коллега", false).unwrap();
        assert_eq!(n1, 1);
        assert!(!voices.join("Коллега.json").exists());

        // 2. Второе переименование С сохранением в базу — эмбеддинг не должен был потеряться!
        let n2 = rename_recording_speaker(&rec, &voices, "2026-12-16_11-00", "Коллега", "Иван Петров", true).unwrap();
        assert_eq!(n2, 1);
        assert!(voices.join("Иван Петров.json").is_file());

        // 3. Undo возвращает имя "Коллега"
        assert!(undo_speaker_edit(&rec).unwrap());
        let tr_after: Transcript =
            serde_json::from_str(&fs::read_to_string(rec.join("transcript.json")).unwrap()).unwrap();
        assert_eq!(tr_after.segments[0].speaker, "Коллега");

        // 4. Редактирование текста реплики
        assert!(edit_segment_text(&rec, 0, "Добрый день всем").unwrap());
        let tr_edited: Transcript =
            serde_json::from_str(&fs::read_to_string(rec.join("transcript.json")).unwrap()).unwrap();
        assert_eq!(tr_edited.segments[0].text, "Добрый день всем");
    }
}
