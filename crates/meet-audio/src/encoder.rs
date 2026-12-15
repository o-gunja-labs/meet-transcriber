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
        if !self.has_last {
            self.last_sample = input[0];
            self.has_last = true;
        }
        let n = input.len();
        let mut pos = self.phase;
        while pos < n as f64 {
            let idx = pos.floor() as isize;
            let frac = (pos - idx as f64) as f32;
            let s0 = if idx < 0 {
                self.last_sample
            } else {
                input[idx as usize]
            };
            let s1 = if (idx + 1) < n as isize {
                input[(idx + 1) as usize]
            } else {
                input[n - 1]
            };
            out.push(s0 + (s1 - s0) * frac);
            pos += self.step;
        }
        self.phase = pos - n as f64;
        self.last_sample = input[n - 1];
    }
}

/// Даунмикс произвольного числа каналов в моно.
pub fn downmix_to_mono(interleaved: &[f32], channels: usize, out: &mut Vec<f32>) {
    out.clear();
    if channels <= 1 {
        out.extend_from_slice(interleaved);
        return;
    }
    let scale = 1.0 / channels as f32;
    for frame in interleaved.chunks_exact(channels) {
        let sum: f32 = frame.iter().copied().sum();
        out.push((sum * scale).clamp(-1.0, 1.0));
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
}
