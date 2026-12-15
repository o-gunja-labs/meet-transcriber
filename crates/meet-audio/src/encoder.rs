//! Потоковое кодирование дорожки в Ogg Opus (48 кГц моно, 64 кбит/с по умолчанию)
//! на чистом Rust (`opus-pure`) без временных WAV и внешнего ffmpeg.

use opus_pure::ogg::{OggOpusWriter, OpusHead, OpusTags};
use opus_pure::{Application, OpusEncoder};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use thiserror::Error;

/// Стандартная частота Opus Fullband (48 кГц).
pub const OPUS_SAMPLE_RATE: u32 = 48_000;
/// Длительность одного фрейма Opus: 20 мс при 48 кГц = 960 сэмплов.
pub const OPUS_FRAME_SAMPLES: usize = 960;

#[derive(Debug, Error)]
pub enum EncoderError {
    #[error("Ошибка ввода-вывода при записи Opus: {0}")]
    Io(#[from] std::io::Error),
    #[error("Ошибка кодека Opus: {0}")]
    Opus(String),
}

/// Простой потоковый линейный ресемплер в 48 кГц моно.
#[derive(Debug, Clone)]
pub struct StreamResampler {
    in_rate: u32,
    out_rate: u32,
    step: f64,
    phase: f64,
    last_sample: f32,
    has_last: bool,
}

impl StreamResampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let in_rate = in_rate.max(8_000);
        let out_rate = out_rate.max(8_000);
        Self {
            in_rate,
            out_rate,
            step: in_rate as f64 / out_rate as f64,
            phase: 0.0,
            last_sample: 0.0,
            has_last: false,
        }
    }

    pub fn push_mono(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if self.in_rate == self.out_rate {
            out.extend_from_slice(input);
            self.last_sample = *input.last().unwrap_or(&0.0);
            self.has_last = true;
            return;
        }
        let n = input.len();
        if !self.has_last {
            self.last_sample = input[0];
            self.has_last = true;
        }
        // Интерполируем только там, где доступны оба соседа (idx и idx + 1),
        // а граничный интервал [n - 1, n) переносим через отрицательную фазу [-1.0, 0.0)
        // в следующий чанк (s0 = last_sample, s1 = next_chunk[0]) без микрощелчков.
        let limit = (n - 1) as f64;
        let mut pos = self.phase.max(-1.0);
        while pos < limit {
            let idx = pos.floor() as isize;
            let frac = (pos - idx as f64) as f32;
            let s0 = if idx < 0 {
                self.last_sample
            } else {
                input[idx as usize]
            };
            let s1_idx = (idx + 1).clamp(0, (n - 1) as isize) as usize;
            let s1 = input[s1_idx];
            out.push(s0 + (s1 - s0) * frac);
            pos += self.step;
        }
        self.phase = pos - n as f64;
        self.last_sample = input[n - 1];
    }
}

/// Число отводов ФНЧ-фильтра антиалиасинга 48 кГц -> 16 кГц.
const FIR_TAPS: usize = 15;
/// Частота среза ФНЧ (7.2 кГц при Найквисте 8.0 кГц для 16 кГц).
const FIR_CUTOFF_HZ: f64 = 7_200.0;

/// Быстрый 15-tap windowed-sinc (Hamming) ФНЧ-дециматор 48 кГц -> 16 кГц (фактор 3).
/// Подавляет частоты выше 8 кГц до децимации, убирая алиасинг в живой ASR и профиле «Мой голос».
#[derive(Debug, Clone)]
pub struct Decimator48To16 {
    coeffs: [f32; FIR_TAPS],
    ring: [f32; FIR_TAPS],
    write_idx: usize,
    phase: usize,
}

impl Default for Decimator48To16 {
    fn default() -> Self {
        Self::new()
    }
}

impl Decimator48To16 {
    pub fn new() -> Self {
        let mut coeffs = [0.0f64; FIR_TAPS];
        let fc = FIR_CUTOFF_HZ / OPUS_SAMPLE_RATE as f64;
        let mid = (FIR_TAPS - 1) as f64 / 2.0;
        let denom = (FIR_TAPS - 1) as f64;
        let mut sum = 0.0f64;

        for (k, c) in coeffs.iter_mut().enumerate() {
            let n = k as f64 - mid;
            let sinc = if n.abs() < 1e-12 {
                2.0 * fc
            } else {
                (2.0 * std::f64::consts::PI * fc * n).sin() / (std::f64::consts::PI * n)
            };
            let window = 0.54 - 0.46 * (2.0 * std::f64::consts::PI * k as f64 / denom).cos();
            let val = sinc * window;
            *c = val;
            sum += val;
        }

        let mut norm = [0.0f32; FIR_TAPS];
        for (dst, &src) in norm.iter_mut().zip(coeffs.iter()) {
            *dst = (src / sum) as f32;
        }

        Self {
            coeffs: norm,
            ring: [0.0f32; FIR_TAPS],
            write_idx: 0,
            phase: 0,
        }
    }

    pub fn push_48k(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        out.reserve((input.len() + self.phase) / 3);
        for &x in input {
            self.ring[self.write_idx] = x;
            self.write_idx = (self.write_idx + 1) % FIR_TAPS;
            self.phase += 1;
            if self.phase == 3 {
                self.phase = 0;
                let mut acc = 0.0f32;
                let mut idx = self.write_idx;
                for &c in &self.coeffs {
                    acc += self.ring[idx] * c;
                    idx += 1;
                    if idx == FIR_TAPS {
                        idx = 0;
                    }
                }
                out.push(acc);
            }
        }
    }
}

/// Потоковый даунсемплер произвольной входной частоты в чистые 16 кГц моно с FIR-антиалиасингом.
#[derive(Debug, Clone)]
pub struct DownsamplerTo16k {
    in_rate: u32,
    to_48k: Option<StreamResampler>,
    decimator: Decimator48To16,
    tmp_48k: Vec<f32>,
}

impl DownsamplerTo16k {
    pub fn new(in_rate: u32) -> Self {
        let in_rate = in_rate.max(8_000);
        let to_48k = if in_rate == OPUS_SAMPLE_RATE || in_rate == 16_000 {
            None
        } else {
            Some(StreamResampler::new(in_rate, OPUS_SAMPLE_RATE))
        };
        Self {
            in_rate,
            to_48k,
            decimator: Decimator48To16::new(),
            tmp_48k: Vec::new(),
        }
    }

    pub fn push_mono(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if self.in_rate == 16_000 {
            out.extend_from_slice(input);
        } else if self.in_rate == OPUS_SAMPLE_RATE {
            self.decimator.push_48k(input, out);
        } else if let Some(ref mut rs) = self.to_48k {
            self.tmp_48k.clear();
            rs.push_mono(input, &mut self.tmp_48k);
            self.decimator.push_48k(&self.tmp_48k, out);
        }
    }
}

/// Даунмикс произвольного числа каналов в моно с защитным ограничением `[-1.0, 1.0]`.
pub fn downmix_to_mono(interleaved: &[f32], channels: usize, out: &mut Vec<f32>) {
    out.clear();
    if channels <= 1 {
        out.reserve(interleaved.len());
        for &s in interleaved {
            out.push(if s.is_finite() {
                s.clamp(-1.0, 1.0)
            } else {
                0.0
            });
        }
        return;
    }
    let scale = 1.0 / channels as f32;
    out.reserve(interleaved.len() / channels);
    for frame in interleaved.chunks_exact(channels) {
        let sum: f32 = frame.iter().copied().sum();
        let v = sum * scale;
        out.push(if v.is_finite() {
            v.clamp(-1.0, 1.0)
        } else {
            0.0
        });
    }
}

/// Потоковый писатель одной дорожки `.opus` (RFC 7845).
pub struct OpusTrackWriter {
    encoder: OpusEncoder,
    ogg: OggOpusWriter<BufWriter<File>>,
    pending: Vec<f32>,
    packet_buf: Vec<u8>,
    written_samples: u64,
    frames_since_flush: usize,
}

impl OpusTrackWriter {
    pub fn create(path: &Path, bitrate_kbps: u32) -> Result<Self, EncoderError> {
        let bitrate_bps = (bitrate_kbps.clamp(16, 160) * 1000) as i32;
        let mut encoder = OpusEncoder::new(OPUS_SAMPLE_RATE as i32, 1, Application::Audio)
            .map_err(|e| EncoderError::Opus(format!("{e:?}")))?;
        encoder.bitrate_bps = bitrate_bps;
        // Снижаем сложность с 9 до 6: значительно меньше нагрузка CPU при том же качестве речи на 64 кбит/с.
        encoder.complexity = 6;

        let head = OpusHead::for_encoder(&encoder, OPUS_SAMPLE_RATE);
        let mut tags = OpusTags::new();
        let _ = tags.push("ENCODER", "Meet 1.0 (opus-pure)");

        let file = File::create(path)?;
        let writer = BufWriter::with_capacity(16 * 1024, file);
        let mut ogg = OggOpusWriter::with_tags(writer, head, tags)
            .map_err(|e| EncoderError::Opus(format!("{e:?}")))?;
        // Пишем страницы почаще (~4 КБ ≈ 0.5 с на 64 кбит/с), чтобы запись переживала падение питания.
        ogg.set_page_target(4096);

        Ok(Self {
            encoder,
            ogg,
            pending: Vec::with_capacity(OPUS_FRAME_SAMPLES * 4),
            packet_buf: vec![0u8; 4000],
            written_samples: 0,
            frames_since_flush: 0,
        })
    }

    /// Сколько 48-кГц сэмплов уже принято в буфер и закодировано.
    pub fn total_samples(&self) -> u64 {
        self.written_samples + self.pending.len() as u64
    }

    pub fn duration_s(&self) -> f64 {
        self.total_samples() as f64 / OPUS_SAMPLE_RATE as f64
    }

    /// Записать моно-сэмплы 48 кГц в поток Opus.
    pub fn push_48k_mono(&mut self, samples: &[f32]) -> Result<(), EncoderError> {
        if samples.is_empty() {
            return Ok(());
        }
        self.pending.extend_from_slice(samples);
        self.drain_full_frames()
    }

    /// Долить тишину на указанное количество 48-кГц сэмплов (для синхронизации часов дорожек).
    pub fn push_silence(&mut self, samples: usize) -> Result<(), EncoderError> {
        if samples == 0 {
            return Ok(());
        }
        let mut left = samples;
        let zeros = [0.0f32; OPUS_FRAME_SAMPLES];
        while left > 0 {
            let n = left.min(OPUS_FRAME_SAMPLES);
            self.pending.extend_from_slice(&zeros[..n]);
            self.drain_full_frames()?;
            left -= n;
        }
        Ok(())
    }

    fn drain_full_frames(&mut self) -> Result<(), EncoderError> {
        let mut offset = 0usize;
        while self.pending.len().saturating_sub(offset) >= OPUS_FRAME_SAMPLES {
            let frame = &self.pending[offset..offset + OPUS_FRAME_SAMPLES];
            let n = self
                .encoder
                .encode(frame, OPUS_FRAME_SAMPLES, &mut self.packet_buf)
                .map_err(|e| EncoderError::Opus(format!("{e:?}")))?;
            self.ogg
                .write_packet_with_duration(&self.packet_buf[..n], OPUS_FRAME_SAMPLES as u32)
                .map_err(|e| EncoderError::Opus(format!("{e:?}")))?;
            self.written_samples += OPUS_FRAME_SAMPLES as u64;
            self.frames_since_flush += 1;
            offset += OPUS_FRAME_SAMPLES;
        }
        if offset > 0 {
            self.pending.drain(..offset);
        }
        // Флашим диск раз в ~1 секунду (50 фреймов по 20 мс)
        if self.frames_since_flush >= 50 {
            if let Some(w) = self.ogg.get_mut() {
                let _ = w.flush();
            }
            self.frames_since_flush = 0;
        }
        Ok(())
    }

    /// Завершить поток, докодировав хвост и записав Ogg EOS.
    pub fn finish(mut self) -> Result<f64, EncoderError> {
        if !self.pending.is_empty() {
            let tail_len = self.pending.len();
            self.pending.resize(OPUS_FRAME_SAMPLES, 0.0);
            let n = self
                .encoder
                .encode(&self.pending, OPUS_FRAME_SAMPLES, &mut self.packet_buf)
                .map_err(|e| EncoderError::Opus(format!("{e:?}")))?;
            self.ogg
                .write_packet_with_duration(&self.packet_buf[..n], tail_len as u32)
                .map_err(|e| EncoderError::Opus(format!("{e:?}")))?;
            self.written_samples += tail_len as u64;
            self.pending.clear();
        }
        let mut writer = self
            .ogg
            .finish()
            .map_err(|e| EncoderError::Opus(format!("{e:?}")))?;
        writer.flush()?;
        Ok(self.written_samples as f64 / OPUS_SAMPLE_RATE as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opus_pure::ogg::{OggOpusReader, Trim};

    #[test]
    fn encodes_and_decodes_48k_64kbps_opus_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.opus");

        let mut writer = OpusTrackWriter::create(&path, 64).unwrap();
        // 1.5 секунды синуса 440 Гц на 48 кГц
        let total = 72_000usize;
        let samples: Vec<f32> = (0..total)
            .map(|i| 0.35 * (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin())
            .collect();
        writer.push_48k_mono(&samples).unwrap();
        let dur = writer.finish().unwrap();
        assert!((dur - 1.5).abs() < 0.01);

        let file = File::open(&path).unwrap();
        let mut reader = OggOpusReader::new(file).unwrap();
        let head = reader.head().clone();
        assert_eq!(head.channel_count, 1);
        let mut dec = head.decoder(48_000).unwrap();
        let mut trim = Trim::new(&head, 48_000, 1).unwrap();
        let mut out = Vec::new();
        let mut buf = vec![0.0f32; 5760];
        while let Some(pkt) = reader.read_packet().unwrap() {
            let n = dec.decode(&pkt.data, 5760, &mut buf).unwrap();
            out.extend_from_slice(trim.keep(&pkt, &buf[..n]));
        }
        assert!((out.len() as i64 - total as i64).abs() < 1000);
        let rms = (out.iter().map(|x| x * x).sum::<f32>() / out.len() as f32).sqrt();
        assert!(rms > 0.20 && rms < 0.30, "unexpected RMS {rms}");
    }

    #[test]
    fn resamples_44100_to_48000_accurately() {
        let mut rs = StreamResampler::new(44_100, 48_000);
        let input = vec![0.5f32; 44_100];
        let mut out = Vec::new();
        rs.push_mono(&input, &mut out);
        assert!((out.len() as i64 - 48_000).abs() <= 2);
        assert!((out[24_000] - 0.5).abs() < 1e-4);
    }

    #[test]
    fn stream_resampler_is_continuous_across_chunk_boundaries() {
        let total = 4410usize;
        let input: Vec<f32> = (0..total)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 44_100.0).sin())
            .collect();

        let mut single = StreamResampler::new(44_100, 48_000);
        let mut expected = Vec::new();
        single.push_mono(&input, &mut expected);

        let mut chunked = StreamResampler::new(44_100, 48_000);
        let mut actual = Vec::new();
        let chunk_sizes = [1usize, 2, 7, 13, 64, 127, 256, 333];
        let mut pos = 0usize;
        let mut step_idx = 0usize;
        while pos < input.len() {
            let len = chunk_sizes[step_idx % chunk_sizes.len()].min(input.len() - pos);
            chunked.push_mono(&input[pos..pos + len], &mut actual);
            pos += len;
            step_idx += 1;
        }

        assert_eq!(actual.len(), expected.len());
        let max_err = actual
            .iter()
            .zip(expected.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0f32, f32::max);
        assert!(
            max_err < 1e-4,
            "Chunked resampling diverged from single-pass: max_err={max_err}"
        );
    }

    #[test]
    fn decimator_48_to_16_passes_speech_and_attenuates_aliasing() {
        let n = 48_000usize;
        // 1 кГц — речевой диапазон, должен пройти почти без ослабления
        let speech: Vec<f32> = (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * 1000.0 * i as f32 / 48_000.0).sin())
            .collect();
        let mut dec = Decimator48To16::new();
        let mut out_speech = Vec::new();
        dec.push_48k(&speech, &mut out_speech);
        assert_eq!(out_speech.len(), n / 3);
        let speech_rms = (out_speech[100..].iter().map(|x| x * x).sum::<f32>()
            / (out_speech.len() - 100) as f32)
            .sqrt();
        let in_rms = 0.5f32.sqrt();
        assert!(
            (speech_rms / in_rms - 1.0).abs() < 0.05,
            "Unexpected 1 kHz gain: {}",
            speech_rms / in_rms
        );

        // 14 кГц — выше Найквиста 8 кГц, должен быть сильно подавлен (> 40 дБ)
        let alias_tone: Vec<f32> = (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * 14_000.0 * i as f32 / 48_000.0).sin())
            .collect();
        let mut dec_hi = Decimator48To16::new();
        let mut out_hi = Vec::new();
        dec_hi.push_48k(&alias_tone, &mut out_hi);
        let hi_rms = (out_hi[100..].iter().map(|x| x * x).sum::<f32>()
            / (out_hi.len() - 100) as f32)
            .sqrt();
        assert!(
            hi_rms / in_rms < 0.01,
            "Expected >40 dB attenuation at 14 kHz, got ratio {}",
            hi_rms / in_rms
        );

        // Проверяем побитовую непрерывность на произвольных границах чанков
        let mut dec_chunked = Decimator48To16::new();
        let mut out_chunked = Vec::new();
        for chunk in speech.chunks(137) {
            dec_chunked.push_48k(chunk, &mut out_chunked);
        }
        assert_eq!(out_chunked, out_speech);
    }

    #[test]
    fn downmix_to_mono_clamps_mono_and_multichannel() {
        let mut out = Vec::new();
        downmix_to_mono(&[-2.5, -1.0, 0.25, 1.8, f32::NAN, f32::INFINITY], 1, &mut out);
        assert_eq!(out, vec![-1.0, -1.0, 0.25, 1.0, 0.0, 0.0]);

        downmix_to_mono(&[2.0, 2.0, -3.0, -1.0, 0.5, -0.5], 2, &mut out);
        assert_eq!(out, vec![1.0, -1.0, 0.0]);
    }
}
