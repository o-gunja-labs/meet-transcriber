//! Нейросетевое шумоподавление речи (GTCRN, ~523 КБ ONNX через `sherpa-onnx 2.0.4`).
//!
//! Работает адаптивно (`DenoiseMode::Auto`):
//! - оценивает шумовой пол (`p20`) и SNR дорожки за < 3 мс;
//! - если дорожка чистая (студийный микрофон), шумодав не запускается (0 мс оверхеда);
//! - если дорожка шумная (вентилятор, эхо комнаты, плохой микрофон, `noise_floor > 0.0040` или `SNR < 18 дБ`),
//!   очищает только речевые острова (с паддингом ±0.35 с) параллельно на CPU.

use crate::audio::TARGET_SAMPLE_RATE;
use crate::models::{model_path, perf_cores, MODEL_GTCRN_DENOISER};
use sherpa_onnx::{
    OfflineSpeechDenoiser, OfflineSpeechDenoiserConfig, OfflineSpeechDenoiserGtcrnModelConfig,
    OfflineSpeechDenoiserModelConfig,
};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

const ISLAND_MERGE_GAP_S: f64 = 1.2;
const ISLAND_PAD_S: f64 = 0.35;
const MAX_ISLAND_S: f64 = 45.0;
const FADE_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize * 25) / 1000; // 25 ms
const FULL_CHUNK_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize) * 30; // 30 с
const FULL_OVERLAP_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize) / 2; // 0.5 с
const FULL_TRIM_HEAD: usize = (TARGET_SAMPLE_RATE as usize) / 8; // 125 мс разогрева RNN
const FULL_FADE_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize) / 8; // 125 мс crossfade

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DenoiseMode {
    Auto,
    Always,
    Off,
}

impl DenoiseMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "always" | "on" | "true" => DenoiseMode::Always,
            "off" | "none" | "false" => DenoiseMode::Off,
            _ => DenoiseMode::Auto,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct TrackNoiseStats {
    pub noise_floor: f32,
    pub speech_p90: f32,
    pub snr_db: f32,
}

impl TrackNoiseStats {
    /// Считаем дорожку шумной, если заметный фоновый гул (`> 0.0040`) или низкий SNR (`< 18 дБ`),
    /// при условии что на дорожке вообще есть речь.
    pub fn is_noisy(&self) -> bool {
        self.speech_p90 > 0.006 && (self.noise_floor > 0.0040 || self.snr_db < 18.0)
    }
}

/// Оценить уровень шумового пола и SNR 16 кГц моно дорожки по 100 мс кадрам.
pub fn assess_track_noise(pcm: &[f32]) -> TrackNoiseStats {
    const FRAME_100MS: usize = TARGET_SAMPLE_RATE as usize / 10;
    if pcm.len() < FRAME_100MS * 3 {
        return TrackNoiseStats {
            noise_floor: 0.0,
            speech_p90: 0.0,
            snr_db: 40.0,
        };
    }

    let mut rms_vals: Vec<f32> = Vec::with_capacity(pcm.len() / FRAME_100MS + 1);
    for frame in pcm.chunks(FRAME_100MS) {
        if frame.len() < FRAME_100MS / 2 {
            continue;
        }
        let sum_sq: f64 = frame.iter().map(|&s| (s as f64) * (s as f64)).sum();
        let rms = (sum_sq / frame.len() as f64).sqrt() as f32;
        if rms > 1e-6 {
            rms_vals.push(rms);
        }
    }
    if rms_vals.len() < 3 {
        return TrackNoiseStats {
            noise_floor: 0.0,
            speech_p90: 0.0,
            snr_db: 40.0,
        };
    }
    rms_vals.sort_by(|a, b| a.total_cmp(b));
    let noise_floor = rms_vals[(rms_vals.len() * 20 / 100).min(rms_vals.len() - 1)];
    let speech_p90 = rms_vals[(rms_vals.len() * 90 / 100).min(rms_vals.len() - 1)];
    let snr_db = if noise_floor <= 1e-6 {
        40.0
    } else {
        20.0 * (speech_p90 / noise_floor).max(1e-4).log10()
    };

    TrackNoiseStats {
        noise_floor,
        speech_p90,
        snr_db,
    }
}

/// Сгруппировать VAD-спаны в компактные острова с паддингом ±0.35 с (и ограничением 45 с для параллелизма).
fn build_denoise_islands(spans: &[(f64, f64)], audio_len: usize) -> Vec<(usize, usize)> {
    if spans.is_empty() || audio_len == 0 {
        return Vec::new();
    }
    let sr = TARGET_SAMPLE_RATE as f64;
    let dur = audio_len as f64 / sr;
    let mut sorted: Vec<(f64, f64)> = spans
        .iter()
        .copied()
        .filter(|(s, e)| *e > *s && *s < dur)
        .collect();
    sorted.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (s, e) in sorted {
        let ps = (s - ISLAND_PAD_S).max(0.0);
        let pe = (e + ISLAND_PAD_S).min(dur);
        if let Some(last) = merged.last_mut() {
            if ps <= last.1 + ISLAND_MERGE_GAP_S && (pe - last.0) <= MAX_ISLAND_S {
                last.1 = last.1.max(pe);
                continue;
            }
        }
        // Если одиночный спан > MAX_ISLAND_S — бьём на куски по MAX_ISLAND_S
        let mut cur = ps;
        while pe - cur > MAX_ISLAND_S {
            merged.push((cur, cur + MAX_ISLAND_S));
            cur += MAX_ISLAND_S;
        }
        if pe > cur + 0.05 {
            merged.push((cur, pe));
        }
    }

    merged
        .into_iter()
        .filter_map(|(s, e)| {
            let i0 = ((s * sr).floor() as usize).min(audio_len);
            let i1 = ((e * sr).ceil() as usize).min(audio_len);
            (i1 > i0 + 320).then_some((i0, i1))
        })
        .collect()
}

pub struct SpeechDenoiser {
    denoiser: OfflineSpeechDenoiser,
}

impl SpeechDenoiser {
    /// Загрузить модель GTCRN (`gtcrn_simple.onnx`), если она установлена в `models_dir`.
    pub fn load(models_dir: &Path) -> Option<Self> {
        let path = model_path(models_dir, MODEL_GTCRN_DENOISER).ok()?;
        let cfg = OfflineSpeechDenoiserConfig {
            model: OfflineSpeechDenoiserModelConfig {
                gtcrn: OfflineSpeechDenoiserGtcrnModelConfig {
                    model: Some(path.to_string_lossy().into_owned()),
                },
                num_threads: 1,
                debug: false,
                provider: Some("cpu".to_string()),
                ..Default::default()
            },
        };
        let denoiser = OfflineSpeechDenoiser::create(&cfg)?;
        Some(Self { denoiser })
    }

    /// Очистить речевые интервалы дорожки `pcm` через GTCRN.
    /// Возвращает `(processed_pcm, was_applied)`.
    pub fn denoise_speech_spans(
        &self,
        pcm: &[f32],
        spans: &[(f64, f64)],
        mode: DenoiseMode,
    ) -> (Vec<f32>, bool) {
        if pcm.is_empty() || spans.is_empty() || mode == DenoiseMode::Off {
            return (pcm.to_vec(), false);
        }
        if mode == DenoiseMode::Auto {
            let stats = assess_track_noise(pcm);
            if !stats.is_noisy() {
                return (pcm.to_vec(), false);
            }
        }

        let islands = build_denoise_islands(spans, pcm.len());
        if islands.is_empty() {
            return (pcm.to_vec(), false);
        }

        let total = islands.len();
        let workers = (perf_cores() as usize).clamp(1, 4).min(total);
        let denoised_slices: Vec<Mutex<Option<Vec<f32>>>> =
            (0..total).map(|_| Mutex::new(None)).collect();

        if workers > 1 && total >= 2 {
            let next_idx = AtomicUsize::new(0);
            std::thread::scope(|s| {
                for _ in 0..workers {
                    let next_ref = &next_idx;
                    let islands_ref = &islands;
                    let slots_ref = &denoised_slices;
                    s.spawn(move || loop {
                        let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                        if idx >= total {
                            break;
                        }
                        let (i0, i1) = islands_ref[idx];
                        let out = self.denoiser.run(&pcm[i0..i1], TARGET_SAMPLE_RATE as i32);
                        *slots_ref[idx].lock().unwrap() = Some(out.samples);
                    });
                }
            });
        } else {
            for (idx, &(i0, i1)) in islands.iter().enumerate() {
                let out = self.denoiser.run(&pcm[i0..i1], TARGET_SAMPLE_RATE as i32);
                *denoised_slices[idx].lock().unwrap() = Some(out.samples);
            }
        }

        // Копируем очищенные острова обратно в выходной буфер с плавным 25 мс crossfade на краях
        let mut out_buf = pcm.to_vec();
        for ((i0, i1), slot) in islands.into_iter().zip(denoised_slices) {
            let Some(clean) = slot.into_inner().unwrap() else {
                continue;
            };
            let len = (i1 - i0).min(clean.len());
            if len == 0 {
                continue;
            }
            let fade = FADE_SAMPLES.min(len / 4);
            for k in 0..len {
                let alpha = if fade > 0 && k < fade {
                    k as f32 / fade as f32
                } else if fade > 0 && k + fade >= len {
                    (len - 1 - k) as f32 / fade as f32
                } else {
                    1.0
                };
                out_buf[i0 + k] = out_buf[i0 + k] * (1.0 - alpha) + clean[k] * alpha;
            }
        }

        (out_buf, true)
    }

    /// Очистить всю 16 кГц дорожку целиком через GTCRN с перекрытием чанков
    /// и плавной склейкой (без перепадов шумового пола между речью и паузами при прослушивании).
    pub fn denoise_full_track(&self, pcm: &[f32]) -> Vec<f32> {
        let total_len = pcm.len();
        if total_len == 0 {
            return Vec::new();
        }
        if total_len <= FULL_CHUNK_SAMPLES {
            let out = self.denoiser.run(pcm, TARGET_SAMPLE_RATE as i32);
            let mut buf = out.samples;
            buf.resize(total_len, 0.0);
            return buf;
        }

        let step = FULL_CHUNK_SAMPLES.saturating_sub(FULL_OVERLAP_SAMPLES).max(1);
        let mut ranges: Vec<(usize, usize)> = Vec::new();
        let mut start = 0usize;
        while start < total_len {
            let end = (start + FULL_CHUNK_SAMPLES).min(total_len);
            ranges.push((start, end));
            if end >= total_len {
                break;
            }
            start += step;
        }

        type DenoisedChunk = (usize, Vec<f32>);
        let total_chunks = ranges.len();
        let workers = (perf_cores() as usize).clamp(1, 4).min(total_chunks);
        let slots: Vec<Mutex<Option<DenoisedChunk>>> =
            (0..total_chunks).map(|_| Mutex::new(None)).collect();

        if workers > 1 && total_chunks >= 2 {
            let next_idx = AtomicUsize::new(0);
            std::thread::scope(|s| {
                for _ in 0..workers {
                    let next_ref = &next_idx;
                    let ranges_ref = &ranges;
                    let slots_ref = &slots;
                    s.spawn(move || loop {
                        let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                        if idx >= total_chunks {
                            break;
                        }
                        let (i0, i1) = ranges_ref[idx];
                        let out = self.denoiser.run(&pcm[i0..i1], TARGET_SAMPLE_RATE as i32);
                        *slots_ref[idx].lock().unwrap() = Some((i0, out.samples));
                    });
                }
            });
        } else {
            for (idx, &(i0, i1)) in ranges.iter().enumerate() {
                let out = self.denoiser.run(&pcm[i0..i1], TARGET_SAMPLE_RATE as i32);
                *slots[idx].lock().unwrap() = Some((i0, out.samples));
            }
        }

        let chunks: Vec<(usize, Vec<f32>)> = slots
            .into_iter()
            .filter_map(|m| m.into_inner().ok().flatten())
            .collect();
        stitch_chunks(total_len, &chunks)
    }

    /// Быстрая очистка короткого живого речевого фрагмента в Live HUD (только если он шумный).
    pub fn denoise_live_if_noisy(&self, pcm: &[f32]) -> Option<Vec<f32>> {
        if pcm.len() < 3200 {
            return None;
        }
        let stats = assess_track_noise(pcm);
        if !stats.is_noisy() {
            return None;
        }
        let res = self.denoiser.run(pcm, TARGET_SAMPLE_RATE as i32);
        if res.samples.is_empty() {
            None
        } else {
            Some(res.samples)
        }
    }
}

/// Бесшовно склеить перекрывающиеся чанки шумоподавления в буфер точной длины `total_len`.
/// Для каждого последующего чанка пропускает первые `FULL_TRIM_HEAD` сэмплов разогрева RNN,
/// затем делает линейный crossfade на `FULL_FADE_SAMPLES`.
fn stitch_chunks(total_len: usize, chunks: &[(usize, Vec<f32>)]) -> Vec<f32> {
    let mut out = vec![0.0f32; total_len];
    for &(start, ref samples) in chunks {
        if samples.is_empty() || start >= total_len {
            continue;
        }
        if start == 0 {
            let n = samples.len().min(total_len);
            out[..n].copy_from_slice(&samples[..n]);
            continue;
        }
        let trim = FULL_TRIM_HEAD.min(samples.len());
        let dst_start = start + trim;
        if dst_start >= total_len {
            continue;
        }
        let src = &samples[trim..];
        let avail = src.len().min(total_len - dst_start);
        let fade = FULL_FADE_SAMPLES.min(avail);
        for (k, &sample) in src.iter().enumerate().take(fade) {
            let alpha = (k + 1) as f32 / (fade + 1) as f32;
            let idx = dst_start + k;
            out[idx] = out[idx] * (1.0 - alpha) + sample * alpha;
        }
        if avail > fade {
            out[dst_start + fade..dst_start + avail].copy_from_slice(&src[fade..avail]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assess_track_noise_distinguishes_clean_and_noisy_signals() {
        let sr = TARGET_SAMPLE_RATE as usize;
        // Clean: 1s silence + 2s speech tone (0.12)
        let mut clean = vec![0.0002f32; sr];
        for i in 0..(2 * sr) {
            let t = i as f32 / sr as f32;
            clean.push(0.12 * (2.0 * std::f32::consts::PI * 300.0 * t).sin());
        }
        let s_clean = assess_track_noise(&clean);
        assert!(!s_clean.is_noisy(), "clean signal flagged noisy: {s_clean:?}");

        // Noisy: 1s loud fan hum (0.025) + 2s speech (0.09)
        let mut noisy = Vec::with_capacity(3 * sr);
        for i in 0..sr {
            let t = i as f32 / sr as f32;
            noisy.push(0.025 * (2.0 * std::f32::consts::PI * 150.0 * t).sin());
        }
        for i in 0..(2 * sr) {
            let t = i as f32 / sr as f32;
            noisy.push(0.09 * (2.0 * std::f32::consts::PI * 300.0 * t).sin());
        }
        let s_noisy = assess_track_noise(&noisy);
        assert!(s_noisy.is_noisy(), "noisy signal not detected: {s_noisy:?}");
    }

    #[test]
    fn build_denoise_islands_merges_close_spans_and_caps_length() {
        let sr = TARGET_SAMPLE_RATE as usize;
        let islands = build_denoise_islands(&[(1.0, 4.0), (4.5, 8.0), (15.0, 20.0)], 30 * sr);
        assert_eq!(islands.len(), 2);
        // First two merged with ±0.35s pad
        assert!((islands[0].0 as f64 / sr as f64 - 0.65).abs() < 0.02);
        assert!((islands[0].1 as f64 / sr as f64 - 8.35).abs() < 0.02);
        // Third separate
        assert!((islands[1].0 as f64 / sr as f64 - 14.65).abs() < 0.02);
    }

    #[test]
    fn stitch_chunks_preserves_length_and_smooths_boundaries() {
        let total = 20_000usize;
        let c0 = (0usize, vec![0.0f32; 12_000]);
        let c1 = (8_000usize, vec![1.0f32; 12_000]);
        let out = stitch_chunks(total, &[c0, c1]);
        assert_eq!(out.len(), total);
        // До зоны кроссфейда (start + FULL_TRIM_HEAD = 10_000) остаётся первый чанк
        assert!((out[9_999] - 0.0).abs() < 1e-6);
        // В середине зоны кроссфейда (10_000..12_000) плавный переход между 0 и 1
        let mid = out[11_000];
        assert!(mid > 0.4 && mid < 0.6, "expected smooth crossfade, got {mid}");
        // После кроссфейда — второй чанк
        assert!((out[12_500] - 1.0).abs() < 1e-6);
    }
}
