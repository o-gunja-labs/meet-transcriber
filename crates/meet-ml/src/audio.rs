//! Чисто Rust декодирование аудиофайлов (.opus, .ogg, .wav, .mp3, .m4a, .flac)
//! в моно 16 кГц float32 PCM без внешнего процесса ffmpeg.

use opus_pure::{OggOpusReader, Trim, MAX_PACKET_SAMPLES};
use sherpa_onnx::LinearResampler;
use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use thiserror::Error;

pub const TARGET_SAMPLE_RATE: u32 = 16_000;

#[derive(Debug, Error)]
pub enum AudioDecodeError {
    #[error("Ошибка чтения файла: {0}")]
    Io(#[from] std::io::Error),
    #[error("Ошибка декодирования аудио: {0}")]
    Decode(String),
}

/// Декодировать любой поддерживаемый аудиофайл в моно 16 кГц f32 PCM (в диапазоне [-1.0, 1.0]).
pub fn decode_to_mono_16k(path: &Path) -> Result<Vec<f32>, AudioDecodeError> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let (mono, sr) = match ext.as_str() {
        "opus" => decode_ogg_opus(path).or_else(|e| decode_with_ffmpeg_fallback(path, e))?,
        "wav" => decode_wav(path).or_else(|e| decode_with_ffmpeg_fallback(path, e))?,
        "ogg" => decode_ogg_opus(path)
            .or_else(|_| decode_with_symphonia(path))
            .or_else(|e| decode_with_ffmpeg_fallback(path, e))?,
        _ => decode_with_symphonia(path).or_else(|e| decode_with_ffmpeg_fallback(path, e))?,
    };

    if sr == TARGET_SAMPLE_RATE {
        return Ok(mono);
    }
    Ok(resample_to_16k(&mono, sr))
}

/// Опциональный фолбэк на системный `ffmpeg` для экзотических кодеков (например WebM/MKV с Opus
/// или видеозаписей с редкими дорожками), если встроенные Rust-кодеки не поддержали контейнер.
fn decode_with_ffmpeg_fallback(
    path: &Path,
    orig_err: AudioDecodeError,
) -> Result<(Vec<f32>, u32), AudioDecodeError> {
    let mut cmd = std::process::Command::new("ffmpeg");
    cmd.args([
        "-v",
        "error",
        "-i",
        &path.to_string_lossy(),
        "-vn",
        "-ac",
        "1",
        "-ar",
        "16000",
        "-f",
        "f32le",
        "-",
    ])
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let Ok(output) = cmd.output() else {
        return Err(orig_err);
    };
    if !output.status.success() || output.stdout.len() < 4 {
        return Err(orig_err);
    }
    let mut samples = Vec::with_capacity(output.stdout.len() / 4);
    for &chunk in output.stdout.as_chunks::<4>().0 {
        let s = f32::from_le_bytes(chunk);
        samples.push(if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 });
    }
    Ok((samples, TARGET_SAMPLE_RATE))
}

fn decode_wav(path: &Path) -> Result<(Vec<f32>, u32), AudioDecodeError> {
    let mut reader = hound::WavReader::open(path)
        .map_err(|e| AudioDecodeError::Decode(format!("WAV: {e}")))?;
    let spec = reader.spec();
    let channels = spec.channels.max(1) as usize;

    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int => {
            let max_val = (1i64 << (spec.bits_per_sample.saturating_sub(1))) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| v as f32 / max_val))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| AudioDecodeError::Decode(format!("WAV int: {e}")))?
        }
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| AudioDecodeError::Decode(format!("WAV float: {e}")))?,
    };

    Ok((downmix_to_mono(&interleaved, channels), spec.sample_rate))
}

/// Декодирование Ogg/Opus чистым Rust-кодеком `opus-pure` (RFC 6716 + RFC 7845 Ogg + Trim).
fn decode_ogg_opus(path: &Path) -> Result<(Vec<f32>, u32), AudioDecodeError> {
    let file = File::open(path)?;
    // Предварительно резервируем память (~4 сэмпла 16 кГц на 1 байт Opus) — убирает серию реаллокаций
    let est_samples = file
        .metadata()
        .map(|m| (m.len() as usize).saturating_mul(4).min(128 * 1024 * 1024))
        .unwrap_or(0);
    let mut reader = OggOpusReader::new(BufReader::new(file))
        .map_err(|e| AudioDecodeError::Decode(format!("OggOpus: {e}")))?;
    let head = reader.head().clone();
    let channels = (head.channel_count as usize).max(1);

    let decode_sr = TARGET_SAMPLE_RATE;
    let mut decoder = head
        .decoder(decode_sr as i32)
        .map_err(|e| AudioDecodeError::Decode(format!("Opus decoder: {e}")))?;
    let mut trim = Trim::new(&head, decode_sr as i32, channels)
        .map_err(|e| AudioDecodeError::Decode(format!("Opus trim: {e}")))?;

    let mut block = vec![0.0f32; MAX_PACKET_SAMPLES * channels];
    let mut out = Vec::with_capacity(est_samples);

    for packet in reader.packets() {
        let packet = packet.map_err(|e| AudioDecodeError::Decode(format!("Ogg packet: {e}")))?;
        let n = decoder
            .decode(&packet.data, MAX_PACKET_SAMPLES, &mut block)
            .map_err(|e| AudioDecodeError::Decode(format!("Opus frame: {e}")))?;
        let kept = trim.keep(&packet, &block[..n * channels]);
        if channels == 1 {
            out.extend_from_slice(kept);
        } else {
            let inv = 1.0 / channels as f32;
            for frame in kept.chunks_exact(channels) {
                let sum: f32 = frame.iter().sum();
                out.push(sum * inv);
            }
        }
    }

    Ok((out, decode_sr))
}

fn decode_with_symphonia(path: &Path) -> Result<(Vec<f32>, u32), AudioDecodeError> {
    let file = File::open(path)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| AudioDecodeError::Decode(format!("Probe: {e}")))?;

    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| AudioDecodeError::Decode("Аудиодорожка не найдена".into()))?;
    let track_id = track.id;
    let sr = track
        .codec_params
        .sample_rate
        .ok_or_else(|| AudioDecodeError::Decode("Неизвестная частота дискретизации".into()))?;

    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(|e| AudioDecodeError::Decode(format!("Codec: {e}")))?;

    let mut out = Vec::new();
    let mut sample_buf: Option<SampleBuffer<f32>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(SymphError::IoError(_)) | Err(SymphError::ResetRequired) => break,
            Err(e) => return Err(AudioDecodeError::Decode(format!("Packet: {e}"))),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphError::DecodeError(_)) => continue,
            Err(e) => return Err(AudioDecodeError::Decode(format!("Decode: {e}"))),
        };
        let spec = *decoded.spec();
        let channels = spec.channels.count().max(1);
        let buf = sample_buf.get_or_insert_with(|| {
            SampleBuffer::<f32>::new(decoded.capacity() as u64, spec)
        });
        buf.copy_interleaved_ref(decoded);
        let samples = buf.samples();
        if channels == 1 {
            out.extend_from_slice(samples);
        } else {
            for frame in samples.chunks_exact(channels) {
                let sum: f32 = frame.iter().sum();
                out.push(sum / channels as f32);
            }
        }
    }

    Ok((out, sr))
}

fn downmix_to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    let inv = 1.0 / channels as f32;
    interleaved
        .chunks_exact(channels)
        .map(|ch| ch.iter().sum::<f32>() * inv)
        .collect()
}

/// Качественный полосно-ограниченный ресемплинг в 16 кГц через встроенный `sherpa_onnx::LinearResampler`.
pub fn resample_to_16k(samples: &[f32], src_sr: u32) -> Vec<f32> {
    if src_sr == TARGET_SAMPLE_RATE || samples.is_empty() {
        return samples.to_vec();
    }
    if let Some(resampler) = LinearResampler::create(src_sr as i32, TARGET_SAMPLE_RATE as i32) {
        resampler.resample(samples, true)
    } else {
        // Запасной путь — линейная интерполяция (на практике не используется)
        let ratio = src_sr as f64 / TARGET_SAMPLE_RATE as f64;
        let out_len = (samples.len() as f64 / ratio).floor() as usize;
        let mut out = Vec::with_capacity(out_len);
        for i in 0..out_len {
            let pos = i as f64 * ratio;
            let idx = pos as usize;
            let frac = (pos - idx as f64) as f32;
            let a = samples[idx];
            let b = samples.get(idx + 1).copied().unwrap_or(a);
            out.push(a + (b - a) * frac);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opus_pure::{Application, OggOpusWriter, OpusEncoder, OpusHead, MAX_PACKET_BYTES};
    use tempfile::tempdir;

    #[test]
    fn roundtrip_ogg_opus_48k_decodes_to_16k_mono() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("test.opus");

        let sr = 48_000i32;
        let frame = 960usize; // 20 ms
        let mut enc = OpusEncoder::new(sr, 1, Application::Audio).unwrap();
        enc.bitrate_bps = 64_000;
        let head = OpusHead::for_encoder(&enc, sr as u32);
        let mut writer = OggOpusWriter::new(File::create(&path).unwrap(), head).unwrap();
        let mut pkt = vec![0u8; MAX_PACKET_BYTES];

        // 1 секунда синусоиды 440 Гц на 48 кГц
        let total_frames = 50;
        for f in 0..total_frames {
            let pcm: Vec<f32> = (0..frame)
                .map(|i| {
                    let t = (f * frame + i) as f32 / sr as f32;
                    (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.5
                })
                .collect();
            let n = enc.encode(&pcm, frame, &mut pkt).unwrap();
            writer.write_packet(&pkt[..n]).unwrap();
        }
        writer.finish().unwrap();

        let decoded = decode_to_mono_16k(&path).unwrap();
        // ~1 секунда на 16 кГц (за вычетом pre_skip)
        assert!(decoded.len() > 14_000 && decoded.len() <= 16_200);
        let rms = (decoded.iter().map(|x| x * x).sum::<f32>() / decoded.len() as f32).sqrt();
        assert!(rms > 0.25 && rms < 0.45, "unexpected rms: {rms}");
    }
}
