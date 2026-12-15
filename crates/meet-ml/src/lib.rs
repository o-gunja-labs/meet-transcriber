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
use crate::diarize::{
    assign_speaker_for_span, assign_speaker_to_segment, extract_voice_embeddings_batch,
    split_embeddings_two_means, DiarError, Diarizer,
};
use crate::models::{
    download_model, list_models, DownloadProgress, ModelError, ModelStatus, MODEL_GIGAAM_V4,
    MODEL_PYANNOTE_SEG, MODEL_SILERO_VAD, MODEL_WESPEAKER_R34, MODEL_WHISPER_TURBO,
};
use crate::post::{dedupe_mic_echo, interleave_and_merge, write_transcript_outputs, AttributedSegment};
use meet_core::paths::write_atomic;
use meet_core::{Segment, Transcript};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Instant;
use thiserror::Error;
use unicode_normalization::UnicodeNormalization;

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

    /// Переразделить спикеров и переузнать голоса без повторного запуска ASR.
    pub fn rediarize_recording<F>(
        &mut self,
        recording_dir: &Path,
        voices_dir: &Path,
        voice_threshold: f32,
        mut on_progress: F,
    ) -> Result<TranscribeStats, MlError>
    where
        F: FnMut(ProgressUpdate),
    {
        let t_total = Instant::now();
        let tr_path = recording_dir.join("transcript.json");
        let raw_tr = std::fs::read_to_string(&tr_path)?;
        let mut tr: Transcript = serde_json::from_str(&raw_tr)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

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
            self.diar = Some(Diarizer::load(&self.models_dir)?);
        }
        let load_s = t_load.elapsed().as_secs_f64();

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

        // Сохраняем бэкап для Undo
        write_atomic(&recording_dir.join("transcript.json.bak"), raw_tr.as_bytes())?;

        for seg in &mut tr.segments {
            if seg.track.as_deref() == Some("mic") {
                continue;
            }
            seg.speaker = assign_speaker_for_span(seg.start, seg.end, &diar_res);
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
}

/// Разделить реплики одного спикера на двух (`<имя> (А)` и `<имя> (Б)`) с использованием
/// 2-means по 256-dim WeSpeaker-эмбеддингам сегментов (или хронологически при нехватке аудио).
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

    // Пробуем извлечь WeSpeaker-эмбеддинги по сегментам аудио за одну загрузку ONNX-модели
    let mut seg_embs: Vec<(usize, Vec<f32>)> = Vec::new();
    if let Some(audio_path) = find_track(recording_dir, "sys")
        .or_else(|| find_track(recording_dir, "source"))
        .or_else(|| find_track(recording_dir, "mic"))
    {
        if models::model_path(models_dir, MODEL_WESPEAKER_R34).is_ok() {
            if let Ok(pcm) = decode_to_mono_16k(&audio_path) {
                let mut chunks: Vec<(usize, &[f32])> = Vec::new();
                for &idx in &target_indices {
                    let s = &tr.segments[idx];
                    let i0 = ((s.start * TARGET_SAMPLE_RATE as f64).floor() as usize).min(pcm.len());
                    let i1 = ((s.end * TARGET_SAMPLE_RATE as f64).ceil() as usize).min(pcm.len());
                    if i1 > i0 + 9600 {
                        chunks.push((idx, &pcm[i0..i1]));
                    }
                }
                if chunks.len() >= 2 {
                    if let Ok(embs) = extract_voice_embeddings_batch(models_dir, &chunks) {
                        seg_embs = embs;
                    }
                }
            }
        }
    }

    let mut groups: HashMap<usize, u8> = if seg_embs.len() >= 2 {
        split_embeddings_two_means(&seg_embs)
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

fn find_track(dir: &Path, stem: &str) -> Option<PathBuf> {
    for ext in AUDIO_EXTS {
        let p = dir.join(format!("{stem}.{ext}"));
        if p.is_file() {
            return Some(p);
        }
    }
    None
}
