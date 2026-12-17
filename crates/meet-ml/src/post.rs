//! Пост-обработка транскрипта: умное удаление эха с микрофона (`dedupe_mic_echo` с оценкой
//! акустического лага L* и RMS-отношением), хронологическое сведение дорожек с разбиением
//! длинных реплик `sys` вокруг коротких вставок `mic`, и атомарная запись `transcript.json`
//! + `words.json` + `speakers.json` в формате, полностью совместимом с Meet 0.6.x.

use crate::asr::RawSegment;
use crate::audio::TARGET_SAMPLE_RATE;
use crate::diarize::SpeakerCluster;
use meet_core::paths::write_atomic;
use meet_core::{AsrInfo, Segment, Transcript, WordTiming};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;

const LAG_MIN_S: f64 = -0.5;
const LAG_MAX_S: f64 = 1.5;
const LONG_SYS_TURN_SPLIT_S: f64 = 6.0;

#[derive(Debug, Clone)]
pub struct AttributedSegment {
    pub seg: Segment,
    pub words: Vec<WordTiming>,
}

/// Убрать эхо колонок с дорожки микрофона (обёртка без PCM, полностью совместимая с прежней сигнатурой).
pub fn dedupe_mic_echo(sys: &[RawSegment], mic: Vec<RawSegment>) -> (Vec<RawSegment>, usize) {
    dedupe_mic_echo_with_pcm(sys, mic, &[], &[])
}

/// Умное удаление эха с микрофона:
/// 1. Оценивает доминирующий акустический лаг `L*` ∈ `[-0.5 с, +1.5 с]` по совпадениям `sys` и `mic`.
/// 2. Требует совпадения по времени с учётом `L*` + сильного лексического перекрытия (или RMS-отношения при наличии PCM).
/// 3. Не удаляет живые короткие реплики подтверждения вроде «Да, хорошо», сказанные через 1–2 с ПОСЛЕ собеседника.
pub fn dedupe_mic_echo_with_pcm(
    sys: &[RawSegment],
    mic: Vec<RawSegment>,
    sys_pcm: &[f32],
    mic_pcm: &[f32],
) -> (Vec<RawSegment>, usize) {
    if sys.is_empty() || mic.is_empty() {
        return (mic, 0);
    }

    let sys_words_cache: Vec<Vec<String>> = sys.iter().map(|s| normalized_words(&s.text)).collect();
    let dominant_lag = estimate_dominant_lag(sys, &sys_words_cache, &mic);
    let has_pcm = !sys_pcm.is_empty() && !mic_pcm.is_empty();

    let mut kept = Vec::with_capacity(mic.len());
    let mut dropped = 0usize;

    for m in mic {
        let m_words = normalized_words(&m.text);
        if m_words.is_empty() {
            continue;
        }
        let m_dur = (m.end - m.start).max(0.05);
        let is_short_ack = m_words.len() <= 2 && m_dur <= 1.8;

        // Определяем целевой интервал на шкале `sys`
        let (aligned_s, aligned_e, pad_before, pad_after) = match dominant_lag {
            Some(lag) => {
                // Сдвигаем `mic` обратно в шкалу `sys` на `L*`
                let ms = m.start - lag;
                let me = m.end - lag;
                if is_short_ack {
                    (ms, me, 0.35, 0.35)
                } else {
                    (ms, me, 0.65, 0.65)
                }
            }
            None => {
                if is_short_ack {
                    // Для коротких реплик без известного лага требуем реальное наложение во время `sys`
                    // (не трогаем «Да, хорошо» через 1–2 с ПОСЛЕ конца реплики собеседника!)
                    (m.start, m.end, 0.45, 0.25)
                } else {
                    (m.start, m.end, 1.5, 0.5)
                }
            }
        };

        let mut sys_bag: HashSet<&str> = HashSet::new();
        let mut max_temporal_overlap = 0.0f64;

        for (s_idx, s) in sys.iter().enumerate() {
            if s.end >= aligned_s - pad_before && s.start <= aligned_e + pad_after {
                let ov = s.end.min(aligned_e + 0.15) - s.start.max(aligned_s - 0.15);
                if ov > max_temporal_overlap {
                    max_temporal_overlap = ov;
                }
                for w in &sys_words_cache[s_idx] {
                    sys_bag.insert(w.as_str());
                }
            }
        }

        if sys_bag.is_empty() {
            kept.push(m);
            continue;
        }

        let hits = m_words
            .iter()
            .filter(|w| sys_bag.contains(w.as_str()))
            .count();
        let ratio = hits as f32 / m_words.len() as f32;

        // Проверяем RMS-отношение при наличии PCM
        let rms_info = if has_pcm {
            let lag_for_rms = dominant_lag.unwrap_or(0.0);
            let mic_rms = slice_rms(mic_pcm, m.start, m.end);
            let sys_rms = slice_rms(
                sys_pcm,
                (m.start - lag_for_rms).max(0.0),
                (m.end - lag_for_rms).max(0.0),
            );
            Some((mic_rms, sys_rms))
        } else {
            None
        };

        let is_echo = if is_short_ack {
            // Короткое подтверждение удаляем только если оно реально совпадает по времени с `sys`
            // (с учётом L*), 100% слов совпали И микрофон не громче системного звука.
            let time_aligned = max_temporal_overlap > 0.0;
            let energy_ok = rms_info.is_none_or(|(m_rms, s_rms)| s_rms > 0.005 && m_rms <= s_rms * 0.85);
            time_aligned && ratio >= 0.99 && energy_ok
        } else {
            // Обычная фраза >= 3 слов:
            // Если по PCM системный звук почти молчит, а микрофон громкий — не считаем это эхом,
            // кроме экстремального дословного совпадения (>= 0.85 на >= 4 словах).
            let loud_mic_silent_sys = rms_info
                .is_some_and(|(m_rms, s_rms)| s_rms < 0.008 && m_rms > s_rms * 2.5);
            let quiet_bleed = rms_info
                .is_some_and(|(m_rms, s_rms)| s_rms > 0.01 && m_rms < s_rms * 0.55);

            if loud_mic_silent_sys {
                m_words.len() >= 4 && ratio >= 0.85 && max_temporal_overlap > 0.0
            } else if quiet_bleed && max_temporal_overlap > 0.0 {
                ratio >= 0.50
            } else {
                ratio >= 0.60
            }
        };

        if is_echo {
            dropped += 1;
        } else {
            kept.push(m);
        }
    }

    (kept, dropped)
}

/// Оценить доминирующий акустический лаг `L* = t_mic - t_sys` в диапазоне `[-0.5 с, +1.5 с]`.
fn estimate_dominant_lag(
    sys: &[RawSegment],
    sys_words_cache: &[Vec<String>],
    mic: &[RawSegment],
) -> Option<f64> {
    let mut lags: Vec<f64> = Vec::new();

    for m in mic {
        let m_words = normalized_words(&m.text);
        if m_words.len() < 2 {
            continue;
        }
        for (s_idx, s) in sys.iter().enumerate() {
            if s.end < m.start - LAG_MAX_S - 0.5 || s.start > m.end - LAG_MIN_S + 0.5 {
                continue;
            }
            let s_words = &sys_words_cache[s_idx];
            if s_words.is_empty() {
                continue;
            }
            let s_set: HashSet<&str> = s_words.iter().map(String::as_str).collect();
            let hits = m_words.iter().filter(|w| s_set.contains(w.as_str())).count();
            let ratio = hits as f32 / m_words.len() as f32;
            if ratio < 0.65 || (m_words.len() == 2 && hits < 2) {
                continue;
            }

            // Если есть пословные таймкоды на обеих дорожках — берём точные лаги совпадающих слов
            if !m.words.is_empty() && !s.words.is_empty() {
                let mut matched_any = false;
                for mw in &m.words {
                    let mw_norm = normalize_single_word(&mw.text);
                    if mw_norm.len() < 2 {
                        continue;
                    }
                    if let Some(sw) = s.words.iter().find(|w| {
                        normalize_single_word(&w.text) == mw_norm
                            && (mw.start - w.start) >= LAG_MIN_S
                            && (mw.start - w.start) <= LAG_MAX_S
                    }) {
                        lags.push(mw.start - sw.start);
                        matched_any = true;
                    }
                }
                if matched_any {
                    continue;
                }
            }

            // Иначе оцениваем позицию первого совпавшего слова пропорционально длительности `sys`
            if let Some(first_m) = m_words.first() {
                if let Some(pos) = s_words.iter().position(|w| w == first_m) {
                    let frac = pos as f64 / s_words.len().max(1) as f64;
                    let approx_sys_t = s.start + frac * (s.end - s.start).max(0.0);
                    let lag = m.start - approx_sys_t;
                    if (LAG_MIN_S..=LAG_MAX_S).contains(&lag) {
                        lags.push(lag);
                    }
                }
            }
        }
    }

    if lags.is_empty() {
        return None;
    }
    lags.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    // Скользящее окно шириной 0.35 с — ищем самую плотную моду лагов и берём её медиану
    let mut best_lo = 0usize;
    let mut best_hi = 0usize;
    let mut hi = 0usize;
    for lo in 0..lags.len() {
        while hi < lags.len() && lags[hi] - lags[lo] <= 0.35 {
            hi += 1;
        }
        if hi - lo > best_hi - best_lo {
            best_lo = lo;
            best_hi = hi;
        }
    }
    let cluster = &lags[best_lo..best_hi];
    Some(cluster[cluster.len() / 2])
}

fn slice_rms(pcm: &[f32], start_s: f64, end_s: f64) -> f32 {
    if pcm.is_empty() || end_s <= start_s {
        return 0.0;
    }
    let sr = TARGET_SAMPLE_RATE as f64;
    let i0 = ((start_s * sr).floor() as usize).min(pcm.len());
    let i1 = ((end_s * sr).ceil() as usize).min(pcm.len());
    if i1 <= i0 {
        return 0.0;
    }
    let energy: f64 = pcm[i0..i1]
        .iter()
        .map(|&x| (x as f64) * (x as f64))
        .sum();
    (energy / (i1 - i0) as f64).sqrt() as f32
}

/// Свести и отсортировать реплики `sys` и `mic`:
/// - если короткая вставка `mic` попадает строго внутрь длинной реплики `sys` (> 6 с) с пословными таймкодами,
///   делит `sys` вокруг точки вставки для естественного хронологического диалога;
/// - склеивает подряд идущие реплики одного спикера и одной дорожки с паузой <= 1.2 с.
pub fn interleave_and_merge(items: Vec<AttributedSegment>) -> Vec<AttributedSegment> {
    if items.is_empty() {
        return Vec::new();
    }

    // 1. Собираем временные метки коротких `mic`-вставок для разбиения длинных `sys`-реплик (> 6 с)
    let mut mic_points: Vec<f64> = items
        .iter()
        .filter(|it| {
            it.seg.track.as_deref() == Some("mic") && (it.seg.end - it.seg.start) <= LONG_SYS_TURN_SPLIT_S
        })
        .map(|it| it.seg.start)
        .collect();
    mic_points.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    // 2. Режем длинные `sys`-реплики (> 6 с) с пословными таймкодами вокруг внутренних `mic`-вставок
    let mut expanded: Vec<AttributedSegment> = Vec::with_capacity(items.len());
    for item in items {
        if item.seg.track.as_deref() == Some("sys")
            && (item.seg.end - item.seg.start) > LONG_SYS_TURN_SPLIT_S
            && item.words.len() >= 2
        {
            expanded.extend(split_long_sys_around_interjections(item, &mic_points));
        } else {
            expanded.push(item);
        }
    }

    // 3. Хронологическая сортировка
    expanded.sort_by(|a, b| {
        a.seg
            .start
            .partial_cmp(&b.seg.start)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                let ta = if a.seg.track.as_deref() == Some("mic") { 0 } else { 1 };
                let tb = if b.seg.track.as_deref() == Some("mic") { 0 } else { 1 };
                ta.cmp(&tb)
            })
    });

    // 4. Склеиваем подряд идущие реплики одного спикера на одной дорожке:
    //    при паузе <= 1.2 с всегда, а если предыдущая фраза оборвалась без знака конца предложения — до 2.0 с.
    let mut merged: Vec<AttributedSegment> = Vec::with_capacity(expanded.len());
    for item in expanded {
        if let Some(prev) = merged.last_mut() {
            let gap = item.seg.start - prev.seg.end;
            let same_speaker = prev.seg.speaker == item.seg.speaker;
            let same_track = prev.seg.track == item.seg.track;
            let prev_ended_sentence = prev
                .seg
                .text
                .trim_end()
                .ends_with(['.', '?', '!', '…']);
            let max_merge_gap = if prev_ended_sentence { 1.2 } else { 2.0 };
            if same_speaker
                && same_track
                && gap <= max_merge_gap
                && (item.seg.end - prev.seg.start) <= 25.0
            {
                prev.seg.end = prev.seg.end.max(item.seg.end);
                prev.seg.overlap |= item.seg.overlap;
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

fn split_long_sys_around_interjections(
    mut current: AttributedSegment,
    mic_points: &[f64],
) -> Vec<AttributedSegment> {
    let mut out = Vec::new();
    for &t in mic_points {
        if (current.seg.end - current.seg.start) <= LONG_SYS_TURN_SPLIT_S || current.words.len() < 2 {
            break;
        }
        // Вставка должна быть строго внутри реплики (не на самом краю ±0.5 с)
        if t <= current.seg.start + 0.5 || t >= current.seg.end - 0.5 {
            continue;
        }

        // Ищем индекс первого слова, начинающегося на или после `t` (точка разреза `split_idx`)
        let raw_idx = current
            .words
            .iter()
            .position(|w| w.start >= t)
            .unwrap_or(current.words.len());

        // Предпочитаем конец предложения или заметную паузу рядом в пределах [-1.2 с, +0.3 с] от `t`,
        // но гарантируем, что обе половины непусты и правая половина начинается >= t (или максимально близко).
        let mut split_idx = raw_idx;
        if split_idx == 0 {
            split_idx = 1;
        } else if split_idx >= current.words.len() {
            continue;
        }

        // Проверяем естественную границу предложения прямо перед `raw_idx` (в пределах 0.8 с до `t`)
        for cand in (1..=split_idx).rev() {
            let prev_w = &current.words[cand - 1];
            if t - prev_w.end > 0.8 {
                break;
            }
            if prev_w.text.trim_end().ends_with(['.', '?', '!', '…']) {
                split_idx = cand;
                break;
            }
        }

        if split_idx == 0 || split_idx >= current.words.len() {
            continue;
        }

        let right_words = current.words.split_off(split_idx);
        let left_words = current.words;

        let left_text = join_word_texts(&left_words);
        let right_text = join_word_texts(&right_words);
        if left_text.is_empty() || right_text.is_empty() {
            let mut restored = left_words;
            restored.extend(right_words);
            current.words = restored;
            continue;
        }

        let left_start = left_words.first().unwrap().start;
        let left_end = left_words.last().unwrap().end.max(left_start + 0.05);
        let right_start = right_words.first().unwrap().start;
        let right_end = right_words.last().unwrap().end.max(right_start + 0.05);

        let mut left_seg = current.seg.clone();
        left_seg.start = left_start;
        left_seg.end = left_end;
        left_seg.text = left_text;
        out.push(AttributedSegment {
            seg: left_seg,
            words: left_words,
        });

        current.seg.start = right_start;
        current.seg.end = right_end;
        current.seg.text = right_text;
        current.words = right_words;
    }

    out.push(current);
    out
}

fn join_word_texts(words: &[WordTiming]) -> String {
    words
        .iter()
        .map(|w| w.text.trim())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Отрендерить расшифровку в Markdown (`<date>_transcript.md`), совместимый с 0.6.8 и внешними скиллами.
pub fn render_transcript_markdown(title: &str, segments: &[Segment]) -> String {
    let mut out = format!("# {title}\n\n");
    for seg in segments {
        let total = seg.start.max(0.0).floor() as u64;
        let h = total / 3600;
        let m = (total % 3600) / 60;
        let s = total % 60;
        let ts = if h > 0 {
            format!("{h:02}:{m:02}:{s:02}")
        } else {
            format!("{m:02}:{s:02}")
        };
        out.push_str(&format!("**[{ts}] {}:** {}\n\n", seg.speaker, seg.text));
    }
    out
}

/// Записать `<YYYY-MM-DD>_transcript.md` атомарно рядом с `transcript.json`.
pub fn write_transcript_markdown(
    recording_dir: &Path,
    segments: &[Segment],
) -> io::Result<std::path::PathBuf> {
    let folder_name = recording_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("meeting");
    let date_prefix = folder_name.get(0..10).unwrap_or("meeting");
    let title = format!("Встреча — {date_prefix}");
    let md = render_transcript_markdown(&title, segments);
    let md_path = recording_dir.join(format!("{date_prefix}_transcript.md"));
    write_atomic(&md_path, md.as_bytes())?;
    Ok(md_path)
}

/// Записать `transcript.json`, `words.json`, `<date>_transcript.md` и (если есть спикеры) `<date>_speakers.json` атомарно.
pub fn write_transcript_outputs(
    recording_dir: &Path,
    items: &[AttributedSegment],
    clusters: &[SpeakerCluster],
    asr_preset: &str,
    phase: Option<&str>,
) -> io::Result<()> {
    write_transcript_outputs_with_meta(recording_dir, items, clusters, asr_preset, phase, None)
}

/// То же, что `write_transcript_outputs`, с сохранением отчёта `mic_split` в `transcript.json`.
pub fn write_transcript_outputs_with_meta(
    recording_dir: &Path,
    items: &[AttributedSegment],
    clusters: &[SpeakerCluster],
    asr_preset: &str,
    phase: Option<&str>,
    mic_split: Option<serde_json::Value>,
) -> io::Result<()> {
    let mut speakers_map = HashMap::new();
    for c in clusters {
        speakers_map.insert(c.label.clone(), c.display.clone());
    }

    let segments: Vec<Segment> = items.iter().map(|i| i.seg.clone()).collect();
    let mut extra = serde_json::Map::new();
    if let Some(ms) = mic_split {
        extra.insert("mic_split".to_string(), ms);
    }
    let transcript = Transcript {
        version: 1,
        title: None,
        source: None,
        created_at: None,
        phase: phase.map(String::from),
        diarization: None,
        asr_note: None,
        speakers: speakers_map,
        segments: segments.clone(),
        asr: Some(AsrInfo {
            backend: Some("sherpa-onnx".to_string()),
            device: Some("cpu".to_string()),
            model: Some(asr_preset.to_string()),
            extra: Default::default(),
        }),
        extra,
    };

    let tr_bytes = serde_json::to_vec_pretty(&transcript)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_atomic(&recording_dir.join("transcript.json"), &tr_bytes)?;

    // `words.json` в компактном формате 0.6.x: { version: 1, items: [[start, end, [[w_s, w_e, w_txt], ...]]] }
    write_words_json(recording_dir, items)?;

    if phase.is_none() {
        let _ = write_transcript_markdown(recording_dir, &segments);
    }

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

/// Атомарно записать `words.json` в компактном формате 0.6.x.
pub fn write_words_json(recording_dir: &Path, items: &[AttributedSegment]) -> io::Result<()> {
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
    write_atomic(&recording_dir.join("words.json"), &w_bytes)
}

/// Прочитать пословные таймкоды из `words.json`, если файл существует и соответствует `expected_len`.
pub fn read_words_json(recording_dir: &Path, expected_len: usize) -> Option<Vec<Vec<WordTiming>>> {
    let raw = std::fs::read_to_string(recording_dir.join("words.json")).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let items = val.get("items")?.as_array()?;
    if items.len() != expected_len {
        return None;
    }
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let arr = item.as_array()?;
        let words_arr = arr.get(2).and_then(|v| v.as_array());
        let mut seg_words = Vec::new();
        if let Some(ws) = words_arr {
            for w in ws {
                if let Some(wa) = w.as_array() {
                    if let (Some(s), Some(e), Some(t)) = (
                        wa.first().and_then(|v| v.as_f64()),
                        wa.get(1).and_then(|v| v.as_f64()),
                        wa.get(2).and_then(|v| v.as_str()),
                    ) {
                        seg_words.push(WordTiming {
                            start: s,
                            end: e,
                            text: t.to_string(),
                        });
                    }
                }
            }
        }
        out.push(seg_words);
    }
    Some(out)
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn normalize_single_word(s: &str) -> String {
    s.to_lowercase()
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_string()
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

    #[test]
    fn dedupe_preserves_genuine_short_acknowledgment_after_sys_speaker() {
        let sys = vec![RawSegment {
            start: 10.0,
            end: 15.0,
            text: "Да, это хорошо работает в продакшене, давайте фиксировать план.".into(),
            words: vec![],
            track: "sys".into(),
            avg_confidence: 0.92,
        }];
        // Живая короткая реплика через 1.2 с ПОСЛЕ окончания `sys` — НЕ эхо!
        let mic = vec![RawSegment {
            start: 16.2,
            end: 17.0,
            text: "Да, хорошо.".into(),
            words: vec![],
            track: "mic".into(),
            avg_confidence: 0.95,
        }];
        let (kept, dropped) = dedupe_mic_echo(&sys, mic);
        assert_eq!(dropped, 0);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].text, "Да, хорошо.");
    }

    #[test]
    fn interleave_splits_long_sys_turn_around_mic_interjection() {
        let sys_long = AttributedSegment {
            seg: Segment {
                start: 0.0,
                end: 10.0,
                speaker: "Алиса".into(),
                text: "Сначала мы обновим базу данных. Потом запустим миграцию сервисов.".into(),
                uncertain: false,
                overlap: false,
                track: Some("sys".into()),
                extra: Default::default(),
            },
            words: vec![
                WordTiming { start: 0.0, end: 1.0, text: " Сначала".into() },
                WordTiming { start: 1.1, end: 2.0, text: " мы".into() },
                WordTiming { start: 2.1, end: 3.0, text: " обновим".into() },
                WordTiming { start: 3.1, end: 3.9, text: " базу".into() },
                WordTiming { start: 4.0, end: 4.8, text: " данных.".into() },
                WordTiming { start: 5.5, end: 6.5, text: " Потом".into() },
                WordTiming { start: 6.6, end: 7.8, text: " запустим".into() },
                WordTiming { start: 7.9, end: 8.9, text: " миграцию".into() },
                WordTiming { start: 9.0, end: 10.0, text: " сервисов.".into() },
            ],
        };
        let mic_interjection = AttributedSegment {
            seg: Segment {
                start: 5.0,
                end: 5.4,
                speaker: "Вы".into(),
                text: "Да, согласен.".into(),
                uncertain: false,
                overlap: false,
                track: Some("mic".into()),
                extra: Default::default(),
            },
            words: vec![
                WordTiming { start: 5.0, end: 5.2, text: " Да,".into() },
                WordTiming { start: 5.2, end: 5.4, text: " согласен.".into() },
            ],
        };

        let merged = interleave_and_merge(vec![sys_long, mic_interjection]);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].seg.speaker, "Алиса");
        assert_eq!(merged[0].seg.text, "Сначала мы обновим базу данных.");
        assert_eq!(merged[1].seg.speaker, "Вы");
        assert_eq!(merged[1].seg.text, "Да, согласен.");
        assert_eq!(merged[2].seg.speaker, "Алиса");
        assert_eq!(merged[2].seg.text, "Потом запустим миграцию сервисов.");
    }

    #[test]
    fn dedupe_with_pcm_estimates_lag_and_respects_rms_ratio() {
        let sr = TARGET_SAMPLE_RATE as usize;
        // 15 с дорожки:
        // [1.0..4.0] sys говорит громко (0.3), mic ловит тихое эхо [1.4..4.4] (лаг +0.4 с, RMS 0.05)
        // [8.0..10.0] sys почти молчит (0.001), mic громкий (0.3) — даже при похожих словах оставляем!
        let mut sys_pcm = vec![0.001f32; 15 * sr];
        let mut mic_pcm = vec![0.001f32; 15 * sr];
        for s in &mut sys_pcm[sr..(4 * sr)] {
            *s = 0.3;
        }
        for s in &mut mic_pcm[(sr * 14 / 10)..(sr * 44 / 10)] {
            *s = 0.05;
        }
        for s in &mut mic_pcm[(8 * sr)..(10 * sr)] {
            *s = 0.3;
        }

        let sys = vec![
            RawSegment {
                start: 1.0,
                end: 4.0,
                text: "Проверяем настройку кластера перед релизом".into(),
                words: vec![],
                track: "sys".into(),
                avg_confidence: 0.9,
            },
            RawSegment {
                start: 7.5,
                end: 10.0,
                text: "Нужно проверить сервис".into(),
                words: vec![],
                track: "sys".into(),
                avg_confidence: 0.9,
            },
        ];
        let mic = vec![
            RawSegment {
                start: 1.4,
                end: 4.4,
                text: "Проверяем настройку кластера перед релизом".into(),
                words: vec![],
                track: "mic".into(),
                avg_confidence: 0.8,
            },
            RawSegment {
                start: 8.0,
                end: 10.0,
                text: "Нужно проверить сервис сейчас".into(),
                words: vec![],
                track: "mic".into(),
                avg_confidence: 0.95,
            },
        ];

        let (kept, dropped) = dedupe_mic_echo_with_pcm(&sys, mic, &sys_pcm, &mic_pcm);
        assert_eq!(dropped, 1);
        assert_eq!(kept.len(), 1);
        assert!(kept[0].text.contains("сейчас"));
    }
}
