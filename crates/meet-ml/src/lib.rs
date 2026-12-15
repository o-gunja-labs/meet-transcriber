//! Нативный ML-движок Meet 1.0 на ONNX (`sherpa-onnx 2.0.4`):
//! декодирование аудио в Rust, Silero VAD v5, GigaAM-v4 / Whisper,
//! диаризация Pyannote 3.0 fp32 + WeSpeaker ResNet34 и 100% совместимость с голосами 0.6.x.

pub mod asr;
pub mod audio;
pub mod diarize;
pub mod models;
pub mod post;

use crate::asr::{AsrEngine, AsrError};
use crate::audio::{decode_to_mono_16k, AudioDecodeError, TARGET_SAMPLE_RATE};
use crate::diarize::{assign_speaker_to_segment, DiarError, Diarizer};
use crate::models::{
    download_model, list_models, DownloadProgress, ModelError, ModelStatus, MODEL_GIGAAM_V4,
    MODEL_PYANNOTE_SEG, MODEL_SILERO_VAD, MODEL_WESPEAKER_R34, MODEL_WHISPER_TURBO,
};
use crate::post::{dedupe_mic_echo, interleave_and_merge, write_transcript_outputs, AttributedSegment};
use meet_core::Segment;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Instant;
use thiserror::Error;

const AUDIO_EXTS: &[&str] = &["opus", "wav", "ogg", "flac", "mp3", "m4a", "webm"];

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

/// Долгоживущий кэш загруженных ONNX-моделей (живёт внутри `meet ml-worker`).
pub struct MlEngine {
    models_dir: PathBuf,
    asr: Option<AsrEngine>,
    diar: Option<Diarizer>,
}

impl MlEngine {
    pub fn new(models_dir: impl Into<PathBuf>) -> Self {
        Self {
            models_dir: models_dir.into(),
            asr: None,
            diar: None,
        }
    }

    pub fn models_dir(&self) -> &Path {
        &self.models_dir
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
        mut on_progress: F,
    ) -> Result<TranscribeStats, MlError>
    where
        F: FnMut(ProgressUpdate),
    {
        let t_total = Instant::now();
        let sys_path = find_track(recording_dir, "sys").or_else(|| find_track(recording_dir, "source"));
        let mic_path = find_track(recording_dir, "mic");
        if sys_path.is_none() && mic_path.is_none() {
            return Err(MlError::NoAudio(recording_dir.display().to_string()));
        }

        let need_diar = !opts.skip_diarization && sys_path.is_some();
        self.ensure_ready(&opts.preset, need_diar)?;

        // 1. Загрузка моделей (кэшируются в памяти между задачами и дорожками)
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
            .map(|a| a.preset() != opts.preset)
            .unwrap_or(true);
        if reload_asr {
            self.asr = Some(AsrEngine::load(&self.models_dir, &opts.preset, &opts.language)?);
        }
        if need_diar && self.diar.is_none() {
            self.diar = Some(Diarizer::load(&self.models_dir)?);
        }
        let load_s = t_load.elapsed().as_secs_f64();

        // 2. Декодирование аудиодорожек в чистом Rust (без ffmpeg)
        on_progress(ProgressUpdate {
            stage: "decode".into(),
            percent: 8,
            message: "Декодирую аудиодорожки…".into(),
            text_ready: false,
        });
        let t_dec = Instant::now();
        let sys_pcm = match sys_path {
            Some(ref p) => decode_to_mono_16k(p)?,
            None => Vec::new(),
        };
        let mic_pcm = match mic_path {
            Some(ref p) => decode_to_mono_16k(p)?,
            None => Vec::new(),
        };
        let decode_s = t_dec.elapsed().as_secs_f64();
        let audio_duration_s =
            sys_pcm.len().max(mic_pcm.len()) as f64 / TARGET_SAMPLE_RATE as f64;

        // 3. Фаза 1 — Распознавание обеих дорожек одной загруженной моделью
        let t_asr = Instant::now();
        let asr = self.asr.as_ref().unwrap();
        let sys_segs = if !sys_pcm.is_empty() {
            asr.transcribe_pcm(&sys_pcm, "sys", opts.hotwords.as_deref(), |done, total| {
                let pct = 10 + ((done as f64 / total.max(1) as f64) * 35.0) as u8;
                on_progress(ProgressUpdate {
                    stage: "asr".into(),
                    percent: pct,
                    message: format!("Распознаю речь собеседников ({done}/{total})…"),
                    text_ready: false,
                });
            })
        } else {
            Vec::new()
        };

        let raw_mic_segs = if !mic_pcm.is_empty() {
            asr.transcribe_pcm(&mic_pcm, "mic", opts.hotwords.as_deref(), |done, total| {
                let pct = 45 + ((done as f64 / total.max(1) as f64) * 15.0) as u8;
                on_progress(ProgressUpdate {
                    stage: "asr".into(),
                    percent: pct,
                    message: format!("Распознаю вашу дорожку ({done}/{total})…"),
                    text_ready: false,
                });
            })
        } else {
            Vec::new()
        };
        let asr_s = t_asr.elapsed().as_secs_f64();

        let (mic_segs, echo_dropped) = if opts.mic_dedupe {
            dedupe_mic_echo(&sys_segs, raw_mic_segs)
        } else {
            (raw_mic_segs, 0)
        };

        // Публикуем фазу «текст готов» сразу, пока идёт диаризация!
        if need_diar {
            let mut text_first = Vec::new();
            for s in &sys_segs {
                text_first.push(AttributedSegment {
                    seg: Segment {
                        start: s.start,
                        end: s.end,
                        speaker: "Собеседник".into(),
                        text: s.text.clone(),
                        uncertain: s.avg_confidence < 0.55,
                        overlap: false,
                        track: Some("sys".into()),
                    },
                    words: s.words.clone(),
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
            on_progress(ProgressUpdate {
                stage: "diarize".into(),
                percent: 62,
                message: "Текст готов — разделяю спикеров и узнаю голоса…".into(),
                text_ready: true,
            });
        }

        // 4. Фаза 2 — Диаризация и узнавание голосов
        let t_diar = Instant::now();
        let diar_res = if need_diar {
            let diar = self.diar.as_ref().unwrap();
            Some(diar.diarize(
                &sys_pcm,
                voices_dir,
                opts.voice_threshold,
                |done, total| {
                    let pct = 62 + ((done as f64 / total.max(1) as f64) * 35.0) as u8;
                    on_progress(ProgressUpdate {
                        stage: "diarize".into(),
                        percent: pct.min(97),
                        message: format!("Определяю голоса спикеров ({done}/{total})…"),
                        text_ready: false,
                    });
                },
            )?)
        } else {
            None
        };
        let diar_s = t_diar.elapsed().as_secs_f64();

        // 5. Итоговое сведение и запись
        let mut final_items = Vec::with_capacity(sys_segs.len() + mic_segs.len());
        for s in sys_segs {
            let speaker = match &diar_res {
                Some(dr) => assign_speaker_to_segment(&s, dr),
                None => "Собеседник".into(),
            };
            final_items.push(AttributedSegment {
                seg: Segment {
                    start: s.start,
                    end: s.end,
                    speaker,
                    text: s.text,
                    uncertain: s.avg_confidence < 0.55,
                    overlap: false,
                    track: Some("sys".into()),
                },
                words: s.words,
            });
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
