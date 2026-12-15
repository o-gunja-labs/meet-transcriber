//! Пост-обработка транскрипта: удаление эха с микрофона (`mic_dedupe`),
//! хронологическое сведение дорожек и атомарная запись `transcript.json` + `words.json` + `speakers.json`
//! в формате, полностью совместимом с Meet 0.6.x.

use crate::asr::RawSegment;
use crate::diarize::SpeakerCluster;
use meet_core::paths::write_atomic;
use meet_core::{AsrInfo, Segment, Transcript, WordTiming};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct AttributedSegment {
    pub seg: Segment,
    pub words: Vec<WordTiming>,
}

/// Убрать эхо колонок с дорожки микрофона: если >= 60% значимых слов сегмента `mic`
/// совпадает с речью `sys` в окне [-1.5 с, +2.5 с] — это утечка колонок, а не голос владельца.
pub fn dedupe_mic_echo(sys: &[RawSegment], mic: Vec<RawSegment>) -> (Vec<RawSegment>, usize) {
    if sys.is_empty() || mic.is_empty() {
        return (mic, 0);
    }
    let mut kept = Vec::with_capacity(mic.len());
    let mut dropped = 0usize;

    for m in mic {
        let m_words = normalized_words(&m.text);
        if m_words.is_empty() {
            continue;
        }
        let mut sys_bag: HashSet<String> = HashSet::new();
        for s in sys {
            if s.end >= m.start - 1.5 && s.start <= m.end + 2.5 {
                for w in normalized_words(&s.text) {
                    sys_bag.insert(w);
                }
            }
        }
        if !sys_bag.is_empty() {
            let hits = m_words.iter().filter(|w| sys_bag.contains(*w)).count();
            let ratio = hits as f32 / m_words.len() as f32;
            if ratio >= 0.60 {
                dropped += 1;
                continue;
            }
        }
        kept.push(m);
    }

    (kept, dropped)
}

/// Свести и отсортировать реплики `sys` и `mic`, склеив подряд идущие реплики одного спикера с паузой <= 1.2 с.
pub fn interleave_and_merge(mut items: Vec<AttributedSegment>) -> Vec<AttributedSegment> {
    items.sort_by(|a, b| {
        a.seg
            .start
            .partial_cmp(&b.seg.start)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut merged: Vec<AttributedSegment> = Vec::with_capacity(items.len());
    for item in items {
        if let Some(prev) = merged.last_mut() {
            let gap = item.seg.start - prev.seg.end;
            let same_speaker = prev.seg.speaker == item.seg.speaker;
            let same_track = prev.seg.track == item.seg.track;
            if same_speaker && same_track && gap <= 1.2 && (item.seg.end - prev.seg.start) <= 25.0 {
                prev.seg.end = prev.seg.end.max(item.seg.end);
                if !item.seg.text.is_empty() {
                    if !prev.seg.text.is_empty() {
                        prev.seg.text.push(' ');
                    }
                    prev.seg.text.push_str(item.seg.text.trim());
                }
                prev.words.extend(item.words);
                continue;
            }
        }
        merged.push(item);
    }
    merged
}

/// Записать `transcript.json`, `words.json` и (если есть спикеры) `<date>_speakers.json` атомарно.
pub fn write_transcript_outputs(
    recording_dir: &Path,
    items: &[AttributedSegment],
    clusters: &[SpeakerCluster],
    asr_preset: &str,
    phase: Option<&str>,
) -> io::Result<()> {
    let mut speakers_map = HashMap::new();
    for c in clusters {
        speakers_map.insert(c.label.clone(), c.display.clone());
    }

    let segments: Vec<Segment> = items.iter().map(|i| i.seg.clone()).collect();
    let transcript = Transcript {
        version: 1,
        title: None,
        source: None,
        created_at: None,
        phase: phase.map(String::from),
        diarization: None,
        asr_note: None,
        speakers: speakers_map,
        segments,
        asr: Some(AsrInfo {
            backend: Some("sherpa-onnx".to_string()),
            device: Some("cpu".to_string()),
            model: Some(asr_preset.to_string()),
        }),
        extra: Default::default(),
    };

    let tr_bytes = serde_json::to_vec_pretty(&transcript)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_atomic(&recording_dir.join("transcript.json"), &tr_bytes)?;

    // `words.json` в компактном формате 0.6.x: { version: 1, items: [[start, end, [[w_s, w_e, w_txt], ...]]] }
    let word_items: Vec<serde_json::Value> = items
        .iter()
        .map(|it| {
            let ws: Vec<serde_json::Value> = it
                .words
                .iter()
                .map(|w| json!([round2(w.start), round2(w.end), w.text]))
                .collect();
            json!([round2(it.seg.start), round2(it.seg.end), ws])
        })
        .collect();
    let words_json = json!({ "version": 1, "items": word_items });
    let w_bytes = serde_json::to_vec(&words_json)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_atomic(&recording_dir.join("words.json"), &w_bytes)?;

    if !clusters.is_empty() && phase.is_none() {
        let folder_name = recording_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("meeting");
        let date_prefix = folder_name.get(0..10).unwrap_or("meeting");
        let spk_json = json!({
            "model": "wespeaker_en_voxceleb_resnet34_LM.onnx",
            "source": folder_name,
            "date": date_prefix,
            "speakers": clusters,
        });
        let s_bytes = serde_json::to_vec_pretty(&spk_json)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        write_atomic(
            &recording_dir.join(format!("{date_prefix}_speakers.json")),
            &s_bytes,
        )?;
    }

    Ok(())
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn normalized_words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 2)
        .map(String::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedupe_removes_echo_bleed_from_mic() {
        let sys = vec![RawSegment {
            start: 19.5,
            end: 24.1,
            text: "Подскажите, имеет ли смысл на текущий момент поднимать ребаланс?".into(),
            words: vec![],
            track: "sys".into(),
            avg_confidence: 0.9,
        }];
        let mic = vec![
            RawSegment {
                start: 20.6,
                end: 24.0,
                text: "Имеет ли смысл на текущий момент поднимать?".into(),
                words: vec![],
                track: "mic".into(),
                avg_confidence: 0.8,
            },
            RawSegment {
                start: 26.0,
                end: 28.0,
                text: "Да, конечно, давайте поднимем прямо сейчас.".into(),
                words: vec![],
                track: "mic".into(),
                avg_confidence: 0.9,
            },
        ];
        let (kept, dropped) = dedupe_mic_echo(&sys, mic);
        assert_eq!(dropped, 1);
        assert_eq!(kept.len(), 1);
        assert!(kept[0].text.contains("давайте поднимем"));
    }
}
