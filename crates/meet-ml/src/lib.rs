//! Нативный ML-движок Meet 1.0 на ONNX (`sherpa-onnx 2.0.4`):
//! параллельное декодирование аудио в Rust, Silero VAD v5, GigaAM-v4 / Whisper с DP hotwords,
//! диаризация Pyannote 3.0 fp32 + WeSpeaker ResNet34 (CPU / CoreML fallback), пословная атрибуция
//! спикеров, кэш эмбеддингов `seg_embeddings.json` и 100% совместимость с голосами 0.6.x.

pub mod asr;
pub mod audio;
pub mod diarize;
pub mod models;
pub mod post;

use crate::asr::{AsrEngine, AsrError};
use crate::audio::{decode_to_mono_16k, AudioDecodeError, TARGET_SAMPLE_RATE};
use crate::diarize::{
    assign_speaker_for_span, build_diarization_result_from_cached, extract_voice_embeddings_batch,
    has_speaker_overlap, split_embeddings_weighted, split_segment_by_speaker, DiarError, DiarTurn,
    DiarizationResult, DiarizeOptions, Diarizer,
};
use crate::models::{
    download_model, list_models, DownloadProgress, ModelError, ModelStatus, MODEL_GIGAAM_V4,
    MODEL_PYANNOTE_SEG, MODEL_SILERO_VAD, MODEL_WESPEAKER_R34, MODEL_WHISPER_TURBO,
};
use crate::post::{
    dedupe_mic_echo_with_pcm, interleave_and_merge, write_transcript_outputs, AttributedSegment,
};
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

const AUDIO_EXTS: &[&str] = &["opus", "wav", "ogg", "flac", "mp3", "m4a", "webm"];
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscribeOptions {
    pub preset: String,
    pub language: String,
    pub owner_name: String,
    pub voice_threshold: f32,
    pub mic_dedupe: bool,
    pub hotwords: Option<String>,
    pub skip_diarization: bool,
}

impl Default for TranscribeOptions {
    fn default() -> Self {
        Self {
            preset: "gigaam-v4".to_string(),
            language: "ru".to_string(),
            owner_name: "Вы".to_string(),
            voice_threshold: 0.72,
            mic_dedupe: true,
            hotwords: None,
            skip_diarization: false,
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
                if cfg!(target_os = "macos") {
                    self.set_asr_provider("cpu");
                    self.set_diarize_providers("cpu", "coreml");
                } else {
                    self.set_asr_provider("cuda");
                    self.set_diarize_providers("cuda", "cuda");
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

    /// Убедиться, что нужные для расшифровки модели скачаны (иначе вернуть первую отсутствующую).
    pub fn ensure_ready(&self, preset: &str, need_diar: bool) -> Result<(), ModelError> {
        let mut req = vec![MODEL_SILERO_VAD];
        if preset == "whisper-turbo" || preset == "whisper-large-v3" {
            req.push(MODEL_WHISPER_TURBO);
        } else {
            req.push(MODEL_GIGAAM_V4);
        }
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

        let need_diar = !opts.skip_diarization && sys_path.is_some();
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
        if reload_asr {
            self.asr = Some(AsrEngine::load_with_provider(
                &self.models_dir,
                &opts.preset,
                &opts.language,
                &self.asr_provider,
            )?);
        }
        if need_diar && self.diar.is_none() {
            self.diar = Some(Diarizer::load_with_providers(
                &self.models_dir,
                &self.diar_seg_provider,
                &self.diar_emb_provider,
            )?);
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
        let (sys_pcm, mic_pcm) = std::thread::scope(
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
        let decode_s = t_dec.elapsed().as_secs_f64();
        let audio_duration_s =
            sys_pcm.len().max(mic_pcm.len()) as f64 / TARGET_SAMPLE_RATE as f64;

        if is_cancelled(cancel_ref) {
            return Err(MlError::Cancelled);
        }

        // 3–4. Параллельный конвейер: ASR (CPU) и диаризация (CoreML GPU+ANE / CUDA / CPU)
        // работают одновременно на независимых ресурсах, так как диаризации нужен только `sys_pcm`.
        let asr = self.asr.as_ref().unwrap();
        let diar_opt = if need_diar { self.diar.as_ref() } else { None };
        let diar_opts = DiarizeOptions {
            voice_threshold: opts.voice_threshold,
            owner_name: Some(opts.owner_name.clone()),
        };

        let asr_pct_atomic = std::sync::atomic::AtomicU8::new(0);
        let diar_pct_atomic = std::sync::atomic::AtomicU8::new(0);
        let diar_done_atomic = AtomicBool::new(!need_diar);
        let (diar_tx, diar_rx) = std::sync::mpsc::channel::<(i32, i32)>();

        let calc_pct = |ap: u8, dp: u8| -> u8 {
            if need_diar {
                (10 + (ap as u32 * 52 + dp as u32 * 35) / 100).min(97) as u8
            } else {
                (10 + (ap as u32 * 87) / 100).min(97) as u8
            }
        };

        let ((sys_segs, mic_segs, echo_dropped, asr_s), (diar_res, diar_s)) =
            std::thread::scope(|s| -> Result<_, MlError> {
                let diar_handle = diar_opt.map(|diar| {
                    let sys_ref = &sys_pcm;
                    let opts_ref = &diar_opts;
                    let diar_pct_ref = &diar_pct_atomic;
                    let diar_done_ref = &diar_done_atomic;
                    let tx = diar_tx;
                    s.spawn(move || {
                        let t0 = Instant::now();
                        let res = diar.diarize_with_options(
                            sys_ref,
                            voices_dir,
                            opts_ref,
                            |done, total| {
                                let p = ((done as f64 / total.max(1) as f64) * 100.0) as u8;
                                diar_pct_ref.store(p.min(100), Ordering::Relaxed);
                                let _ = tx.send((done, total));
                            },
                        );
                        diar_pct_ref.store(100, Ordering::Relaxed);
                        diar_done_ref.store(true, Ordering::Release);
                        drop(tx);
                        (res, t0.elapsed().as_secs_f64())
                    })
                });

                // Основной поток: ASR `sys` + `mic`
                let t_asr = Instant::now();
                let sys_segs = if !sys_pcm.is_empty() {
                    match asr.transcribe_pcm_cancellable(
                        &sys_pcm,
                        "sys",
                        opts.hotwords.as_deref(),
                        cancel_ref,
                        |done, total| {
                            let share = if mic_pcm.is_empty() { 100.0 } else { 75.0 };
                            let p = ((done as f64 / total.max(1) as f64) * share) as u8;
                            asr_pct_atomic.store(p.min(100), Ordering::Relaxed);
                            let dp = diar_pct_atomic.load(Ordering::Relaxed);
                            on_progress(ProgressUpdate {
                                stage: "asr".into(),
                                percent: calc_pct(p.min(100), dp),
                                message: format!("Распознаю речь собеседников ({done}/{total})…"),
                                text_ready: false,
                            });
                        },
                    ) {
                        Ok(v) => v,
                        Err(AsrError::Cancelled) => return Err(MlError::Cancelled),
                        Err(e) => return Err(MlError::Asr(e)),
                    }
                } else {
                    Vec::new()
                };

                let raw_mic_segs = if !mic_pcm.is_empty() {
                    match asr.transcribe_pcm_cancellable(
                        &mic_pcm,
                        "mic",
                        opts.hotwords.as_deref(),
                        cancel_ref,
                        |done, total| {
                            let base = if sys_pcm.is_empty() { 0.0 } else { 75.0 };
                            let span = 100.0 - base;
                            let p = (base + (done as f64 / total.max(1) as f64) * span) as u8;
                            asr_pct_atomic.store(p.min(100), Ordering::Relaxed);
                            let dp = diar_pct_atomic.load(Ordering::Relaxed);
                            on_progress(ProgressUpdate {
                                stage: "asr".into(),
                                percent: calc_pct(p.min(100), dp),
                                message: format!("Распознаю вашу дорожку ({done}/{total})…"),
                                text_ready: false,
                            });
                        },
                    ) {
                        Ok(v) => v,
                        Err(AsrError::Cancelled) => return Err(MlError::Cancelled),
                        Err(e) => return Err(MlError::Asr(e)),
                    }
                } else {
                    Vec::new()
                };
                asr_pct_atomic.store(100, Ordering::Relaxed);
                let asr_s = t_asr.elapsed().as_secs_f64();

                let (mic_segs, echo_dropped) = if opts.mic_dedupe {
                    dedupe_mic_echo_with_pcm(&sys_segs, raw_mic_segs, &sys_pcm, &mic_pcm)
                } else {
                    (raw_mic_segs, 0)
                };

                // Если диаризация ещё идёт — сразу публикуем черновик с текстом (`text_ready: true`).
                // Если диаризация на GPU/ANE уже успела завершиться, сразу переходим к финальной сборке.
                if need_diar && !diar_done_atomic.load(Ordering::Acquire) {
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
                        // Дочитываем живые тики прогресса диаризации в вызывающем потоке
                        while let Ok((done, total)) = diar_rx.recv() {
                            if !diar_done_atomic.load(Ordering::Relaxed) {
                                let dp = ((done as f64 / total.max(1) as f64) * 100.0) as u8;
                                on_progress(ProgressUpdate {
                                    stage: "diarize".into(),
                                    percent: calc_pct(100, dp.min(100)),
                                    message: format!("Определяю голоса спикеров ({done}/{total})…"),
                                    text_ready: false,
                                });
                            }
                        }
                        let (r, elapsed) =
                            h.join().unwrap_or((Err(DiarError::RunFailed), 0.0));
                        (Some(r?), elapsed)
                    }
                    None => (None, 0.0),
                };

                Ok(((sys_segs, mic_segs, echo_dropped, asr_s), (diar_res, diar_s)))
            })?;

        if is_cancelled(cancel_ref) {
            return Err(MlError::Cancelled);
        }

        // 5. Итоговая пословная атрибуция спикеров, сведение и запись
        let mut final_items = Vec::with_capacity(sys_segs.len() + mic_segs.len());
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

        let merged_final = interleave_and_merge(final_items);
        let clusters = diar_res
            .as_ref()
            .map(|d| d.clusters.clone())
            .unwrap_or_default();
        write_transcript_outputs(recording_dir, &merged_final, &clusters, &opts.preset, None)?;

        // Сохраняем компактный кэш эмбеддингов `seg_embeddings.json` для мгновенных
        // `split_speaker_in_recording` и `rediarize_recording` без повторного декодирования аудио.
        if let (Some(dr), Some(diar)) = (&diar_res, self.diar.as_ref()) {
            let _ = save_cached_embeddings(
                recording_dir,
                dr,
                &merged_final
                    .iter()
                    .map(|it| it.seg.clone())
                    .collect::<Vec<_>>(),
                &sys_pcm,
                diar,
            );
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
        self.rediarize_recording_inner(recording_dir, voices_dir, voice_threshold, false, on_progress)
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
        self.rediarize_recording_inner(recording_dir, voices_dir, voice_threshold, true, on_progress)
    }

    fn rediarize_recording_inner<F>(
        &mut self,
        recording_dir: &Path,
        voices_dir: &Path,
        voice_threshold: f32,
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
                    None,
                );
                let dur = tr
                    .segments
                    .iter()
                    .map(|s| s.end)
                    .fold(0.0f64, f64::max);
                (res, dur, 0.0, 0.0, t_diar.elapsed().as_secs_f64())
            } else {
                self.run_full_rediarize(recording_dir, voices_dir, voice_threshold, &tr.segments, &mut on_progress)?
            }
        } else {
            self.run_full_rediarize(recording_dir, voices_dir, voice_threshold, &tr.segments, &mut on_progress)?
        };

        // Сохраняем бэкап для Undo
        write_atomic(&recording_dir.join("transcript.json.bak"), raw_tr.as_bytes())?;

        for seg in &mut tr.segments {
            if seg.track.as_deref() == Some("mic") {
                continue;
            }
            seg.speaker = assign_speaker_for_span(seg.start, seg.end, &diar_res);
            seg.overlap = has_speaker_overlap(seg.start, seg.end, &diar_res.turns);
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
        existing_segments: &[Segment],
        on_progress: &mut F,
    ) -> Result<(DiarizationResult, f64, f64, f64, f64), MlError>
    where
        F: FnMut(ProgressUpdate),
    {
        let sys_path = find_track(recording_dir, "sys")
            .or_else(|| find_track(recording_dir, "source"))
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
        let sys_pcm = decode_to_mono_16k(&sys_path)?;
        let decode_s = t_dec.elapsed().as_secs_f64();
        let audio_duration_s = sys_pcm.len() as f64 / TARGET_SAMPLE_RATE as f64;

        let t_diar = Instant::now();
        let diar = self.diar.as_ref().unwrap();
        let diar_res = diar.diarize(&sys_pcm, voices_dir, voice_threshold, |done, total| {
            let pct = 25 + ((done as f64 / total.max(1) as f64) * 70.0) as u8;
            on_progress(ProgressUpdate {
                stage: "diarize".into(),
                percent: pct.min(95),
                message: format!("Переразделяю спикеров и сверяю голоса ({done}/{total})…"),
                text_ready: false,
            });
        })?;
        let diar_s = t_diar.elapsed().as_secs_f64();

        let _ = save_cached_embeddings(recording_dir, &diar_res, existing_segments, &sys_pcm, diar);

        Ok((diar_res, audio_duration_s, load_s, decode_s, diar_s))
    }
}

/// Разделить реплики одного спикера на двух (`<имя> (А)` и `<имя> (Б)`) с использованием
/// взвешенного AHC (average-linkage) + k-means++ по 256-dim WeSpeaker-эмбеддингам сегментов.
/// При наличии кэша `seg_embeddings.json` переиспользует эмбеддинги без декодирования аудио.
pub fn split_speaker_in_recording(
    models_dir: &Path,
    recording_dir: &Path,
    speaker_name: &str,
) -> Result<(String, String, usize), MlError> {
    let target_nfc: String = speaker_name.trim().nfc().collect();
    let tr_path = recording_dir.join("transcript.json");
    let raw_tr = std::fs::read_to_string(&tr_path)?;
    let mut tr: Transcript = serde_json::from_str(&raw_tr)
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

    // 1. Сначала пробуем переиспользовать кэшированные эмбеддинги из `seg_embeddings.json`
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

    // 2. Если кэш неполный (< 2 сегментов или меньше половины подходящих) — доизвлекаем из аудио
    let cache_sufficient =
        weighted_embs.len() >= 2 && weighted_embs.len() * 2 >= eligible_count.max(2);
    if !cache_sufficient {
        if let Some(audio_path) = find_track(recording_dir, "sys")
            .or_else(|| find_track(recording_dir, "source"))
            .or_else(|| find_track(recording_dir, "mic"))
        {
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

    // Назначаем метки сегментам без эмбеддинга (или всем пополам, если эмбеддингов < 2)
    if groups.len() < 2 {
        let mid = target_indices.len() / 2;
        for (pos, &idx) in target_indices.iter().enumerate() {
            groups.insert(idx, if pos < mid { 0 } else { 1 });
        }
    } else {
        // Короткие сегменты получают кластер ближайшего по времени размеченного сегмента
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

    // Сохраняем бэкап для Undo
    write_atomic(&recording_dir.join("transcript.json.bak"), raw_tr.as_bytes())?;

    let name_a = format!("{target_nfc} (А)");
    let name_b = format!("{target_nfc} (Б)");
    let mut moved = 0usize;
    for &idx in &target_indices {
        let g = groups.get(&idx).copied().unwrap_or(0);
        if g == 0 {
            tr.segments[idx].speaker = name_a.clone();
        } else {
            tr.segments[idx].speaker = name_b.clone();
            moved += 1;
        }
    }

    let out_bytes = serde_json::to_vec_pretty(&tr)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write_atomic(&tr_path, &out_bytes)?;

    Ok((name_a, name_b, moved))
}

fn save_cached_embeddings(
    recording_dir: &Path,
    diar_res: &DiarizationResult,
    segments: &[Segment],
    sys_pcm: &[f32],
    diar: &Diarizer,
) -> std::io::Result<()> {
    let mut seg_embs = Vec::new();
    let sr = TARGET_SAMPLE_RATE as f64;
    let max_samples = (TARGET_SAMPLE_RATE as usize) * 10;

    if !sys_pcm.is_empty() {
        for s in segments {
            if s.track.as_deref() == Some("mic") {
                continue;
            }
            if (s.end - s.start) < 0.6 {
                continue;
            }
            let i0 = ((s.start * sr).floor() as usize).min(sys_pcm.len());
            let i1 = ((s.end * sr).ceil() as usize).min(sys_pcm.len());
            if i1 <= i0 + 8000 {
                continue;
            }
            let capped_i1 = i1.min(i0 + max_samples);
            if let Some(emb) = diar.extract_embedding(&sys_pcm[i0..capped_i1]) {
                seg_embs.push(CachedSegmentEmbedding {
                    start: round2(s.start),
                    end: round2(s.end),
                    track: s.track.clone(),
                    embedding: round_vec4(&emb),
                });
            }
        }
    }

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
        segments: seg_embs,
    };

    let bytes = serde_json::to_vec(&payload)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write_atomic(&recording_dir.join(SEG_EMBEDDINGS_FILE), &bytes)
}

fn load_cached_embeddings(recording_dir: &Path) -> Option<CachedEmbeddingsFile> {
    let raw = std::fs::read_to_string(recording_dir.join(SEG_EMBEDDINGS_FILE)).ok()?;
    serde_json::from_str::<CachedEmbeddingsFile>(&raw).ok()
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn round_vec4(v: &[f32]) -> Vec<f32> {
    v.iter()
        .map(|&x| (x * 10_000.0).round() / 10_000.0)
        .collect()
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false)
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
        if cfg!(target_os = "macos") {
            assert_eq!(engine.asr_provider(), "cpu");
            assert_eq!(engine.diarize_provider(), "coreml");
        } else {
            assert_eq!(engine.asr_provider(), "cuda");
            assert_eq!(engine.diarize_provider(), "cuda");
        }
        engine.configure_accelerator("cpu");
        assert_eq!(engine.asr_provider(), "cpu");
        assert_eq!(engine.diarize_provider(), "cpu");
    }
}
