//! Распознавание речи (Silero VAD v5 + GigaAM-v4 / Whisper через sherpa-onnx)
//! с пословными таймкодами, поддержкой hotwords и фильтром галлюцинаций.

use crate::audio::TARGET_SAMPLE_RATE;
use crate::models::{
    model_path, perf_cores, ModelError, MODEL_GIGAAM_V4, MODEL_SILERO_VAD, MODEL_WHISPER_TURBO,
};
use meet_core::WordTiming;
use sherpa_onnx::{
    OfflineModelConfig, OfflineRecognizer, OfflineRecognizerConfig, OfflineTransducerModelConfig,
    OfflineWhisperModelConfig, SileroVadModelConfig, VadModelConfig, VoiceActivityDetector,
};
use std::path::Path;
use thiserror::Error;

const SEGMENT_GAP_S: f64 = 1.5;

const PHANTOM_PHRASES: &[&str] = &[
    "субтитры создавал",
    "продолжение следует",
    "спасибо за просмотр",
    "подписывайтесь на канал",
    "редактор субтитров",
    "благодарю за внимание",
    "thanks for watching",
    "thank you for watching",
];

const ISOLATED_NOISE_TOKENS: &[&str] = &["mm-hmm", "mm-hm", "mhm", "uh-huh", "uh-uh"];

#[derive(Debug, Error)]
pub enum AsrError {
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error("Не удалось инициализировать VAD или модель распознавания: {0}")]
    Init(String),
}

#[derive(Debug, Clone)]
pub struct RawSegment {
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub words: Vec<WordTiming>,
    pub track: String,
    pub avg_confidence: f32,
}

pub struct AsrEngine {
    preset: String,
    vad: VoiceActivityDetector,
    recognizer: OfflineRecognizer,
}

impl AsrEngine {
    pub fn load(models_dir: &Path, preset: &str, language: &str) -> Result<Self, AsrError> {
        let threads = perf_cores();
        let vad_file = model_path(models_dir, MODEL_SILERO_VAD)?;

        let vad_cfg = VadModelConfig {
            silero_vad: SileroVadModelConfig {
                model: Some(vad_file.to_string_lossy().into_owned()),
                threshold: 0.45,
                min_silence_duration: 0.4,
                min_speech_duration: 0.25,
                window_size: 512,
                max_speech_duration: 20.0,
            },
            sample_rate: TARGET_SAMPLE_RATE as i32,
            num_threads: 2,
            provider: Some("cpu".to_string()),
            ..Default::default()
        };

        let vad = VoiceActivityDetector::create(&vad_cfg, 60.0)
            .ok_or_else(|| AsrError::Init("Silero VAD".into()))?;

        let recognizer = match preset {
            "whisper-turbo" | "whisper-large-v3" => {
                let enc = model_path(models_dir, MODEL_WHISPER_TURBO)?;
                let dir = enc.parent().unwrap();
                let cfg = OfflineRecognizerConfig {
                    model_config: OfflineModelConfig {
                        whisper: OfflineWhisperModelConfig {
                            encoder: Some(enc.to_string_lossy().into_owned()),
                            decoder: Some(
                                dir.join("turbo-decoder.int8.onnx")
                                    .to_string_lossy()
                                    .into_owned(),
                            ),
                            language: Some(if language == "auto" {
                                "".to_string()
                            } else {
                                language.to_string()
                            }),
                            task: Some("transcribe".to_string()),
                            tail_paddings: -1,
                            enable_token_timestamps: true,
                            enable_segment_timestamps: true,
                        },
                        tokens: Some(dir.join("turbo-tokens.txt").to_string_lossy().into_owned()),
                        num_threads: threads,
                        provider: Some("cpu".to_string()),
                        debug: false,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                OfflineRecognizer::create(&cfg)
                    .ok_or_else(|| AsrError::Init("Whisper turbo".into()))?
            }
            _ => {
                let enc = model_path(models_dir, MODEL_GIGAAM_V4)?;
                let dir = enc.parent().unwrap();
                let mut cfg = OfflineRecognizerConfig {
                    model_config: OfflineModelConfig {
                        transducer: OfflineTransducerModelConfig {
                            encoder: Some(enc.to_string_lossy().into_owned()),
                            decoder: Some(dir.join("decoder.onnx").to_string_lossy().into_owned()),
                            joiner: Some(dir.join("joiner.onnx").to_string_lossy().into_owned()),
                        },
                        tokens: Some(dir.join("tokens.txt").to_string_lossy().into_owned()),
                        model_type: Some("nemo_transducer".to_string()),
                        num_threads: threads,
                        provider: Some("cpu".to_string()),
                        debug: false,
                        ..Default::default()
                    },
                    decoding_method: Some("greedy_search".to_string()),
                    ..Default::default()
                };
                cfg.feat_config.sample_rate = TARGET_SAMPLE_RATE as i32;
                cfg.feat_config.feature_dim = 64;
                OfflineRecognizer::create(&cfg)
                    .ok_or_else(|| AsrError::Init("GigaAM-v4".into()))?
            }
        };

        Ok(Self {
            preset: preset.to_string(),
            vad,
            recognizer,
        })
    }

    pub fn preset(&self) -> &str {
        &self.preset
    }

    /// Распознать одну 16 кГц моно дорожку с прогрессом `(done_chunks, total_chunks)`.
    pub fn transcribe_pcm<F>(
        &self,
        pcm: &[f32],
        track: &str,
        hotwords: Option<&str>,
        mut on_progress: F,
    ) -> Vec<RawSegment>
    where
        F: FnMut(usize, usize),
    {
        if pcm.is_empty() {
            return Vec::new();
        }
        let raw_vad = self.run_vad(pcm);
        let chunks = merge_vad_chunks(raw_vad, pcm, 20.0, 0.6);
        let total = chunks.len();
        if total == 0 {
            return Vec::new();
        }

        let mut out = Vec::new();
        // На CPU `batch=1` без паддинга работает в 2.1× быстрее, чем `batch=8` (замер M2).
        for (idx, (start, end, slice)) in chunks.iter().enumerate() {
            let stream = match hotwords.map(str::trim).filter(|s| !s.is_empty()) {
                Some(hw) => self.recognizer.create_stream_with_hotwords(hw),
                None => self.recognizer.create_stream(),
            };
            stream.accept_waveform(TARGET_SAMPLE_RATE as i32, slice);
            self.recognizer.decode(&stream);

            if let Some(res) = stream.get_result() {
                let text = res.text.trim().to_string();
                let avg_conf = if res.ys_log_probs.is_empty() {
                    1.0
                } else {
                    let mean: f32 =
                        res.ys_log_probs.iter().sum::<f32>() / res.ys_log_probs.len() as f32;
                    mean.exp()
                };
                if !text.is_empty() && !is_hallucination(&text, avg_conf, *end - *start) {
                    let ts = res.timestamps.as_deref().unwrap_or(&[]);
                    let words = tokens_to_words(&res.tokens, ts, *start, *end);
                    let split = split_into_utterances(words, &text, *start, *end, track, avg_conf);
                    out.extend(split);
                }
            }
            on_progress(idx + 1, total);
        }
        out
    }

    fn run_vad(&self, samples: &[f32]) -> Vec<(f64, f64)> {
        self.vad.reset();
        let win = 512usize;
        let mut i = 0;
        let mut out = Vec::new();
        while i + win <= samples.len() {
            self.vad.accept_waveform(&samples[i..i + win]);
            while !self.vad.is_empty() {
                if let Some(seg) = self.vad.front() {
                    let s = seg.start() as f64 / TARGET_SAMPLE_RATE as f64;
                    let e = s + seg.n() as f64 / TARGET_SAMPLE_RATE as f64;
                    out.push((s, e));
                }
                self.vad.pop();
            }
            i += win;
        }
        if i < samples.len() {
            let mut tail = vec![0.0f32; win];
            let rem = samples.len() - i;
            tail[..rem].copy_from_slice(&samples[i..]);
            self.vad.accept_waveform(&tail);
        }
        self.vad.flush();
        while !self.vad.is_empty() {
            if let Some(seg) = self.vad.front() {
                let s = seg.start() as f64 / TARGET_SAMPLE_RATE as f64;
                let e = s + seg.n() as f64 / TARGET_SAMPLE_RATE as f64;
                out.push((s, e));
            }
            self.vad.pop();
        }
        out
    }

    /// Быстрое распознавание короткого живого окна (3–6 с, 16 кГц моно) из кольцевого буфера записи.
    pub fn transcribe_live_chunk(
        &mut self,
        pcm_16k: &[f32],
        offset_s: f64,
        track: &str,
        hotwords: Option<&str>,
    ) -> Vec<RawSegment> {
        if pcm_16k.len() < 3200 {
            return Vec::new();
        }
        let mut raw = self.transcribe_pcm(pcm_16k, track, hotwords, |_, _| {});
        for seg in &mut raw {
            seg.start += offset_s;
            seg.end += offset_s;
            for w in &mut seg.words {
                w.start += offset_s;
                w.end += offset_s;
            }
        }
        raw
    }
}

fn merge_vad_chunks(
    raw: Vec<(f64, f64)>,
    full_audio: &[f32],
    max_chunk_s: f64,
    max_gap_s: f64,
) -> Vec<(f64, f64, Vec<f32>)> {
    if raw.is_empty() {
        return Vec::new();
    }
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (s, e) in raw {
        if let Some(last) = merged.last_mut() {
            if s - last.1 <= max_gap_s && e - last.0 <= max_chunk_s {
                last.1 = e;
                continue;
            }
        }
        merged.push((s, e));
    }
    merged
        .into_iter()
        .filter_map(|(s, e)| {
            let i0 = ((s * TARGET_SAMPLE_RATE as f64).floor() as usize).min(full_audio.len());
            let i1 = ((e * TARGET_SAMPLE_RATE as f64).ceil() as usize).min(full_audio.len());
            if i1.saturating_sub(i0) < 1600 {
                return None;
            }
            Some((s, e, full_audio[i0..i1].to_vec()))
        })
        .collect()
}

fn tokens_to_words(
    tokens: &[String],
    timestamps: &[f32],
    chunk_start: f64,
    chunk_end: f64,
) -> Vec<WordTiming> {
    let mut words: Vec<WordTiming> = Vec::new();
    for (idx, tok) in tokens.iter().enumerate() {
        let ts = timestamps.get(idx).copied().unwrap_or(0.0) as f64 + chunk_start;
        let starts_word = tok.starts_with(' ') || tok.starts_with('\u{2581}') || words.is_empty();
        let piece = tok.trim_start_matches([' ', '\u{2581}']);
        if piece.is_empty() {
            continue;
        }
        if starts_word {
            if let Some(prev) = words.last_mut() {
                if prev.end <= prev.start {
                    prev.end = ts.max(prev.start + 0.04);
                }
            }
            words.push(WordTiming {
                start: ts,
                end: ts,
                text: format!(" {piece}"),
            });
        } else if let Some(cur) = words.last_mut() {
            cur.text.push_str(piece);
            cur.end = ts;
        }
    }
    if let Some(last) = words.last_mut() {
        last.end = chunk_end.max(last.start + 0.05);
    }
    words
}

/// Делит длинный 20-секундный кусок на естественные реплики по паузам > 1.5 с или концу предложения.
fn split_into_utterances(
    words: Vec<WordTiming>,
    fallback_text: &str,
    chunk_start: f64,
    chunk_end: f64,
    track: &str,
    avg_conf: f32,
) -> Vec<RawSegment> {
    if words.is_empty() {
        return vec![RawSegment {
            start: chunk_start,
            end: chunk_end,
            text: fallback_text.to_string(),
            words: Vec::new(),
            track: track.to_string(),
            avg_confidence: avg_conf,
        }];
    }

    let mut groups: Vec<Vec<WordTiming>> = vec![Vec::new()];
    for w in words {
        let should_break = if let Some(prev) = groups.last().and_then(|g| g.last()) {
            let gap = w.start - prev.end;
            let ended_sentence = prev
                .text
                .trim_end()
                .ends_with(['.', '?', '!', '…']);
            gap >= SEGMENT_GAP_S || (ended_sentence && groups.last().map_or(0, Vec::len) >= 5)
        } else {
            false
        };
        if should_break {
            groups.push(Vec::new());
        }
        groups.last_mut().unwrap().push(w);
    }

    groups
        .into_iter()
        .filter(|g| !g.is_empty())
        .map(|g| {
            let start = g.first().unwrap().start;
            let end = g.last().unwrap().end.max(start + 0.05);
            let text = g
                .iter()
                .map(|w| w.text.trim())
                .collect::<Vec<_>>()
                .join(" ");
            RawSegment {
                start,
                end,
                text,
                words: g,
                track: track.to_string(),
                avg_confidence: avg_conf,
            }
        })
        .collect()
}

/// Единый фильтр галлюцинаций (работает и в офлайне, и в живом режиме).
pub fn is_hallucination(text: &str, avg_confidence: f32, duration_s: f64) -> bool {
    let lower = text.trim().to_lowercase();
    if lower.is_empty() {
        return true;
    }
    if avg_confidence < 0.32 {
        return true;
    }
    // Короткие фантомы вроде «Да.» на шуме с низкой уверенностью
    if duration_s < 0.5 && avg_confidence < 0.52 && lower.split_whitespace().count() <= 1 {
        return true;
    }
    let cleaned = lower.trim_matches(|c: char| !c.is_alphanumeric() && c != '-');
    if ISOLATED_NOISE_TOKENS.contains(&cleaned) {
        return true;
    }
    if PHANTOM_PHRASES.iter().any(|p| lower.contains(p)) {
        return true;
    }
    // Петли повторений одного слова 5+ раз подряд
    let words: Vec<&str> = lower.split_whitespace().collect();
    if words.len() >= 5 {
        let mut streak = 1;
        for pair in words.windows(2) {
            if pair[0] == pair[1] {
                streak += 1;
                if streak >= 5 {
                    return true;
                }
            } else {
                streak = 1;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_phantom_loops_and_low_confidence() {
        assert!(is_hallucination("Субтитры создавал DimaTorzok", 0.9, 2.0));
        assert!(is_hallucination("да да да да да да", 0.8, 3.0));
        assert!(is_hallucination("Да.", 0.42, 0.3));
        assert!(is_hallucination("Mm-hmm.", 0.9, 0.2));
        assert!(!is_hallucination("Да, давайте начнём встречу.", 0.85, 1.8));
    }
}
