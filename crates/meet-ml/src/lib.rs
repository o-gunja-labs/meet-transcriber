//! Нативный ML-движок Meet 1.0 на ONNX (`sherpa-onnx 2.0.4`):
//! параллельное декодирование аудио в Rust, Silero VAD v5, GigaAM-v4 / Whisper с DP hotwords,
//! диаризация Pyannote 3.0 fp32 + WeSpeaker ResNet34 (CPU / CoreML fallback), пословная атрибуция
//! спикеров, кэш эмбеддингов `seg_embeddings.json` и 100% совместимость с голосами 0.6.x.

pub mod asr;
pub mod audio;
pub mod denoise;
pub mod diarize;
pub mod live_voices;
pub mod mic_split;
pub mod models;
pub mod post;
pub mod translit;

use crate::asr::{
    condition_audio_for_asr, AsrEngine, AsrError, DecodingMode, RawSegment, TrackAsrInput,
};
use crate::audio::{decode_to_mono_16k, AudioDecodeError, TARGET_SAMPLE_RATE};
use crate::denoise::{assess_track_noise, DenoiseMode, SpeechDenoiser};
use crate::diarize::{
    assign_speaker_for_span, build_diarization_result_from_cached, extract_speaker_boundaries,
    extract_voice_embeddings_batch, has_speaker_overlap, split_embeddings_weighted,
    split_segment_by_speaker, DiarError, DiarTurn, DiarizationResult, DiarizeOptions, Diarizer,
};
use crate::mic_split::split_mic_segments;
use crate::models::{
    delete_model, download_model, has_cuda_driver, list_models, preset_model_id, DownloadProgress,
    ModelError, ModelStatus, MODEL_GIGAAM_V3, MODEL_GIGAAM_V3_CTC, MODEL_GIGAAM_V4,
    MODEL_GIGAAM_V4_CTC, MODEL_GTCRN_DENOISER, MODEL_PYANNOTE_SEG, MODEL_SILERO_VAD,
    MODEL_WESPEAKER_R34,
};
use crate::post::{
    dedupe_mic_echo_with_pcm, interleave_and_merge, read_words_json, write_transcript_markdown,
    write_transcript_outputs, write_transcript_outputs_with_meta, write_words_json,
    AttributedSegment,
};
use crate::translit::{apply_rules_to_raw_segments, build_translit_rules};
use meet_core::paths::write_atomic;
use meet_core::{Segment, Transcript};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;
use thiserror::Error;
use unicode_normalization::UnicodeNormalization;

const AUDIO_EXTS: &[&str] = &[
    "opus", "wav", "ogg", "flac", "mp3", "m4a", "webm", "mp4", "mov", "mkv",
];
const SEG_EMBEDDINGS_FILE: &str = "seg_embeddings.json";

#[derive(Debug, Error)]
pub enum MlError {
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error(transparent)]
    Audio(#[from] AudioDecodeError),
    #[error(transparent)]
    Asr(#[from] AsrError),
    #[error(transparent)]
    Diar(#[from] DiarError),
    #[error("В папке записи не найдены аудиодорожки: {0}")]
    NoAudio(String),
    #[error("Операция отменена")]
    Cancelled,
    #[error("Ошибка записи результатов: {0}")]
    Io(#[from] std::io::Error),
}

fn default_true() -> bool {
    true
}

fn default_denoise_mode() -> String {
    "auto".to_string()
}

fn default_decoding_mode() -> String {
    "hybrid".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscribeOptions {
    pub preset: String,
    pub language: String,
    pub owner_name: String,
    pub voice_threshold: f32,
    pub mic_dedupe: bool,
    /// Различать 2+ голосов в одном микрофоне (режим «в комнате»).
    #[serde(default = "default_true")]
    pub mic_speakers: bool,
    pub hotwords: Option<String>,
    pub skip_diarization: bool,
    /// Явное число спикеров (`--speakers N`); `None` — автоопределение.
    #[serde(default)]
    pub num_speakers: Option<i32>,
    /// Режим нейросетевого шумоподавления GTCRN (`"auto"` | `"always"` | `"off"`).
    #[serde(default = "default_denoise_mode")]
    pub denoise_mode: String,
    /// Режим декодирования GigaAM (`"hybrid"` | `"beam"` | `"fast"`).
    #[serde(default = "default_decoding_mode")]
    pub decoding_mode: String,
    /// Умная Speaker-Aware DP-нарезка по границам смены спикеров из Pyannote.
    #[serde(default = "default_true")]
    pub speaker_aware_chunking: bool,
}

impl Default for TranscribeOptions {
    fn default() -> Self {
        Self {
            preset: "gigaam-v4".to_string(),
            language: "ru".to_string(),
            owner_name: "Вы".to_string(),
            voice_threshold: 0.72,
            mic_dedupe: true,
            mic_speakers: true,
            hotwords: None,
            skip_diarization: false,
            num_speakers: None,
            denoise_mode: default_denoise_mode(),
            decoding_mode: default_decoding_mode(),
            speaker_aware_chunking: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProgressUpdate {
    pub stage: String,
    pub percent: u8,
    pub message: String,
    pub text_ready: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscribeStats {
    pub audio_duration_s: f64,
    pub load_s: f64,
    pub decode_s: f64,
    pub asr_s: f64,
    pub diar_s: f64,
    pub total_s: f64,
    pub segments_count: usize,
    pub speakers: Vec<String>,
    pub echo_dropped: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedSegmentEmbedding {
    pub start: f64,
    pub end: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<String>,
    pub embedding: Vec<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedEmbeddingsFile {
    pub version: u32,
    pub model: String,
    #[serde(default)]
    pub turns: Vec<DiarTurn>,
    #[serde(default)]
    pub centroids: HashMap<i32, Vec<f32>>,
    #[serde(default)]
    pub segments: Vec<CachedSegmentEmbedding>,
}

/// Долгоживущий кэш загруженных ONNX-моделей (живёт внутри `meet ml-worker`).
pub struct MlEngine {
    models_dir: PathBuf,
    asr: Option<AsrEngine>,
    diar: Option<Diarizer>,
    denoiser: Option<SpeechDenoiser>,
    asr_provider: String,
    diar_seg_provider: String,
    diar_emb_provider: String,
    cancel: Option<Arc<AtomicBool>>,
}

impl MlEngine {
    pub fn new(models_dir: impl Into<PathBuf>) -> Self {
        let mut engine = Self {
            models_dir: models_dir.into(),
            asr: None,
            diar: None,
            denoiser: None,
            asr_provider: "cpu".to_string(),
            diar_seg_provider: "cpu".to_string(),
            diar_emb_provider: "cpu".to_string(),
            cancel: None,
        };
        engine.configure_accelerator("auto");
        engine
    }

    pub fn models_dir(&self) -> &Path {
        &self.models_dir
    }

    /// Настроить ONNX-провайдеры под режим ускорителя из `settings.asr.accelerator`
    /// (`"auto"`, `"gpu"`, `"coreml"`, `"cuda"`, `"cpu"`):
    /// - на macOS Apple Silicon: ASR + Pyannote на CPU (`shared` ORT 1.28.2 ARM/KleidiAI),
    ///   WeSpeaker ResNet34 на `coreml` (GPU + ANE, 3.8× быстрее, с прозрачным откатом на CPU);
    /// - на Windows/Linux: `cuda` с автоматическим откатом на CPU при отсутствии NVIDIA GPU/CUDA.
    pub fn configure_accelerator(&mut self, accelerator: &str) {
        match accelerator.trim().to_ascii_lowercase().as_str() {
            "cpu" => {
                self.set_asr_provider("cpu");
                self.set_diarize_providers("cpu", "cpu");
            }
            "coreml" | "metal" | "mps" => {
                // GigaAM ONNX падает в CoreML EP на динамических формах, а Pyannote быстрее на CPU;
                // WeSpeaker ResNet34 отлично ускоряется на CoreML GPU + ANE.
                self.set_asr_provider("cpu");
                self.set_diarize_providers("cpu", "coreml");
            }
            "cuda" => {
                self.set_asr_provider("cuda");
                self.set_diarize_providers("cuda", "cuda");
            }
            _ => {
                // "auto" | "gpu" | ""
                if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                    self.set_asr_provider("cpu");
                    self.set_diarize_providers("cpu", "coreml");
                } else if has_cuda_driver() {
                    self.set_asr_provider("cuda");
                    self.set_diarize_providers("cuda", "cuda");
                } else {
                    // Windows / Linux / Intel Mac без NVIDIA GPU — сразу чистый CPU без задержек на CUDA init
                    self.set_asr_provider("cpu");
                    self.set_diarize_providers("cpu", "cpu");
                }
            }
        }
    }

    /// Задать ONNX-провайдер для ASR (`"cpu"`, `"coreml"`, `"cuda"` с откатом на `"cpu"`).
    pub fn set_asr_provider(&mut self, provider: impl Into<String>) {
        let next = provider.into();
        if self.asr_provider != next {
            self.asr_provider = next;
            self.asr = None;
        }
    }

    pub fn asr_provider(&self) -> &str {
        &self.asr_provider
    }

    /// Задать ONNX-провайдер для диаризации (оба этапа: Pyannote и WeSpeaker).
    pub fn set_diarize_provider(&mut self, provider: impl Into<String>) {
        let next = provider.into();
        self.set_diarize_providers(next.clone(), next);
    }

    /// Задать раздельные ONNX-провайдеры для Pyannote segmentation и WeSpeaker embedding.
    pub fn set_diarize_providers(
        &mut self,
        seg_provider: impl Into<String>,
        emb_provider: impl Into<String>,
    ) {
        let seg = seg_provider.into();
        let emb = emb_provider.into();
        if self.diar_seg_provider != seg || self.diar_emb_provider != emb {
            self.diar_seg_provider = seg;
            self.diar_emb_provider = emb;
            self.diar = None;
        }
    }

    pub fn diarize_provider(&self) -> &str {
        &self.diar_emb_provider
    }

    /// Установить или сбросить флаг отмены для последующих вызовов `transcribe_recording` / `rediarize_recording`.
    pub fn set_cancel_flag(&mut self, cancel: Option<Arc<AtomicBool>>) {
        self.cancel = cancel;
    }

    pub fn list_models(&self) -> Vec<ModelStatus> {
        list_models(&self.models_dir)
    }

    pub fn download_model<F>(&self, id: &str, on_progress: F) -> Result<PathBuf, ModelError>
    where
        F: FnMut(DownloadProgress),
    {
        download_model(&self.models_dir, id, on_progress)
    }

    pub fn delete_model(&self, id: &str) -> Result<u64, ModelError> {
        delete_model(&self.models_dir, id)
    }

    /// Убедиться, что нужные для расшифровки модели скачаны (иначе вернуть первую отсутствующую).
    pub fn ensure_ready(&self, preset: &str, need_diar: bool) -> Result<(), ModelError> {
        let mut req = vec![MODEL_SILERO_VAD, preset_model_id(preset)];
        if need_diar {
            req.push(MODEL_PYANNOTE_SEG);
            req.push(MODEL_WESPEAKER_R34);
        }
        for id in req {
            models::model_path(&self.models_dir, id)?;
        }
        Ok(())
    }

    /// Полная двухфазная расшифровка папки записи (текст сразу -> спикеры и голоса следом).
    pub fn transcribe_recording<F>(
        &mut self,
        recording_dir: &Path,
        voices_dir: &Path,
        opts: &TranscribeOptions,
        on_progress: F,
    ) -> Result<TranscribeStats, MlError>
    where
        F: FnMut(ProgressUpdate),
    {
        let cancel = self.cancel.clone();
        self.transcribe_recording_cancellable(recording_dir, voices_dir, opts, cancel, on_progress)
    }

    /// Полная двухфазная расшифровка папки записи с явным флагом отмены `cancel`.
    pub fn transcribe_recording_cancellable<F>(
        &mut self,
        recording_dir: &Path,
        voices_dir: &Path,
        opts: &TranscribeOptions,
        cancel: Option<Arc<AtomicBool>>,
        mut on_progress: F,
    ) -> Result<TranscribeStats, MlError>
    where
        F: FnMut(ProgressUpdate),
    {
        let cancel_ref = cancel.as_deref();
        if is_cancelled(cancel_ref) {
            return Err(MlError::Cancelled);
        }

        let t_total = Instant::now();
        let sys_path =
            find_track(recording_dir, "sys").or_else(|| find_track(recording_dir, "source"));
        let mic_path = find_track(recording_dir, "mic");
        if sys_path.is_none() && mic_path.is_none() {
            return Err(MlError::NoAudio(recording_dir.display().to_string()));
        }

        let need_diar = !opts.skip_diarization
            && (sys_path.is_some() || (opts.mic_speakers && mic_path.is_some()));
        self.ensure_ready(&opts.preset, need_diar)?;

        // 1. Загрузка моделей (кэшируются в памяти; ASR инвалидируется при смене preset ИЛИ language)
        on_progress(ProgressUpdate {
            stage: "load".into(),
            percent: 3,
            message: "Загружаю ONNX-модели…".into(),
            text_ready: false,
        });
        let t_load = Instant::now();
        let reload_asr = self
            .asr
            .as_ref()
            .map(|a| a.preset() != opts.preset || a.language() != opts.language)
            .unwrap_or(true);
        let load_diar = need_diar && self.diar.is_none();
        if reload_asr && load_diar {
            // Холодный старт: загружаем ASR (сразу с initial_hotwords) и Diarizer параллельно
            let models_dir = &self.models_dir;
            let preset = &opts.preset;
            let language = &opts.language;
            let asr_provider = &self.asr_provider;
            let initial_hw = opts.hotwords.as_deref();
            let seg_provider = &self.diar_seg_provider;
            let emb_provider = &self.diar_emb_provider;
            let (asr_res, diar_res) = std::thread::scope(|s| {
                let diar_handle = s.spawn(|| {
                    Diarizer::load_with_providers(models_dir, seg_provider, emb_provider)
                });
                let asr_r = AsrEngine::load_with_options(
                    models_dir,
                    preset,
                    language,
                    asr_provider,
                    initial_hw,
                    None,
                );
                let diar_r = diar_handle
                    .join()
                    .unwrap_or_else(|_| Err(DiarError::Init("diarizer load thread panicked".into())));
                (asr_r, diar_r)
            });
            self.asr = Some(asr_res?);
            self.diar = Some(diar_res?);
        } else {
            if reload_asr {
                self.asr = Some(AsrEngine::load_with_options(
                    &self.models_dir,
                    &opts.preset,
                    &opts.language,
                    &self.asr_provider,
                    opts.hotwords.as_deref(),
                    None,
                )?);
            }
            if load_diar {
                self.diar = Some(Diarizer::load_with_providers(
                    &self.models_dir,
                    &self.diar_seg_provider,
                    &self.diar_emb_provider,
                )?);
            }
        }
        let denoise_mode = DenoiseMode::parse(&opts.denoise_mode);
        let decoding_mode = DecodingMode::parse(&opts.decoding_mode);
        if denoise_mode != DenoiseMode::Off
            && self.denoiser.is_none()
            && models::model_path(&self.models_dir, MODEL_GTCRN_DENOISER).is_ok()
        {
            self.denoiser = SpeechDenoiser::load(&self.models_dir);
        }
        let load_s = t_load.elapsed().as_secs_f64();

        if is_cancelled(cancel_ref) {
            return Err(MlError::Cancelled);
        }

        // 2. Параллельное декодирование `sys` и `mic` в чистом Rust (без ffmpeg)
        on_progress(ProgressUpdate {
            stage: "decode".into(),
            percent: 8,
            message: "Декодирую аудиодорожки…".into(),
            text_ready: false,
        });
        let t_dec = Instant::now();
        let (sys_pcm, mut mic_pcm) = std::thread::scope(
            |s| -> Result<(Vec<f32>, Vec<f32>), AudioDecodeError> {
                let sys_handle = s.spawn(|| match sys_path.as_ref() {
                    Some(p) => decode_to_mono_16k(p),
                    None => Ok(Vec::new()),
                });
                let mic_res = match mic_path.as_ref() {
                    Some(p) => decode_to_mono_16k(p),
                    None => Ok(Vec::new()),
                };
                let sys_res = sys_handle
                    .join()
                    .unwrap_or_else(|_| Err(AudioDecodeError::Decode("sys thread panicked".into())))?;
                Ok((sys_res, mic_res?))
            },
        )?;
        // Компенсация сдвига `track_offset` для старых записей 0.6.x (если он записан в meta.json)
        if !mic_pcm.is_empty() && !sys_pcm.is_empty() {
            if let Some(off_s) = read_meta_track_offset(recording_dir) {
                let shift = (off_s * TARGET_SAMPLE_RATE as f64).round() as isize;
                if shift > 0 {
                    let pad = shift as usize;
                    let mut padded = vec![0.0f32; pad + mic_pcm.len()];
                    padded[pad..].copy_from_slice(&mic_pcm);
                    mic_pcm = padded;
                } else if shift < 0 {
                    let drop_n = (-shift) as usize;
                    if drop_n < mic_pcm.len() {
                        mic_pcm.drain(0..drop_n);
                    }
                }
            }
        }
        let decode_s = t_dec.elapsed().as_secs_f64();
        let audio_duration_s =
            sys_pcm.len().max(mic_pcm.len()) as f64 / TARGET_SAMPLE_RATE as f64;

        if is_cancelled(cancel_ref) {
            return Err(MlError::Cancelled);
        }

        // 3–4. Однократный Silero VAD (~0.15 с), адаптивное нейрошумоподавление GTCRN,
        // затем конвейер диаризации и ASR (с Speaker-Aware DP-нарезкой и гибридным Beam Search).
        let asr = self.asr.as_ref().unwrap();
        let diar_opt = if need_diar { self.diar.as_ref() } else { None };
        let denoiser_opt = if denoise_mode != DenoiseMode::Off {
            self.denoiser.as_ref()
        } else {
            None
        };

        // 3. Подготовка копий аудио для VAD + ASR (High-Pass 70 Гц + мягкая нормализация тихой речи).
        // Сырые `sys_pcm`/`mic_pcm` сохраняются нетронутыми для анти-эхо и диаризации.
        let (mut sys_asr_pcm, mut mic_asr_pcm) = std::thread::scope(|s| {
            let mic_h = s.spawn(|| condition_audio_for_asr(&mic_pcm));
            let sys_c = condition_audio_for_asr(&sys_pcm);
            let mic_c = mic_h.join().unwrap_or_default();
            (sys_c, mic_c)
        });

        let (sys_vad, mic_vad) = asr.detect_speech_spans_pair(&sys_asr_pcm, &mic_asr_pcm);
        if is_cancelled(cancel_ref) {
            return Err(MlError::Cancelled);
        }

        // 3.5. Адаптивное нейросетевое шумоподавление GTCRN только на шумных речевых островах
        // (на чистых дорожках при `DenoiseMode::Auto` — 0 мс оверхеда и 0 копирований).
        if let Some(denoiser) = denoiser_opt {
            let need_sys = !sys_asr_pcm.is_empty()
                && !sys_vad.is_empty()
                && (denoise_mode == DenoiseMode::Always
                    || assess_track_noise(&sys_asr_pcm).is_noisy());
            let need_mic = !mic_asr_pcm.is_empty()
                && !mic_vad.is_empty()
                && (denoise_mode == DenoiseMode::Always
                    || assess_track_noise(&mic_asr_pcm).is_noisy());
            if need_sys || need_mic {
                on_progress(ProgressUpdate {
                    stage: "denoise".into(),
                    percent: 10,
                    message: "Очищаю аудио от фонового шума…".into(),
                    text_ready: false,
                });
                let (sys_clean, mic_clean) = std::thread::scope(|s| {
                    let mic_h = if need_mic {
                        let m_ref = &mic_asr_pcm;
                        let mv_ref = &mic_vad;
                        Some(s.spawn(move || {
                            denoiser.denoise_speech_spans(m_ref, mv_ref, DenoiseMode::Always)
                        }))
                    } else {
                        None
                    };
                    let sc = if need_sys {
                        Some(denoiser.denoise_speech_spans(
                            &sys_asr_pcm,
                            &sys_vad,
                            DenoiseMode::Always,
                        ))
                    } else {
                        None
                    };
                    let mc = mic_h.and_then(|h| h.join().ok());
                    (sc, mc)
                });
                if let Some((pcm_out, true)) = sys_clean {
                    sys_asr_pcm = pcm_out;
                }
                if let Some((pcm_out, true)) = mic_clean {
                    mic_asr_pcm = pcm_out;
                }
            }
        }
        if is_cancelled(cancel_ref) {
            return Err(MlError::Cancelled);
        }

        let has_sys_speech = !sys_pcm.is_empty() && !sys_vad.is_empty();
        let room_only_diar =
            !has_sys_speech && opts.mic_speakers && !mic_pcm.is_empty() && !mic_vad.is_empty();
        let diar_opts = DiarizeOptions {
            voice_threshold: opts.voice_threshold,
            owner_name: Some(opts.owner_name.clone()),
            num_speakers: opts.num_speakers,
            is_room_only: room_only_diar,
        };
        let run_primary_diar = need_diar && (has_sys_speech || room_only_diar);
        let (diar_pcm_ref, diar_vad_ref): (&[f32], &[(f64, f64)]) = if room_only_diar {
            (mic_pcm.as_slice(), mic_vad.as_slice())
        } else {
            (sys_pcm.as_slice(), sys_vad.as_slice())
        };

        let is_gigaam = matches!(
            preset_model_id(&opts.preset),
            MODEL_GIGAAM_V4 | MODEL_GIGAAM_V4_CTC | MODEL_GIGAAM_V3 | MODEL_GIGAAM_V3_CTC
        );

        let ((sys_segs, mic_segs, echo_dropped, asr_s), (diar_res, diar_s)) =
            if run_primary_diar && opts.speaker_aware_chunking {
                // Speaker-Aware режим: сначала быстрая диаризация (Pyannote + параллельный WeSpeaker),
                // затем передаём границы смены спикеров в DP-нарезчик ASR — разные голоса не смешиваются
                // внутри одного чанка, а на CPU нет конкуренции потоков между фазами.
                let diar = diar_opt.unwrap();
                let t_diar = Instant::now();
                let dr = diar.diarize_with_vad(
                    diar_pcm_ref,
                    Some(diar_vad_ref),
                    voices_dir,
                    &diar_opts,
                    |done, total| {
                        let dp = ((done as f64 / total.max(1) as f64) * 32.0) as u8;
                        on_progress(ProgressUpdate {
                            stage: "diarize".into(),
                            percent: (10 + dp).min(42),
                            message: format!("Определяю голоса спикеров ({done}/{total})…"),
                            text_ready: false,
                        });
                    },
                )?;
                let diar_s = t_diar.elapsed().as_secs_f64();
                if is_cancelled(cancel_ref) {
                    return Err(MlError::Cancelled);
                }

                let speaker_bounds = extract_speaker_boundaries(&dr.turns);
                let t_asr = Instant::now();
                let mut tracks_input: Vec<TrackAsrInput<'_>> = Vec::with_capacity(2);
                if !sys_asr_pcm.is_empty() && !sys_vad.is_empty() {
                    tracks_input.push(TrackAsrInput {
                        track: "sys",
                        pcm: sys_asr_pcm.as_slice(),
                        spans: sys_vad.clone(),
                        speaker_boundaries: if room_only_diar { &[] } else { &speaker_bounds },
                    });
                }
                if !mic_asr_pcm.is_empty() && !mic_vad.is_empty() {
                    tracks_input.push(TrackAsrInput {
                        track: "mic",
                        pcm: mic_asr_pcm.as_slice(),
                        spans: mic_vad.clone(),
                        speaker_boundaries: if room_only_diar { &speaker_bounds } else { &[] },
                    });
                }

                let mut by_track = if !tracks_input.is_empty() {
                    match asr.transcribe_tracks_with_options(
                        &tracks_input,
                        opts.hotwords.as_deref(),
                        decoding_mode,
                        cancel_ref,
                        |done, total| {
                            let ap = ((done as f64 / total.max(1) as f64) * 55.0) as u8;
                            on_progress(ProgressUpdate {
                                stage: "asr".into(),
                                percent: (42 + ap).min(97),
                                message: format!("Распознаю речь ({done}/{total})…"),
                                text_ready: false,
                            });
                        },
                    ) {
                        Ok(v) => v,
                        Err(AsrError::Cancelled) => return Err(MlError::Cancelled),
                        Err(e) => return Err(MlError::Asr(e)),
                    }
                } else {
                    HashMap::new()
                };
                let mut sys_segs = by_track.remove("sys").unwrap_or_default();
                let mut raw_mic_segs = by_track.remove("mic").unwrap_or_default();

                if is_gigaam {
                    if let Some(hw) = opts.hotwords.as_deref().filter(|s| !s.trim().is_empty()) {
                        let rules = build_translit_rules(hw);
                        apply_rules_to_raw_segments(&mut sys_segs, &rules);
                        apply_rules_to_raw_segments(&mut raw_mic_segs, &rules);
                    }
                }
                let asr_s = t_asr.elapsed().as_secs_f64();

                let (mic_segs, echo_dropped) = if opts.mic_dedupe && has_sys_speech {
                    dedupe_mic_echo_with_pcm(&sys_segs, raw_mic_segs, &sys_pcm, &mic_pcm)
                } else {
                    (raw_mic_segs, 0)
                };

                ((sys_segs, mic_segs, echo_dropped, asr_s), (Some(dr), diar_s))
            } else {
                let run_diar_parallel =
                    run_primary_diar && diar_opt.map(|d| d.uses_gpu()).unwrap_or(false);
                let asr_pct_atomic = std::sync::atomic::AtomicU8::new(0);
                let diar_pct_atomic = std::sync::atomic::AtomicU8::new(0);
                let diar_done_atomic = AtomicBool::new(!run_primary_diar);
                let (diar_tx, diar_rx) = std::sync::mpsc::channel::<(i32, i32)>();

                let calc_pct = |ap: u8, dp: u8| -> u8 {
                    if run_primary_diar {
                        (10 + (ap as u32 * 52 + dp as u32 * 35) / 100).min(97) as u8
                    } else {
                        (10 + (ap as u32 * 87) / 100).min(97) as u8
                    }
                };

                std::thread::scope(|s| -> Result<_, MlError> {
                    let diar_handle = if run_diar_parallel {
                        diar_opt.map(|diar| {
                            let opts_ref = &diar_opts;
                            let diar_pct_ref = &diar_pct_atomic;
                            let diar_done_ref = &diar_done_atomic;
                            let tx = diar_tx;
                            s.spawn(move || {
                                let t0 = Instant::now();
                                let res = diar.diarize_with_vad(
                                    diar_pcm_ref,
                                    Some(diar_vad_ref),
                                    voices_dir,
                                    opts_ref,
                                    |done, total| {
                                        let p =
                                            ((done as f64 / total.max(1) as f64) * 100.0) as u8;
                                        diar_pct_ref.store(p.min(100), Ordering::Relaxed);
                                        let _ = tx.send((done, total));
                                    },
                                );
                                diar_pct_ref.store(100, Ordering::Relaxed);
                                diar_done_ref.store(true, Ordering::Release);
                                drop(tx);
                                (res, t0.elapsed().as_secs_f64())
                            })
                        })
                    } else {
                        drop(diar_tx);
                        None
                    };

                    let t_asr = Instant::now();
                    let mut tracks_input: Vec<TrackAsrInput<'_>> = Vec::with_capacity(2);
                    if !sys_asr_pcm.is_empty() && !sys_vad.is_empty() {
                        tracks_input.push(TrackAsrInput {
                            track: "sys",
                            pcm: sys_asr_pcm.as_slice(),
                            spans: sys_vad.clone(),
                            speaker_boundaries: &[],
                        });
                    }
                    if !mic_asr_pcm.is_empty() && !mic_vad.is_empty() {
                        tracks_input.push(TrackAsrInput {
                            track: "mic",
                            pcm: mic_asr_pcm.as_slice(),
                            spans: mic_vad.clone(),
                            speaker_boundaries: &[],
                        });
                    }

                    let mut by_track = if !tracks_input.is_empty() {
                        match asr.transcribe_tracks_with_options(
                            &tracks_input,
                            opts.hotwords.as_deref(),
                            decoding_mode,
                            cancel_ref,
                            |done, total| {
                                let p = ((done as f64 / total.max(1) as f64) * 100.0) as u8;
                                asr_pct_atomic.store(p.min(100), Ordering::Relaxed);
                                let dp = diar_pct_atomic.load(Ordering::Relaxed);
                                on_progress(ProgressUpdate {
                                    stage: "asr".into(),
                                    percent: calc_pct(p.min(100), dp),
                                    message: format!("Распознаю речь ({done}/{total})…"),
                                    text_ready: false,
                                });
                            },
                        ) {
                            Ok(v) => v,
                            Err(AsrError::Cancelled) => return Err(MlError::Cancelled),
                            Err(e) => return Err(MlError::Asr(e)),
                        }
                    } else {
                        HashMap::new()
                    };
                    let mut sys_segs = by_track.remove("sys").unwrap_or_default();
                    let mut raw_mic_segs = by_track.remove("mic").unwrap_or_default();

                    if is_gigaam {
                        if let Some(hw) = opts.hotwords.as_deref().filter(|s| !s.trim().is_empty())
                        {
                            let rules = build_translit_rules(hw);
                            apply_rules_to_raw_segments(&mut sys_segs, &rules);
                            apply_rules_to_raw_segments(&mut raw_mic_segs, &rules);
                        }
                    }

                    asr_pct_atomic.store(100, Ordering::Relaxed);
                    let asr_s = t_asr.elapsed().as_secs_f64();

                    let (mic_segs, echo_dropped) = if opts.mic_dedupe && has_sys_speech {
                        dedupe_mic_echo_with_pcm(&sys_segs, raw_mic_segs, &sys_pcm, &mic_pcm)
                    } else {
                        (raw_mic_segs, 0)
                    };

                    if run_primary_diar && !diar_done_atomic.load(Ordering::Acquire) {
                        let mut text_first = Vec::new();
                        for seg_raw in &sys_segs {
                            text_first.push(AttributedSegment {
                                seg: Segment {
                                    start: seg_raw.start,
                                    end: seg_raw.end,
                                    speaker: "Собеседник".into(),
                                    text: seg_raw.text.clone(),
                                    uncertain: seg_raw.avg_confidence < 0.55,
                                    overlap: false,
                                    track: Some("sys".into()),
                                    extra: Default::default(),
                                },
                                words: seg_raw.words.clone(),
                            });
                        }
                        for m in &mic_segs {
                            text_first.push(AttributedSegment {
                                seg: Segment {
                                    start: m.start,
                                    end: m.end,
                                    speaker: opts.owner_name.clone(),
                                    text: m.text.clone(),
                                    uncertain: m.avg_confidence < 0.55,
                                    overlap: false,
                                    track: Some("mic".into()),
                                    extra: Default::default(),
                                },
                                words: m.words.clone(),
                            });
                        }
                        let merged_first = interleave_and_merge(text_first);
                        let _ = write_transcript_outputs(
                            recording_dir,
                            &merged_first,
                            &[],
                            &opts.preset,
                            Some("text"),
                        );
                        let dp = diar_pct_atomic.load(Ordering::Relaxed);
                        on_progress(ProgressUpdate {
                            stage: "diarize".into(),
                            percent: calc_pct(100, dp),
                            message: "Текст готов — завершаю разделение спикеров…".into(),
                            text_ready: true,
                        });
                    }

                    let (diar_res, diar_s) = match diar_handle {
                        Some(h) => {
                            while let Ok((done, total)) = diar_rx.recv() {
                                if !diar_done_atomic.load(Ordering::Relaxed) {
                                    let dp = ((done as f64 / total.max(1) as f64) * 100.0) as u8;
                                    on_progress(ProgressUpdate {
                                        stage: "diarize".into(),
                                        percent: calc_pct(100, dp.min(100)),
                                        message: format!(
                                            "Определяю голоса спикеров ({done}/{total})…"
                                        ),
                                        text_ready: false,
                                    });
                                }
                            }
                            let (r, elapsed) =
                                h.join().unwrap_or((Err(DiarError::RunFailed), 0.0));
                            (Some(r?), elapsed)
                        }
                        None if run_primary_diar => {
                            let diar = diar_opt.unwrap();
                            let t0 = Instant::now();
                            let res = diar.diarize_with_vad(
                                diar_pcm_ref,
                                Some(diar_vad_ref),
                                voices_dir,
                                &diar_opts,
                                |done, total| {
                                    let dp = ((done as f64 / total.max(1) as f64) * 100.0) as u8;
                                    on_progress(ProgressUpdate {
                                        stage: "diarize".into(),
                                        percent: calc_pct(100, dp.min(100)),
                                        message: format!(
                                            "Определяю голоса спикеров ({done}/{total})…"
                                        ),
                                        text_ready: false,
                                    });
                                },
                            )?;
                            (Some(res), t0.elapsed().as_secs_f64())
                        }
                        None => (None, 0.0),
                    };

                    Ok(((sys_segs, mic_segs, echo_dropped, asr_s), (diar_res, diar_s)))
                })?
            };

        if is_cancelled(cancel_ref) {
            return Err(MlError::Cancelled);
        }

        // 5. Итоговая пословная атрибуция спикеров, сведение и запись
        let mut final_items = Vec::with_capacity(sys_segs.len() + mic_segs.len());
        let mut clusters = diar_res
            .as_ref()
            .map(|d| d.clusters.clone())
            .unwrap_or_default();
        let mut mic_split_report: Option<serde_json::Value> = None;

        if room_only_diar {
            // Запись только в микрофон (комната / переговорная): вся диаризация шла по `mic_pcm`
            for m in mic_segs {
                match &diar_res {
                    Some(dr) => final_items.extend(split_segment_by_speaker(m, dr)),
                    None => final_items.push(AttributedSegment {
                        seg: Segment {
                            start: m.start,
                            end: m.end,
                            speaker: opts.owner_name.clone(),
                            text: m.text,
                            uncertain: m.avg_confidence < 0.55,
                            overlap: false,
                            track: Some("mic".into()),
                            extra: Default::default(),
                        },
                        words: m.words,
                    }),
                }
            }
            let unique: std::collections::HashSet<&str> = final_items
                .iter()
                .map(|i| i.seg.speaker.as_str())
                .collect();
            mic_split_report = Some(json!({
                "status": "room_full_diar",
                "fast": false,
                "speakers_found": unique.len(),
            }));
        } else {
            for s in sys_segs {
                match &diar_res {
                    Some(dr) => final_items.extend(split_segment_by_speaker(s, dr)),
                    None => final_items.push(AttributedSegment {
                        seg: Segment {
                            start: s.start,
                            end: s.end,
                            speaker: "Собеседник".into(),
                            text: s.text,
                            uncertain: s.avg_confidence < 0.55,
                            overlap: false,
                            track: Some("sys".into()),
                            extra: Default::default(),
                        },
                        words: s.words,
                    }),
                }
            }
            if opts.mic_speakers
                && !opts.skip_diarization
                && !mic_segs.is_empty()
                && !mic_pcm.is_empty()
            {
                if let Some(diar) = self.diar.as_ref() {
                    let split = split_mic_segments(
                        mic_segs,
                        &mic_pcm,
                        diar,
                        voices_dir,
                        &opts.owner_name,
                        opts.voice_threshold,
                        &clusters,
                        opts.num_speakers,
                        has_sys_speech,
                    );
                    final_items.extend(split.segments);
                    clusters.extend(split.extra_clusters);
                    mic_split_report = serde_json::to_value(&split.report).ok();
                } else {
                    for m in mic_segs {
                        final_items.push(AttributedSegment {
                            seg: Segment {
                                start: m.start,
                                end: m.end,
                                speaker: opts.owner_name.clone(),
                                text: m.text,
                                uncertain: m.avg_confidence < 0.55,
                                overlap: false,
                                track: Some("mic".into()),
                                extra: Default::default(),
                            },
                            words: m.words,
                        });
                    }
                }
            } else {
                for m in mic_segs {
                    final_items.push(AttributedSegment {
                        seg: Segment {
                            start: m.start,
                            end: m.end,
                            speaker: opts.owner_name.clone(),
                            text: m.text,
                            uncertain: m.avg_confidence < 0.55,
                            overlap: false,
                            track: Some("mic".into()),
                            extra: Default::default(),
                        },
                        words: m.words,
                    });
                }
            }
        }

        let merged_final = interleave_and_merge(final_items);
        write_transcript_outputs_with_meta(
            recording_dir,
            &merged_final,
            &clusters,
            &opts.preset,
            None,
            mic_split_report,
        )?;

        // Сохраняем компактный кэш `turns` + `centroids` в `seg_embeddings.json` за <1 мс
        // (мгновенный `rediarize_recording` без аудио; порепликовые эмбеддинги для редкого
        // `split_speaker_in_recording` вычисляются лениво по требованию без лишнего прохода WeSpeaker).
        if let Some(dr) = &diar_res {
            let _ = save_cached_diarization(recording_dir, dr);
        }

        let mut speakers: Vec<String> = Vec::new();
        for it in &merged_final {
            if !speakers.contains(&it.seg.speaker) {
                speakers.push(it.seg.speaker.clone());
            }
        }

        on_progress(ProgressUpdate {
            stage: "done".into(),
            percent: 100,
            message: "Расшифровка завершена".into(),
            text_ready: true,
        });

        Ok(TranscribeStats {
            audio_duration_s,
            load_s,
            decode_s,
            asr_s,
            diar_s,
            total_s: t_total.elapsed().as_secs_f64(),
            segments_count: merged_final.len(),
            speakers,
            echo_dropped,
        })
    }

    /// Переразделить спикеров и переузнать голоса без повторного запуска ASR.
    /// При наличии `seg_embeddings.json` переиспользует кэшированные интервалы и центроиды
    /// без повторного декодирования аудио; иначе выполняет полную диаризацию `sys` и сохраняет кэш.
    pub fn rediarize_recording<F>(
        &mut self,
        recording_dir: &Path,
        voices_dir: &Path,
        voice_threshold: f32,
        on_progress: F,
    ) -> Result<TranscribeStats, MlError>
    where
        F: FnMut(ProgressUpdate),
    {
        self.rediarize_recording_cancellable(
            recording_dir,
            voices_dir,
            voice_threshold,
            None,
            false,
            None,
            on_progress,
        )
    }

    /// Принудительно перезапустить полную диаризацию по аудио (игнорируя кэш `seg_embeddings.json`).
    pub fn rediarize_recording_force<F>(
        &mut self,
        recording_dir: &Path,
        voices_dir: &Path,
        voice_threshold: f32,
        on_progress: F,
    ) -> Result<TranscribeStats, MlError>
    where
        F: FnMut(ProgressUpdate),
    {
        self.rediarize_recording_cancellable(
            recording_dir,
            voices_dir,
            voice_threshold,
            None,
            true,
            None,
            on_progress,
        )
    }

    /// Переразделить спикеров с поддержкой отмены и фильтрации голоса владельца (`owner_name`).
    #[allow(clippy::too_many_arguments)]
    pub fn rediarize_recording_cancellable<F>(
        &mut self,
        recording_dir: &Path,
        voices_dir: &Path,
        voice_threshold: f32,
        owner_name: Option<&str>,
        force_audio: bool,
        cancel: Option<Arc<AtomicBool>>,
        on_progress: F,
    ) -> Result<TranscribeStats, MlError>
    where
        F: FnMut(ProgressUpdate),
    {
        self.cancel = cancel;
        let res = self.rediarize_recording_inner(
            recording_dir,
            voices_dir,
            voice_threshold,
            owner_name,
            force_audio,
            on_progress,
        );
        self.cancel = None;
        res
    }

    fn rediarize_recording_inner<F>(
        &mut self,
        recording_dir: &Path,
        voices_dir: &Path,
        voice_threshold: f32,
        owner_name: Option<&str>,
        force_audio: bool,
        mut on_progress: F,
    ) -> Result<TranscribeStats, MlError>
    where
        F: FnMut(ProgressUpdate),
    {
        if is_cancelled(self.cancel.as_deref()) {
            return Err(MlError::Cancelled);
        }

        let t_total = Instant::now();
        let tr_path = recording_dir.join("transcript.json");
        let raw_tr = std::fs::read_to_string(&tr_path)?;
        let mut tr: Transcript = serde_json::from_str(&raw_tr)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

        let (diar_res, audio_duration_s, load_s, decode_s, diar_s) = if !force_audio {
            if let Some(cached) = load_cached_embeddings(recording_dir)
                .filter(|c| !c.turns.is_empty() && !c.centroids.is_empty())
            {
                on_progress(ProgressUpdate {
                    stage: "diarize".into(),
                    percent: 55,
                    message: "Сверяю кэшированные голоса с обновлённой базой…".into(),
                    text_ready: false,
                });
                let t_diar = Instant::now();
                let res = build_diarization_result_from_cached(
                    cached.turns,
                    cached.centroids,
                    voices_dir,
                    voice_threshold,
                    owner_name,
                );
                let dur = tr
                    .segments
                    .iter()
                    .map(|s| s.end)
                    .fold(0.0f64, f64::max);
                (res, dur, 0.0, 0.0, t_diar.elapsed().as_secs_f64())
            } else {
                self.run_full_rediarize(
                    recording_dir,
                    voices_dir,
                    voice_threshold,
                    owner_name,
                    &tr.segments,
                    &mut on_progress,
                )?
            }
        } else {
            self.run_full_rediarize(
                recording_dir,
                voices_dir,
                voice_threshold,
                owner_name,
                &tr.segments,
                &mut on_progress,
            )?
        };

        // Сохраняем бэкап для Undo
        write_atomic(&recording_dir.join("transcript.json.bak"), raw_tr.as_bytes())?;

        let has_sys_segs = tr
            .segments
            .iter()
            .any(|s| s.track.as_deref() != Some("mic"));
        let existing_words = read_words_json(recording_dir, tr.segments.len());
        let has_word_timings = existing_words
            .as_ref()
            .map(|ws| ws.iter().any(|w| !w.is_empty()))
            .unwrap_or(false);

        if let (Some(seg_words), true) = (existing_words, has_word_timings) {
            // Пословная переатрибуция `sys`-сегментов через `split_segment_by_speaker`
            // (сохраняет смену говорящего внутри длинных реплик и обновляет `words.json`)
            let mut rebuilt: Vec<AttributedSegment> = Vec::with_capacity(tr.segments.len());
            for (seg, words) in tr.segments.into_iter().zip(seg_words) {
                if has_sys_segs && seg.track.as_deref() == Some("mic") {
                    rebuilt.push(AttributedSegment { seg, words });
                    continue;
                }
                let raw = RawSegment {
                    start: seg.start,
                    end: seg.end,
                    text: seg.text,
                    words,
                    track: seg.track.unwrap_or_else(|| "sys".to_string()),
                    avg_confidence: if seg.uncertain { 0.4 } else { 0.9 },
                };
                rebuilt.extend(split_segment_by_speaker(raw, &diar_res));
            }
            let merged = interleave_and_merge(rebuilt);
            tr.segments = merged.iter().map(|it| it.seg.clone()).collect();
            let _ = write_words_json(recording_dir, &merged);
        } else {
            for seg in &mut tr.segments {
                if has_sys_segs && seg.track.as_deref() == Some("mic") {
                    continue;
                }
                seg.speaker = assign_speaker_for_span(seg.start, seg.end, &diar_res);
                seg.overlap = has_speaker_overlap(seg.start, seg.end, &diar_res.turns);
            }
        }
        let mut speakers_map = HashMap::new();
        for c in &diar_res.clusters {
            speakers_map.insert(c.label.clone(), c.display.clone());
        }
        tr.speakers = speakers_map;
        tr.phase = None;

        let out_bytes = serde_json::to_vec_pretty(&tr)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        write_atomic(&tr_path, &out_bytes)?;
        let _ = write_transcript_markdown(recording_dir, &tr.segments);

        if !diar_res.clusters.is_empty() {
            let folder_name = recording_dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("meeting");
            let date_prefix = folder_name.get(0..10).unwrap_or("meeting");
            let spk_json = json!({
                "model": "wespeaker_en_voxceleb_resnet34_LM.onnx",
                "source": folder_name,
                "date": date_prefix,
                "speakers": diar_res.clusters,
            });
            let s_bytes = serde_json::to_vec_pretty(&spk_json)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            write_atomic(
                &recording_dir.join(format!("{date_prefix}_speakers.json")),
                &s_bytes,
            )?;
        }

        let mut speakers: Vec<String> = Vec::new();
        for s in &tr.segments {
            if !speakers.contains(&s.speaker) {
                speakers.push(s.speaker.clone());
            }
        }

        on_progress(ProgressUpdate {
            stage: "done".into(),
            percent: 100,
            message: "Спикеры обновлены".into(),
            text_ready: true,
        });

        Ok(TranscribeStats {
            audio_duration_s,
            load_s,
            decode_s,
            asr_s: 0.0,
            diar_s,
            total_s: t_total.elapsed().as_secs_f64(),
            segments_count: tr.segments.len(),
            speakers,
            echo_dropped: 0,
        })
    }

    fn run_full_rediarize<F>(
        &mut self,
        recording_dir: &Path,
        voices_dir: &Path,
        voice_threshold: f32,
        owner_name: Option<&str>,
        existing_segments: &[Segment],
        on_progress: &mut F,
    ) -> Result<(DiarizationResult, f64, f64, f64, f64), MlError>
    where
        F: FnMut(ProgressUpdate),
    {
        let has_sys_segs = existing_segments
            .iter()
            .any(|s| s.track.as_deref() != Some("mic"));
        let audio_path = if has_sys_segs {
            find_track(recording_dir, "sys")
                .or_else(|| find_track(recording_dir, "source"))
                .or_else(|| find_track(recording_dir, "mic"))
        } else {
            find_track(recording_dir, "mic")
                .or_else(|| find_track(recording_dir, "sys"))
                .or_else(|| find_track(recording_dir, "source"))
        }
        .ok_or_else(|| MlError::NoAudio(recording_dir.display().to_string()))?;

        // Проверяем только модели диаризации (ASR не нужен!)
        models::model_path(&self.models_dir, MODEL_PYANNOTE_SEG)?;
        models::model_path(&self.models_dir, MODEL_WESPEAKER_R34)?;

        on_progress(ProgressUpdate {
            stage: "load".into(),
            percent: 8,
            message: "Загружаю модели разделения спикеров…".into(),
            text_ready: false,
        });
        let t_load = Instant::now();
        if self.diar.is_none() {
            self.diar = Some(Diarizer::load_with_providers(
                &self.models_dir,
                &self.diar_seg_provider,
                &self.diar_emb_provider,
            )?);
        }
        let load_s = t_load.elapsed().as_secs_f64();

        if is_cancelled(self.cancel.as_deref()) {
            return Err(MlError::Cancelled);
        }

        on_progress(ProgressUpdate {
            stage: "decode".into(),
            percent: 18,
            message: "Декодирую аудиодорожку…".into(),
            text_ready: false,
        });
        let t_dec = Instant::now();
        let target_pcm = decode_to_mono_16k(&audio_path)?;
        let decode_s = t_dec.elapsed().as_secs_f64();
        let audio_duration_s = target_pcm.len() as f64 / TARGET_SAMPLE_RATE as f64;

        let target_spans: Vec<(f64, f64)> = existing_segments
            .iter()
            .filter(|s| {
                if has_sys_segs {
                    s.track.as_deref() != Some("mic") && s.end > s.start
                } else {
                    s.end > s.start
                }
            })
            .map(|s| (s.start, s.end))
            .collect();
        let vad_opt = (!target_spans.is_empty()).then_some(target_spans.as_slice());

        let t_diar = Instant::now();
        let diar = self.diar.as_ref().unwrap();
        let diar_res = diar.diarize_with_vad(
            &target_pcm,
            vad_opt,
            voices_dir,
            &DiarizeOptions {
                voice_threshold,
                owner_name: owner_name.map(String::from),
                num_speakers: None,
                is_room_only: !has_sys_segs,
            },
            |done, total| {
                let pct = 25 + ((done as f64 / total.max(1) as f64) * 70.0) as u8;
                on_progress(ProgressUpdate {
                    stage: "diarize".into(),
                    percent: pct.min(95),
                    message: format!("Переразделяю спикеров и сверяю голоса ({done}/{total})…"),
                    text_ready: false,
                });
            },
        )?;
        let diar_s = t_diar.elapsed().as_secs_f64();

        let _ = save_cached_diarization(recording_dir, &diar_res);

        Ok((diar_res, audio_duration_s, load_s, decode_s, diar_s))
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SplitSample {
    pub index: usize,
    pub start: f64,
    pub end: f64,
    pub text: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SplitGroupPreview {
    pub key: String,
    pub default_name: String,
    pub segment_indices: Vec<usize>,
    pub segment_count: usize,
    pub duration_s: f64,
    pub share_pct: u8,
    pub samples: Vec<SplitSample>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SplitPreview {
    pub speaker_name: String,
    pub total_segments: usize,
    pub groups: Vec<SplitGroupPreview>,
}

/// Предпросмотр разделения одного спикера на два голоса без записи в `transcript.json`.
pub fn preview_split_speaker(
    models_dir: &Path,
    recording_dir: &Path,
    speaker_name: &str,
) -> Result<SplitPreview, MlError> {
    let target_nfc: String = speaker_name.trim().nfc().collect();
    let tr_path = recording_dir.join("transcript.json");
    let raw_tr = std::fs::read_to_string(&tr_path)?;
    let tr: Transcript = serde_json::from_str(&raw_tr)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

    let target_indices: Vec<usize> = tr
        .segments
        .iter()
        .enumerate()
        .filter(|(_, s)| s.speaker.nfc().collect::<String>() == target_nfc)
        .map(|(i, _)| i)
        .collect();

    if target_indices.len() < 2 {
        return Err(MlError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "У спикера меньше двух реплик — делить нечего",
        )));
    }

    let mut weighted_embs: Vec<(usize, Vec<f32>, f32)> = Vec::new();
    let eligible_count = target_indices
        .iter()
        .filter(|&&idx| (tr.segments[idx].end - tr.segments[idx].start) >= 0.6)
        .count();

    if let Some(cached) = load_cached_embeddings(recording_dir) {
        if !cached.segments.is_empty() {
            for &idx in &target_indices {
                let s = &tr.segments[idx];
                if let Some(hit) = cached.segments.iter().find(|c| {
                    !c.embedding.is_empty()
                        && (c.start - s.start).abs() <= 0.15
                        && (c.end - s.end).abs() <= 0.15
                }) {
                    let w = (s.end - s.start).clamp(0.5, 10.0) as f32;
                    weighted_embs.push((idx, hit.embedding.clone(), w));
                }
            }
        }
    }

    let cache_sufficient =
        weighted_embs.len() >= 2 && weighted_embs.len() * 2 >= eligible_count.max(2);
    if !cache_sufficient {
        let mic_count = target_indices
            .iter()
            .filter(|&&idx| tr.segments[idx].track.as_deref() == Some("mic"))
            .count();
        let prefer_mic = mic_count * 2 >= target_indices.len();
        let chosen_audio = if prefer_mic {
            find_track(recording_dir, "mic")
                .or_else(|| find_track(recording_dir, "sys"))
                .or_else(|| find_track(recording_dir, "source"))
        } else {
            find_track(recording_dir, "sys")
                .or_else(|| find_track(recording_dir, "source"))
                .or_else(|| find_track(recording_dir, "mic"))
        };
        if let Some(audio_path) = chosen_audio {
            if models::model_path(models_dir, MODEL_WESPEAKER_R34).is_ok() {
                if let Ok(pcm) = decode_to_mono_16k(&audio_path) {
                    let mut chunks: Vec<(usize, &[f32])> = Vec::new();
                    for &idx in &target_indices {
                        let s = &tr.segments[idx];
                        let i0 =
                            ((s.start * TARGET_SAMPLE_RATE as f64).floor() as usize).min(pcm.len());
                        let i1 =
                            ((s.end * TARGET_SAMPLE_RATE as f64).ceil() as usize).min(pcm.len());
                        if i1 > i0 + 9600 {
                            let capped_i1 = i1.min(i0 + (TARGET_SAMPLE_RATE as usize) * 10);
                            chunks.push((idx, &pcm[i0..capped_i1]));
                        }
                    }
                    if chunks.len() >= 2 {
                        if let Ok(embs) = extract_voice_embeddings_batch(models_dir, &chunks) {
                            weighted_embs = embs
                                .into_iter()
                                .map(|(idx, emb)| {
                                    let s = &tr.segments[idx];
                                    let w = (s.end - s.start).clamp(0.5, 10.0) as f32;
                                    (idx, emb, w)
                                })
                                .collect();
                        }
                    }
                }
            }
        }
    }

    let mut groups: HashMap<usize, u8> = if weighted_embs.len() >= 2 {
        split_embeddings_weighted(&weighted_embs)
    } else {
        HashMap::new()
    };

    if groups.len() < 2 {
        let mid = target_indices.len() / 2;
        for (pos, &idx) in target_indices.iter().enumerate() {
            groups.insert(idx, if pos < mid { 0 } else { 1 });
        }
    } else {
        let anchored: Vec<(f64, u8)> = groups
            .iter()
            .map(|(&idx, &g)| {
                let s = &tr.segments[idx];
                ((s.start + s.end) * 0.5, g)
            })
            .collect();
        for &idx in &target_indices {
            if let std::collections::hash_map::Entry::Vacant(e) = groups.entry(idx) {
                let s = &tr.segments[idx];
                let mid = (s.start + s.end) * 0.5;
                let nearest = anchored
                    .iter()
                    .min_by(|a, b| {
                        (a.0 - mid)
                            .abs()
                            .partial_cmp(&(b.0 - mid).abs())
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .map(|(_, g)| *g)
                    .unwrap_or(0);
                e.insert(nearest);
            }
        }
    }

    let mut idx_a = Vec::new();
    let mut idx_b = Vec::new();
    for &idx in &target_indices {
        if groups.get(&idx).copied().unwrap_or(0) == 0 {
            idx_a.push(idx);
        } else {
            idx_b.push(idx);
        }
    }

    let total_dur: f64 = target_indices
        .iter()
        .map(|&i| (tr.segments[i].end - tr.segments[i].start).max(0.1))
        .sum::<f64>()
        .max(0.1);

    let build_group = |key: &str, default_name: String, idxs: Vec<usize>| -> SplitGroupPreview {
        let dur: f64 = idxs
            .iter()
            .map(|&i| (tr.segments[i].end - tr.segments[i].start).max(0.1))
            .sum();
        let share_pct = ((dur / total_dur) * 100.0).round().clamp(1.0, 99.0) as u8;
        let mut by_len = idxs.clone();
        by_len.sort_by(|&i1, &i2| {
            let l1 = tr.segments[i1].text.chars().count();
            let l2 = tr.segments[i2].text.chars().count();
            l2.cmp(&l1)
        });
        let mut samples: Vec<SplitSample> = by_len
            .into_iter()
            .take(3)
            .map(|i| SplitSample {
                index: i,
                start: tr.segments[i].start,
                end: tr.segments[i].end,
                text: tr.segments[i].text.clone(),
            })
            .collect();
        samples.sort_by_key(|s| s.index);

        SplitGroupPreview {
            key: key.to_string(),
            default_name,
            segment_count: idxs.len(),
            segment_indices: idxs,
            duration_s: dur,
            share_pct,
            samples,
        }
    };

    let group_a = build_group("a", target_nfc.clone(), idx_a);
    let group_b = build_group("b", format!("{target_nfc} (Б)"), idx_b);

    Ok(SplitPreview {
        speaker_name: target_nfc,
        total_segments: target_indices.len(),
        groups: vec![group_a, group_b],
    })
}

/// Применить разбиение спикера с именами, выбранными пользователем (с бэкапом для Undo).
pub fn apply_split_speaker(
    recording_dir: &Path,
    assignments: &[(usize, String)],
) -> Result<usize, MlError> {
    if assignments.is_empty() {
        return Ok(0);
    }
    let tr_path = recording_dir.join("transcript.json");
    let raw_tr = std::fs::read_to_string(&tr_path)?;
    let mut tr: Transcript = serde_json::from_str(&raw_tr)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

    write_atomic(&recording_dir.join("transcript.json.bak"), raw_tr.as_bytes())?;

    let mut changed = 0usize;
    for (idx, raw_name) in assignments {
        let clean: String = raw_name.trim().nfc().collect();
        if clean.is_empty() {
            continue;
        }
        if let Some(seg) = tr.segments.get_mut(*idx) {
            if seg.speaker != clean {
                seg.speaker = clean;
                changed += 1;
            }
        }
    }

    let out_bytes = serde_json::to_vec_pretty(&tr)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write_atomic(&tr_path, &out_bytes)?;

    Ok(changed)
}

/// Разделить реплики одного спикера на двух (`<имя> (А)` и `<имя> (Б)`) с использованием
/// взвешенного AHC (average-linkage) + k-means++ по 256-dim WeSpeaker-эмбеддингам сегментов.
/// При наличии кэша `seg_embeddings.json` переиспользует эмбеддинги без декодирования аудио.
pub fn split_speaker_in_recording(
    models_dir: &Path,
    recording_dir: &Path,
    speaker_name: &str,
) -> Result<(String, String, usize), MlError> {
    let preview = preview_split_speaker(models_dir, recording_dir, speaker_name)?;
    let name_a = format!("{} (А)", preview.speaker_name);
    let name_b = format!("{} (Б)", preview.speaker_name);
    let mut assignments = Vec::new();
    let mut moved = 0usize;
    if let Some(ga) = preview.groups.first() {
        for &idx in &ga.segment_indices {
            assignments.push((idx, name_a.clone()));
        }
    }
    if let Some(gb) = preview.groups.get(1) {
        moved = gb.segment_count;
        for &idx in &gb.segment_indices {
            assignments.push((idx, name_b.clone()));
        }
    }
    apply_split_speaker(recording_dir, &assignments)?;
    Ok((name_a, name_b, moved))
}

fn save_cached_diarization(
    recording_dir: &Path,
    diar_res: &DiarizationResult,
) -> std::io::Result<()> {
    let rounded_centroids: HashMap<i32, Vec<f32>> = diar_res
        .centroids
        .iter()
        .map(|(&id, v)| (id, round_vec4(v)))
        .collect();

    let payload = CachedEmbeddingsFile {
        version: 1,
        model: "wespeaker_en_voxceleb_resnet34_LM.onnx".to_string(),
        turns: diar_res.turns.clone(),
        centroids: rounded_centroids,
        segments: Vec::new(),
    };

    let bytes = serde_json::to_vec(&payload)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write_atomic(&recording_dir.join(SEG_EMBEDDINGS_FILE), &bytes)
}

fn load_cached_embeddings(recording_dir: &Path) -> Option<CachedEmbeddingsFile> {
    let raw = std::fs::read_to_string(recording_dir.join(SEG_EMBEDDINGS_FILE)).ok()?;
    serde_json::from_str::<CachedEmbeddingsFile>(&raw).ok()
}

fn round_vec4(v: &[f32]) -> Vec<f32> {
    v.iter()
        .map(|&x| (x * 10_000.0).round() / 10_000.0)
        .collect()
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false)
}

fn read_meta_track_offset(dir: &Path) -> Option<f64> {
    let raw = std::fs::read_to_string(dir.join("meta.json")).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let off = val.get("track_offset").and_then(|v| v.as_f64())?;
    (off.is_finite() && off.abs() > 0.02 && off.abs() <= 30.0).then_some(off)
}

fn find_track(dir: &Path, stem: &str) -> Option<PathBuf> {
    for ext in AUDIO_EXTS {
        let p = dir.join(format!("{stem}.{ext}"));
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn split_speaker_reuses_cached_seg_embeddings_without_audio() {
        let dir = tempdir().unwrap();
        let models_dir = tempdir().unwrap();

        let tr = Transcript {
            version: 1,
            segments: vec![
                Segment {
                    start: 0.0,
                    end: 3.0,
                    speaker: "Спикер 1".into(),
                    text: "Первая реплика А".into(),
                    track: Some("sys".into()),
                    ..Default::default()
                },
                Segment {
                    start: 3.5,
                    end: 6.5,
                    speaker: "Спикер 1".into(),
                    text: "Вторая реплика А".into(),
                    track: Some("sys".into()),
                    ..Default::default()
                },
                Segment {
                    start: 7.0,
                    end: 10.0,
                    speaker: "Спикер 1".into(),
                    text: "Первая реплика Б".into(),
                    track: Some("sys".into()),
                    ..Default::default()
                },
                Segment {
                    start: 10.5,
                    end: 13.5,
                    speaker: "Спикер 1".into(),
                    text: "Вторая реплика Б".into(),
                    track: Some("sys".into()),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        std::fs::write(
            dir.path().join("transcript.json"),
            serde_json::to_vec_pretty(&tr).unwrap(),
        )
        .unwrap();

        let cache = CachedEmbeddingsFile {
            version: 1,
            model: "wespeaker".into(),
            turns: vec![],
            centroids: HashMap::new(),
            segments: vec![
                CachedSegmentEmbedding {
                    start: 0.0,
                    end: 3.0,
                    track: Some("sys".into()),
                    embedding: vec![1.0, 0.0, 0.0],
                },
                CachedSegmentEmbedding {
                    start: 3.5,
                    end: 6.5,
                    track: Some("sys".into()),
                    embedding: vec![0.99, 0.05, 0.0],
                },
                CachedSegmentEmbedding {
                    start: 7.0,
                    end: 10.0,
                    track: Some("sys".into()),
                    embedding: vec![0.0, 1.0, 0.0],
                },
                CachedSegmentEmbedding {
                    start: 10.5,
                    end: 13.5,
                    track: Some("sys".into()),
                    embedding: vec![0.05, 0.99, 0.0],
                },
            ],
        };
        std::fs::write(
            dir.path().join(SEG_EMBEDDINGS_FILE),
            serde_json::to_vec(&cache).unwrap(),
        )
        .unwrap();

        // Ни аудио, ни ONNX-моделей нет — должно чисто разделиться из кэша!
        let (a, b, moved) =
            split_speaker_in_recording(models_dir.path(), dir.path(), "Спикер 1").unwrap();
        assert_eq!(a, "Спикер 1 (А)");
        assert_eq!(b, "Спикер 1 (Б)");
        assert_eq!(moved, 2);

        let updated: Transcript =
            serde_json::from_str(&std::fs::read_to_string(dir.path().join("transcript.json")).unwrap())
                .unwrap();
        assert_eq!(updated.segments[0].speaker, "Спикер 1 (А)");
        assert_eq!(updated.segments[1].speaker, "Спикер 1 (А)");
        assert_eq!(updated.segments[2].speaker, "Спикер 1 (Б)");
        assert_eq!(updated.segments[3].speaker, "Спикер 1 (Б)");
    }

    #[test]
    fn rediarize_reuses_cached_turns_and_centroids_without_audio() {
        let dir = tempdir().unwrap();
        let models_dir = tempdir().unwrap();
        let voices_dir = tempdir().unwrap();

        // Сохраняем знакомый голос в voices_dir
        let voice_json = json!({
            "samples": [{ "embedding": [0.0, 1.0, 0.0] }]
        });
        std::fs::write(
            voices_dir.path().join("Иван.json"),
            serde_json::to_vec(&voice_json).unwrap(),
        )
        .unwrap();

        let tr = Transcript {
            version: 1,
            segments: vec![Segment {
                start: 1.0,
                end: 4.0,
                speaker: "Спикер 1".into(),
                text: "Привет".into(),
                track: Some("sys".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        std::fs::write(
            dir.path().join("transcript.json"),
            serde_json::to_vec_pretty(&tr).unwrap(),
        )
        .unwrap();

        let mut centroids = HashMap::new();
        centroids.insert(0, vec![0.0, 1.0, 0.0]);
        let cache = CachedEmbeddingsFile {
            version: 1,
            model: "wespeaker".into(),
            turns: vec![DiarTurn {
                start: 0.5,
                end: 4.5,
                speaker: 0,
            }],
            centroids,
            segments: vec![],
        };
        std::fs::write(
            dir.path().join(SEG_EMBEDDINGS_FILE),
            serde_json::to_vec(&cache).unwrap(),
        )
        .unwrap();

        let mut engine = MlEngine::new(models_dir.path());
        let stats = engine
            .rediarize_recording(dir.path(), voices_dir.path(), 0.72, |_| {})
            .unwrap();
        assert_eq!(stats.speakers, vec!["Иван".to_string()]);
        assert_eq!(stats.decode_s, 0.0);
    }

    #[test]
    fn transcribe_recording_respects_cancel_flag() {
        let dir = tempdir().unwrap();
        let models_dir = tempdir().unwrap();
        let voices_dir = tempdir().unwrap();
        let mut engine = MlEngine::new(models_dir.path());
        let cancel = Arc::new(AtomicBool::new(true));
        let err = engine
            .transcribe_recording_cancellable(
                dir.path(),
                voices_dir.path(),
                &TranscribeOptions::default(),
                Some(cancel),
                |_| {},
            )
            .unwrap_err();
        assert!(matches!(err, MlError::Cancelled));
    }

    #[test]
    fn configure_accelerator_selects_platform_optimal_providers() {
        let dir = tempdir().unwrap();
        let mut engine = MlEngine::new(dir.path());
        if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            assert_eq!(engine.asr_provider(), "cpu");
            assert_eq!(engine.diarize_provider(), "coreml");
        } else if has_cuda_driver() {
            assert_eq!(engine.asr_provider(), "cuda");
            assert_eq!(engine.diarize_provider(), "cuda");
        } else {
            assert_eq!(engine.asr_provider(), "cpu");
            assert_eq!(engine.diarize_provider(), "cpu");
        }
        engine.configure_accelerator("cpu");
        assert_eq!(engine.asr_provider(), "cpu");
        assert_eq!(engine.diarize_provider(), "cpu");
    }
}
