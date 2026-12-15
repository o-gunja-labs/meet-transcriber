//! Кольцевой буфер 16 кГц моно PCM (для живой расшифровки Этапа 4) и атомарные измерители уровня.

use crate::encoder::DownsamplerTo16k;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

pub const LIVE_SAMPLE_RATE: u32 = 16_000;
const RING_MAX_SECONDS: usize = 60;
const RING_CAPACITY: usize = LIVE_SAMPLE_RATE as usize * RING_MAX_SECONDS;

/// Атомарные пиковые/RMS-уровни обеих дорожек (0.0..1.0) для UI без блокировок.
#[derive(Default)]
pub struct LevelMeter {
    mic_bits: AtomicU32,
    sys_bits: AtomicU32,
}

impl LevelMeter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn update_mic(&self, samples: &[f32]) {
        self.mic_bits
            .store(compute_level(samples).to_bits(), Ordering::Relaxed);
    }

    pub fn update_sys(&self, samples: &[f32]) {
        self.sys_bits
            .store(compute_level(samples).to_bits(), Ordering::Relaxed);
    }

    pub fn mic(&self) -> f32 {
        f32::from_bits(self.mic_bits.load(Ordering::Relaxed))
    }

    pub fn sys(&self) -> f32 {
        f32::from_bits(self.sys_bits.load(Ordering::Relaxed))
    }
}

/// Перцептивный уровень сигнала 0.0..1.0 (мягкая компрессия для живого индикатора).
pub fn compute_level(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let stride = (samples.len() / 64).max(1);
    let mut peak = 0.0f32;
    let mut sum_sq = 0.0f32;
    let mut count = 0usize;
    let mut idx = 0usize;
    while idx < samples.len() {
        let v = samples[idx].abs();
        if v > peak {
            peak = v;
        }
        sum_sq += v * v;
        count += 1;
        idx += stride;
    }
    let rms = if count > 0 {
        (sum_sq / count as f32).sqrt()
    } else {
        0.0
    };
    // Смешиваем RMS и пик + лёгкая логарифмическая кривая (sqrt), чтобы обычная речь давала 0.25..0.75
    let blended = (rms * 0.7 + peak * 0.3).clamp(0.0, 1.0);
    blended.sqrt().clamp(0.0, 1.0)
}

/// Проверка, что весь буфер состоит из точных нулей (признак запрета микрофона на macOS).
pub fn is_exact_zeros(samples: &[f32]) -> bool {
    samples.iter().all(|&s| s == 0.0)
}

struct RingInner {
    buf: VecDeque<f32>,
    total_pushed: u64,
    downsampler: DownsamplerTo16k,
    scratch: Vec<f32>,
}

/// Потокобезопасный кольцевой буфер 16 кГц моно для одной дорожки.
pub struct PcmRing {
    inner: Mutex<RingInner>,
}

impl PcmRing {
    pub fn new(input_rate: u32) -> Self {
        Self {
            inner: Mutex::new(RingInner {
                buf: VecDeque::with_capacity(RING_CAPACITY),
                total_pushed: 0,
                downsampler: DownsamplerTo16k::new(input_rate),
                scratch: Vec::with_capacity(4096),
            }),
        }
    }

    pub fn push_48k(&self, samples_48k: &[f32]) {
        if samples_48k.is_empty() {
            return;
        }
        let Ok(mut g) = self.inner.lock() else {
            return;
        };
        let mut scratch = std::mem::take(&mut g.scratch);
        scratch.clear();
        g.downsampler.push_mono(samples_48k, &mut scratch);
        for &s in &scratch {
            if g.buf.len() >= RING_CAPACITY {
                g.buf.pop_front();
            }
            g.buf.push_back(s);
        }
        g.total_pushed += scratch.len() as u64;
        g.scratch = scratch;
    }

    /// Долить тишину в кольцевой буфер, чтобы курсор живой расшифровки не расходился с таймлайном Opus.
    pub fn push_silence_48k(&self, samples_48k: usize) {
        if samples_48k == 0 {
            return;
        }
        let Ok(mut g) = self.inner.lock() else {
            return;
        };
        let zeros = [0.0f32; 960];
        let mut scratch = std::mem::take(&mut g.scratch);
        let mut left = samples_48k;
        while left > 0 {
            let n = left.min(zeros.len());
            scratch.clear();
            g.downsampler.push_mono(&zeros[..n], &mut scratch);
            for &s in &scratch {
                if g.buf.len() >= RING_CAPACITY {
                    g.buf.pop_front();
                }
                g.buf.push_back(s);
            }
            g.total_pushed += scratch.len() as u64;
            left -= n;
        }
        g.scratch = scratch;
    }

    /// Прочитать все новые сэмплы начиная с глобального курсора `cursor`.
    /// Возвращает `(samples, new_cursor)`.
    pub fn read_since(&self, cursor: u64) -> (Vec<f32>, u64) {
        let Ok(g) = self.inner.lock() else {
            return (Vec::new(), cursor);
        };
        let end = g.total_pushed;
        if cursor >= end {
            return (Vec::new(), end);
        }
        let oldest = end.saturating_sub(g.buf.len() as u64);
        let start = cursor.max(oldest);
        let skip = (start - oldest) as usize;
        let out: Vec<f32> = g.buf.iter().skip(skip).copied().collect();
        (out, end)
    }
}

/// Пара кольцевых буферов (`mic` + `sys`) для подписки живой расшифровки.
pub struct PcmTap {
    pub mic: PcmRing,
    pub sys: PcmRing,
}

impl Default for PcmTap {
    fn default() -> Self {
        Self {
            mic: PcmRing::new(crate::encoder::OPUS_SAMPLE_RATE),
            sys: PcmRing::new(crate::encoder::OPUS_SAMPLE_RATE),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_ring_decimates_with_fir_and_tracks_silence_timeline() {
        let ring = PcmRing::new(crate::encoder::OPUS_SAMPLE_RATE);
        let one_sec_48k = vec![0.25f32; 48_000];
        ring.push_48k(&one_sec_48k);
        let (samples, cursor) = ring.read_since(0);
        assert_eq!(samples.len(), 16_000);
        assert_eq!(cursor, 16_000);
        assert!((samples[8_000] - 0.25).abs() < 1e-4);

        // Долив 0.5 с тишины на 48 кГц сдвигает курсор ровно на 8000 сэмплов (0.5 с при 16 кГц)
        ring.push_silence_48k(24_000);
        let (sil, cursor2) = ring.read_since(cursor);
        assert_eq!(sil.len(), 8_000);
        assert_eq!(cursor2, 24_000);
        assert!(sil[100..].iter().all(|&x| x.abs() < 1e-6));
    }
}
