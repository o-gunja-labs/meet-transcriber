//! Распознавание речи (Silero VAD v5 + GigaAM-v4 / Whisper через sherpa-onnx)
//! с пословными таймкодами, SentencePiece DP-токенизатором hotwords, умной нарезкой
//! длинных фрагментов и фильтром галлюцинаций.

use crate::audio::TARGET_SAMPLE_RATE;
use crate::models::{
    logical_cores, model_path, perf_cores, preset_model_id, ModelError, MODEL_GIGAAM_V3,
    MODEL_GIGAAM_V3_CTC, MODEL_GIGAAM_V4, MODEL_GIGAAM_V4_CTC, MODEL_PARAKEET_TDT_V3,
    MODEL_SILERO_VAD, MODEL_WHISPER_LARGE_V3, MODEL_WHISPER_MEDIUM, MODEL_WHISPER_TURBO,
    MODEL_WHISPER_TURBO_RU,
};
use meet_core::WordTiming;
use sherpa_onnx::{
    OfflineModelConfig, OfflineNemoEncDecCtcModelConfig, OfflineRecognizer,
    OfflineRecognizerConfig, OfflineTransducerModelConfig, OfflineWhisperModelConfig,
    SileroVadModelConfig, VadModelConfig, VoiceActivityDetector,
};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use thiserror::Error;
use uuid::Uuid;

const SEGMENT_GAP_S: f64 = 1.5;
const VAD_PAD_S: f64 = 0.30;
const RNNT_PREFIX_SILENCE_S: f64 = 0.15;
const RNNT_PREFIX_SILENCE_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize * 15) / 100; // 0.15 s
const RNNT_TAIL_SILENCE_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize * 4) / 10; // 0.4 s
const FRAME_RMS_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize * 2) / 100; // 20 ms
const MIN_PAUSE_FRAMES: usize = 7; // 140 ms (длиннее смычки взрывных согласных п/т/к)
const HOTWORDS_SCORE_DEFAULT: f32 = 0.85;
const HOTWORDS_MAX_ACTIVE_PATHS: i32 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModelFamily {
    GigaAm,
    Parakeet,
    Whisper,
}

#[derive(Debug, Clone, Copy)]
struct ChunkProfile {
    max_chunk_s: f64,
    target_chunk_s: f64,
    min_chunk_s: f64,
    max_gap_s: f64,
    pad_s: f64,
    overlap_half_s: f64,
}

impl ModelFamily {
    fn chunk_profile(self) -> ChunkProfile {
        match self {
            ModelFamily::GigaAm => ChunkProfile {
                max_chunk_s: 23.5,
                target_chunk_s: 16.0,
                min_chunk_s: 5.0,
                max_gap_s: 2.5,
                pad_s: VAD_PAD_S,
                overlap_half_s: 0.50,
            },
            ModelFamily::Parakeet => ChunkProfile {
                max_chunk_s: 26.0,
                target_chunk_s: 18.0,
                min_chunk_s: 5.0,
                max_gap_s: 2.5,
                pad_s: VAD_PAD_S,
                overlap_half_s: 0.50,
            },
            ModelFamily::Whisper => ChunkProfile {
                max_chunk_s: 28.5,
                target_chunk_s: 22.0,
                min_chunk_s: 6.0,
                max_gap_s: 3.0,
                pad_s: 0.35,
                overlap_half_s: 0.60,
            },
        }
    }
}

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
    #[error("Распознавание отменено")]
    Cancelled,
}

pub type SpeechSpans = Vec<(f64, f64)>;
pub type TrackVadInput<'a> = (&'a str, &'a [f32], SpeechSpans);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodingMode {
    /// Быстрый проход greedy + автоматическая перепроверка сложных/неуверенных чанков через modified_beam_search.
    Hybrid,
    /// Максимальная точность: modified_beam_search на всех чанках (для GigaAM RNN-T).
    Beam,
    /// Максимальная скорость: только greedy_search (~130× RT).
    Fast,
}

impl DecodingMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "beam" | "accurate" | "quality" => DecodingMode::Beam,
            "fast" | "greedy" => DecodingMode::Fast,
            _ => DecodingMode::Hybrid,
        }
    }
}

pub struct TrackAsrInput<'a> {
    pub track: &'a str,
    pub pcm: &'a [f32],
    pub spans: SpeechSpans,
    pub speaker_boundaries: &'a [f64],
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

struct CachedRecognizer {
    recognizer: OfflineRecognizer,
    hotwords_hash: u64,
    hotwords_temp_file: Option<PathBuf>,
}

impl Drop for CachedRecognizer {
    fn drop(&mut self) {
        if let Some(ref p) = self.hotwords_temp_file {
            let _ = fs::remove_file(p);
        }
    }
}

pub struct AsrEngine {
    models_dir: PathBuf,
    preset: String,
    language: String,
    provider: String,
    family: ModelFamily,
    is_whisper: bool,
    supports_hotwords: bool,
    tokens_vocab: HashMap<String, usize>,
    model_threads_override: Option<i32>,
    vad: VoiceActivityDetector,
    mic_vad: Mutex<Option<VoiceActivityDetector>>,
    greedy_recognizer: OfflineRecognizer,
    beam_cache: Mutex<Option<CachedRecognizer>>,
}

impl AsrEngine {
    pub fn load(models_dir: &Path, preset: &str, language: &str) -> Result<Self, AsrError> {
        Self::load_with_provider(models_dir, preset, language, "cpu")
    }

    pub fn load_with_provider(
        models_dir: &Path,
        preset: &str,
        language: &str,
        provider: &str,
    ) -> Result<Self, AsrError> {
        Self::load_with_options(models_dir, preset, language, provider, None, None)
    }

    /// Быстрый загрузчик для живой расшифровки в HUD: выделяет 2–4 потока ONNX на одиночный чанк
    /// (вместо 1 потока для параллельного батча), ускоряя живой отклик в ~2×.
    pub fn load_live(models_dir: &Path, preset: &str, language: &str) -> Result<Self, AsrError> {
        let threads = perf_cores().clamp(2, 4);
        Self::load_with_options(models_dir, preset, language, "cpu", None, Some(threads))
    }

    /// Загрузить ASR-движок сразу с начальными `hotwords` (исключает двойную загрузку 248 МБ ONNX
    /// при холодном старте) и опциональным переопределением числа потоков модели.
    pub fn load_with_options(
        models_dir: &Path,
        preset: &str,
        language: &str,
        provider: &str,
        initial_hotwords: Option<&str>,
        model_threads_override: Option<i32>,
    ) -> Result<Self, AsrError> {
        let vad_file = model_path(models_dir, MODEL_SILERO_VAD)?;

        let vad = create_silero_vad(&vad_file)?;

        let model_id = preset_model_id(preset);
        let family = match model_id {
            MODEL_WHISPER_TURBO_RU
            | MODEL_WHISPER_TURBO
            | MODEL_WHISPER_LARGE_V3
            | MODEL_WHISPER_MEDIUM => ModelFamily::Whisper,
            MODEL_PARAKEET_TDT_V3 => ModelFamily::Parakeet,
            _ => ModelFamily::GigaAm,
        };
        let is_whisper = family == ModelFamily::Whisper;
        // Контекстный boosting (modified_beam_search + hotwords) поддерживается для GigaAM RNN-T
        let supports_hotwords = matches!(model_id, MODEL_GIGAAM_V4 | MODEL_GIGAAM_V3);
        let tokens_vocab = if supports_hotwords {
            let enc = model_path(models_dir, model_id)?;
            let dir = enc.parent().unwrap();
            load_tokens_vocab(&dir.join("tokens.txt")).unwrap_or_default()
        } else {
            HashMap::new()
        };

        let _ = initial_hotwords;
        let requested = normalize_provider(provider);
        let (greedy_recognizer, active_provider) = if requested != "cpu" {
            match build_recognizer(
                models_dir,
                preset,
                language,
                &requested,
                None,
                false,
                model_threads_override,
            ) {
                Ok(rec) => (rec, requested),
                Err(_) => (
                    build_recognizer(
                        models_dir,
                        preset,
                        language,
                        "cpu",
                        None,
                        false,
                        model_threads_override,
                    )?,
                    "cpu".to_string(),
                ),
            }
        } else {
            (
                build_recognizer(
                    models_dir,
                    preset,
                    language,
                    "cpu",
                    None,
                    false,
                    model_threads_override,
                )?,
                "cpu".to_string(),
            )
        };

        Ok(Self {
            models_dir: models_dir.to_path_buf(),
            preset: preset.to_string(),
            language: language.to_string(),
            provider: active_provider,
            family,
            is_whisper,
            supports_hotwords,
            tokens_vocab,
            model_threads_override,
            vad,
            mic_vad: Mutex::new(None),
            greedy_recognizer,
            beam_cache: Mutex::new(None),
        })
    }

    pub fn preset(&self) -> &str {
        &self.preset
    }

    pub fn language(&self) -> &str {
        &self.language
    }

    pub fn provider(&self) -> &str {
        &self.provider
    }

    /// Выделить интервалы речи с помощью Silero VAD v5 (используется и для ASR, и для VAD-компактизации диаризации).
    pub fn detect_speech_spans(&self, pcm: &[f32]) -> SpeechSpans {
        if pcm.is_empty() {
            return Vec::new();
        }
        run_vad_with(&self.vad, pcm)
    }

    /// Параллельно прогнать Silero VAD на двух дорожках (`sys` и `mic`), сокращая латентность вдвое.
    pub fn detect_speech_spans_pair(
        &self,
        sys_pcm: &[f32],
        mic_pcm: &[f32],
    ) -> (SpeechSpans, SpeechSpans) {
        if sys_pcm.is_empty() && mic_pcm.is_empty() {
            return (Vec::new(), Vec::new());
        }
        if sys_pcm.is_empty() {
            return (Vec::new(), self.detect_speech_spans(mic_pcm));
        }
        if mic_pcm.is_empty() {
            return (self.detect_speech_spans(sys_pcm), Vec::new());
        }
        // Кэшируем второй экземпляр Silero VAD для `mic` (весит 2 МБ),
        // чтобы не загружать его с диска заново на каждой 2-дорожечной встрече.
        let mut mic_vad_guard = self.mic_vad.lock().unwrap();
        if mic_vad_guard.is_none() {
            if let Ok(vad_file) = model_path(&self.models_dir, MODEL_SILERO_VAD) {
                if let Ok(v) = create_silero_vad(&vad_file) {
                    *mic_vad_guard = Some(v);
                }
            }
        }
        if let Some(ref mic_vad) = *mic_vad_guard {
            return std::thread::scope(|s| {
                let mic_handle = s.spawn(|| run_vad_with(mic_vad, mic_pcm));
                let sys_spans = run_vad_with(&self.vad, sys_pcm);
                let mic_spans = mic_handle.join().unwrap_or_default();
                (sys_spans, mic_spans)
            });
        }
        (
            self.detect_speech_spans(sys_pcm),
            self.detect_speech_spans(mic_pcm),
        )
    }

    /// Распознать одну 16 кГц моно дорожку с прогрессом `(done_chunks, total_chunks)`.
    pub fn transcribe_pcm<F>(
        &self,
        pcm: &[f32],
        track: &str,
        hotwords: Option<&str>,
        on_progress: F,
    ) -> Vec<RawSegment>
    where
        F: FnMut(usize, usize),
    {
        self.transcribe_pcm_cancellable(pcm, track, hotwords, None, on_progress)
            .unwrap_or_default()
    }

    /// Распознать одну 16 кГц моно дорожку с поддержкой флага отмены.
    pub fn transcribe_pcm_cancellable<F>(
        &self,
        pcm: &[f32],
        track: &str,
        hotwords: Option<&str>,
        cancel: Option<&AtomicBool>,
        on_progress: F,
    ) -> Result<Vec<RawSegment>, AsrError>
    where
        F: FnMut(usize, usize),
    {
        if is_cancelled(cancel) {
            return Err(AsrError::Cancelled);
        }
        if pcm.is_empty() {
            return Ok(Vec::new());
        }
        let conditioned = condition_audio_for_asr(pcm);
        let spans = self.run_vad(&conditioned);
        if is_cancelled(cancel) {
            return Err(AsrError::Cancelled);
        }
        let mut by_track = self.transcribe_tracks_with_vad_cancellable(
            &[(track, conditioned.as_slice(), spans)],
            hotwords,
            cancel,
            on_progress,
        )?;
        Ok(by_track.remove(track).unwrap_or_default())
    }

    /// Распознать несколько дорожек (`sys` + `mic`) в единой LPT-очереди (длинные чанки первыми)
    /// с параллельным work-stealing декодированием (`batch=1`, без паддинга) и без повторного VAD.
    pub fn transcribe_tracks_with_vad_cancellable<F>(
        &self,
        tracks: &[TrackVadInput<'_>],
        hotwords: Option<&str>,
        cancel: Option<&AtomicBool>,
        on_progress: F,
    ) -> Result<HashMap<String, Vec<RawSegment>>, AsrError>
    where
        F: FnMut(usize, usize),
    {
        let mode = if hotwords.is_some_and(|s| !s.trim().is_empty()) {
            DecodingMode::Hybrid
        } else {
            DecodingMode::Fast
        };
        let inputs: Vec<TrackAsrInput<'_>> = tracks
            .iter()
            .map(|(name, pcm, spans)| TrackAsrInput {
                track: name,
                pcm,
                spans: spans.clone(),
                speaker_boundaries: &[],
            })
            .collect();
        self.transcribe_tracks_with_options(&inputs, hotwords, mode, cancel, on_progress)
    }

    /// Расширенное распознавание нескольких дорожек с поддержкой Speaker-Aware DP-нарезки
    /// и режимов декодирования `Hybrid` (быстрый greedy + перепроверка сложных чанков в beam search),
    /// `Beam` (максимальная точность) и `Fast` (только greedy).
    pub fn transcribe_tracks_with_options<F>(
        &self,
        tracks: &[TrackAsrInput<'_>],
        hotwords: Option<&str>,
        decoding_mode: DecodingMode,
        cancel: Option<&AtomicBool>,
        mut on_progress: F,
    ) -> Result<HashMap<String, Vec<RawSegment>>, AsrError>
    where
        F: FnMut(usize, usize),
    {
        if is_cancelled(cancel) {
            return Err(AsrError::Cancelled);
        }

        let tokenized_hw = if self.supports_hotwords {
            hotwords
                .map(|raw| tokenize_hotwords(raw, &self.tokens_vocab))
                .filter(|lines| !lines.is_empty())
                .map(|lines| lines.join("\n"))
        } else {
            None
        };

        let profile = self.family.chunk_profile();
        let mut items: Vec<(String, usize, VadChunk<'_>)> = Vec::new();
        for inp in tracks {
            if inp.pcm.is_empty() || inp.spans.is_empty() {
                continue;
            }
            let track_chunks = build_smart_chunks_with_speakers(
                inp.spans.clone(),
                inp.pcm,
                profile,
                inp.speaker_boundaries,
            );
            for (local_idx, chunk) in track_chunks.into_iter().enumerate() {
                items.push((inp.track.to_string(), local_idx, chunk));
            }
        }
        let total = items.len();
        if total == 0 {
            return Ok(HashMap::new());
        }

        let greedy_workers = self.worker_count(false, total);
        let beam_workers = self.worker_count(true, total);
        let effective_mode = if !self.supports_hotwords {
            DecodingMode::Fast
        } else if decoding_mode == DecodingMode::Hybrid && total <= 6 {
            // Короткая встреча: сразу декодируем всё в beam search (~1–2 с)
            DecodingMode::Beam
        } else {
            decoding_mode
        };

        let mut results_per_item: Vec<Option<DecodedChunk>> = (0..total).map(|_| None).collect();

        match effective_mode {
            DecodingMode::Fast => {
                let all_indices: Vec<usize> = (0..total).collect();
                decode_chunk_indices(
                    &self.greedy_recognizer,
                    &items,
                    &all_indices,
                    self.is_whisper,
                    greedy_workers,
                    cancel,
                    &mut results_per_item,
                    &mut on_progress,
                )?;
            }
            DecodingMode::Beam => {
                self.ensure_beam_recognizer(tokenized_hw.as_deref());
                let beam_guard = self.beam_cache.lock().unwrap();
                let recognizer = beam_guard
                    .as_ref()
                    .map(|c| &c.recognizer)
                    .unwrap_or(&self.greedy_recognizer);
                let all_indices: Vec<usize> = (0..total).collect();
                decode_chunk_indices(
                    recognizer,
                    &items,
                    &all_indices,
                    self.is_whisper,
                    beam_workers,
                    cancel,
                    &mut results_per_item,
                    &mut on_progress,
                )?;
            }
            DecodingMode::Hybrid => {
                // Проход 1: быстрый greedy_search на всех чанках (честно заполняет avg_conf)
                let all_indices: Vec<usize> = (0..total).collect();
                decode_chunk_indices(
                    &self.greedy_recognizer,
                    &items,
                    &all_indices,
                    self.is_whisper,
                    greedy_workers,
                    cancel,
                    &mut results_per_item,
                    |done, tot| on_progress((done * 75) / tot.max(1), 100),
                )?;

                // Отбираем сложные / неуверенные чанки для перепроверки через modified_beam_search
                let retry_indices = select_hybrid_beam_candidates(
                    &items,
                    &results_per_item,
                    tokenized_hw.is_some(),
                );
                if !retry_indices.is_empty() && !is_cancelled(cancel) {
                    self.ensure_beam_recognizer(tokenized_hw.as_deref());
                    let beam_guard = self.beam_cache.lock().unwrap();
                    if let Some(ref cached) = *beam_guard {
                        let mut beam_results: Vec<Option<DecodedChunk>> =
                            (0..total).map(|_| None).collect();
                        let w = self.worker_count(true, retry_indices.len());
                        decode_chunk_indices(
                            &cached.recognizer,
                            &items,
                            &retry_indices,
                            self.is_whisper,
                            w,
                            cancel,
                            &mut beam_results,
                            |done, tot| on_progress(75 + (done * 25) / tot.max(1), 100),
                        )?;
                        for idx in retry_indices {
                            if let Some(better) = beam_results[idx].take() {
                                results_per_item[idx] = Some(better);
                            }
                        }
                    }
                }
                on_progress(100, 100);
            }
        }

        // Собираем декодированные чанки по дорожкам в строгом хронологическом порядке,
        // сшивая перекрытия по словам (text-aware overlap stitching), а затем деля на реплики.
        let mut by_track_chunks: HashMap<String, Vec<DecodedChunk>> = HashMap::new();
        for ((track, _, _), decoded_opt) in items.into_iter().zip(results_per_item) {
            if let Some(decoded) = decoded_opt {
                by_track_chunks.entry(track).or_default().push(decoded);
            }
        }
        let mut out_by_track: HashMap<String, Vec<RawSegment>> = HashMap::new();
        for (track, chunks_dec) in by_track_chunks {
            let segs = stitch_and_split_track(&track, chunks_dec);
            out_by_track.insert(track, segs);
        }
        Ok(out_by_track)
    }

    fn worker_count(&self, is_beam: bool, total: usize) -> usize {
        let default_workers = if self.is_whisper {
            if self.provider == "cpu" && perf_cores() >= 6 {
                2
            } else {
                1
            }
        } else if self.provider == "cuda" {
            2
        } else if is_beam {
            let cap = ((logical_cores() as usize) * 3 / 4).clamp(2, 8);
            cap.min((perf_cores() as usize).max(4))
        } else {
            (perf_cores() as usize).clamp(2, 10)
        };
        let env_workers = std::env::var("MEET_ASR_WORKERS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&w| (1..=16).contains(&w));
        env_workers.unwrap_or(default_workers).min(total.max(1))
    }

    fn ensure_beam_recognizer(&self, tokenized: Option<&str>) {
        if !self.supports_hotwords {
            return;
        }
        let desired_hash = match tokenized {
            Some(s) if !s.is_empty() => fnv1a_64(s.as_bytes()).max(1),
            _ => 0,
        };

        let mut guard = self.beam_cache.lock().unwrap();
        if guard.as_ref().is_some_and(|c| c.hotwords_hash == desired_hash) {
            return;
        }

        let tmp_path = if desired_hash != 0 {
            let content = tokenized.unwrap();
            let p = std::env::temp_dir().join(format!(
                "meet-hotwords-{}-{desired_hash:016x}.txt",
                Uuid::new_v4().simple()
            ));
            if fs::write(&p, content).is_err() {
                return;
            }
            Some(p)
        } else {
            None
        };

        match build_recognizer(
            &self.models_dir,
            &self.preset,
            &self.language,
            &self.provider,
            tmp_path.as_deref(),
            true,
            self.model_threads_override,
        ) {
            Ok(rec) => {
                *guard = Some(CachedRecognizer {
                    recognizer: rec,
                    hotwords_hash: desired_hash,
                    hotwords_temp_file: tmp_path,
                });
            }
            Err(_) => {
                if let Some(p) = tmp_path {
                    let _ = fs::remove_file(p);
                }
            }
        }
    }

    fn run_vad(&self, samples: &[f32]) -> Vec<(f64, f64)> {
        run_vad_with(&self.vad, samples)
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
    /// Быстрое распознавание уже выделенного потоковым Silero VAD речевого сегмента
    /// в Live HUD (без повторного прогона VAD и без лишних аллокаций).
    pub fn transcribe_live_utterance(
        &self,
        pcm_16k: &[f32],
        start_s: f64,
        track: &str,
    ) -> Vec<RawSegment> {
        if pcm_16k.len() < 2400 {
            return Vec::new();
        }
        let conditioned = condition_audio_for_asr(pcm_16k);
        let end_s = start_s + conditioned.len() as f64 / TARGET_SAMPLE_RATE as f64;
        let chunk = VadChunk {
            start: start_s,
            end: end_s,
            samples: &conditioned,
            keep_from: None,
            keep_until: None,
        };
        let mut padded_buf = Vec::new();
        let Some(dec) =
            decode_chunk_raw(&self.greedy_recognizer, &chunk, self.is_whisper, &mut padded_buf)
        else {
            return Vec::new();
        };
        split_into_utterances(dec.words, &dec.text, dec.start, dec.end, track, dec.avg_conf)
    }
}

/// Создать потоковый Silero VAD v5 для живой расшифровки в HUD (отклик 1.5–2.5 с, лимит 8 с).
/// `min_silence_duration = 0.65` не разрывает предложение на коротких вдохах, сохраняя цельные реплики
/// как для читаемости ленты, так и для точного узнавания голоса WeSpeaker.
pub fn create_live_vad(models_dir: &Path) -> Result<VoiceActivityDetector, AsrError> {
    let vad_file = model_path(models_dir, MODEL_SILERO_VAD)?;
    let vad_cfg = VadModelConfig {
        silero_vad: SileroVadModelConfig {
            model: Some(vad_file.to_string_lossy().into_owned()),
            threshold: 0.38,
            min_silence_duration: 0.65,
            min_speech_duration: 0.22,
            window_size: 512,
            max_speech_duration: 8.0,
        },
        sample_rate: TARGET_SAMPLE_RATE as i32,
        num_threads: 1,
        provider: Some("cpu".to_string()),
        ..Default::default()
    };
    VoiceActivityDetector::create(&vad_cfg, 30.0)
        .ok_or_else(|| AsrError::Init("Silero Live VAD".into()))
}

/// Потоковый детектор реплик на базе Silero VAD v5 для Live HUD.
/// Накапливает произвольные порции 16 кГц PCM, подаёт их в Silero VAD окнами по 512 сэмплов (32 мс)
/// и выдаёт чистые речевые реплики `(samples, start_s)` сразу по окончании паузы (~0.42 с).
pub struct LiveVadStream {
    vad: VoiceActivityDetector,
    pending: Vec<f32>,
    base_sample: u64,
    fed_samples: u64,
    initialized: bool,
}

impl LiveVadStream {
    pub fn new(models_dir: &Path) -> Result<Self, AsrError> {
        let vad = create_live_vad(models_dir)?;
        Ok(Self {
            vad,
            pending: Vec::with_capacity(4096),
            base_sample: 0,
            fed_samples: 0,
            initialized: false,
        })
    }

    pub fn push(&mut self, chunk: &[f32], chunk_start_sample: u64) {
        if chunk.is_empty() {
            return;
        }
        if !self.initialized {
            self.base_sample = chunk_start_sample;
            self.fed_samples = 0;
            self.initialized = true;
        } else {
            let expected = self.base_sample + self.fed_samples + self.pending.len() as u64;
            if chunk_start_sample > expected {
                // Кольцевой буфер успел перезаписать старые сэмплы — сбрасываем VAD на новую позицию
                self.vad.reset();
                self.pending.clear();
                self.base_sample = chunk_start_sample;
                self.fed_samples = 0;
            }
        }
        self.pending.extend_from_slice(chunk);
        const WIN: usize = 512;
        let full = (self.pending.len() / WIN) * WIN;
        if full > 0 {
            for frame in self.pending[..full].as_chunks::<WIN>().0 {
                self.vad.accept_waveform(frame);
            }
            self.pending.drain(..full);
            self.fed_samples += full as u64;
        }
    }

    pub fn pop_utterance(&mut self) -> Option<(Vec<f32>, f64)> {
        while !self.vad.is_empty() {
            let item = self.vad.front().map(|seg| {
                let start_sample = self.base_sample + seg.start().max(0) as u64;
                let start_s = start_sample as f64 / TARGET_SAMPLE_RATE as f64;
                (seg.samples().to_vec(), start_s)
            });
            self.vad.pop();
            if let Some(pair) = item {
                if !pair.0.is_empty() {
                    return Some(pair);
                }
            }
        }
        None
    }
}

fn create_silero_vad(vad_file: &Path) -> Result<VoiceActivityDetector, AsrError> {
    let vad_cfg = VadModelConfig {
        silero_vad: SileroVadModelConfig {
            model: Some(vad_file.to_string_lossy().into_owned()),
            // Более бережный порог 0.32 лучше ловит тихие начала/окончания слов и тихих спикеров
            // (низкочастотный гул уже убран HPF 70 Гц в `condition_audio_for_asr`).
            threshold: 0.32,
            min_silence_duration: 0.30,
            min_speech_duration: 0.12,
            window_size: 512,
            // Даём длинным монологам целиком доходить до умного DP-сплиттера по медианным паузам,
            // чтобы Silero никогда слепо не резал слово на 20-й секунде.
            max_speech_duration: 60.0,
        },
        sample_rate: TARGET_SAMPLE_RATE as i32,
        // 1 поток на Silero VAD критически важен: 21 000 вызовов по 32 мс без пробуждения пула потоков
        // работают в разы быстрее на любой ОС (macOS, Windows, Linux).
        num_threads: 1,
        provider: Some("cpu".to_string()),
        ..Default::default()
    };
    VoiceActivityDetector::create(&vad_cfg, 90.0)
        .ok_or_else(|| AsrError::Init("Silero VAD".into()))
}

fn run_vad_with(vad: &VoiceActivityDetector, samples: &[f32]) -> Vec<(f64, f64)> {
    vad.reset();
    let win = 512usize;
    let mut i = 0;
    let mut out = Vec::new();
    while i + win <= samples.len() {
        vad.accept_waveform(&samples[i..i + win]);
        while !vad.is_empty() {
            if let Some(seg) = vad.front() {
                let s = seg.start() as f64 / TARGET_SAMPLE_RATE as f64;
                let e = s + seg.n() as f64 / TARGET_SAMPLE_RATE as f64;
                out.push((s, e));
            }
            vad.pop();
        }
        i += win;
    }
    if i < samples.len() {
        let mut tail = vec![0.0f32; win];
        let rem = samples.len() - i;
        tail[..rem].copy_from_slice(&samples[i..]);
        vad.accept_waveform(&tail);
    }
    vad.flush();
    while !vad.is_empty() {
        if let Some(seg) = vad.front() {
            let s = seg.start() as f64 / TARGET_SAMPLE_RATE as f64;
            let e = s + seg.n() as f64 / TARGET_SAMPLE_RATE as f64;
            out.push((s, e));
        }
        vad.pop();
    }
    out
}

/// Мягкий лимитер: линеен до `0.90`, плавно сжимает пики в `(0.90, 1.0)` без жёсткого клиппинга.
#[inline]
fn soft_limit(x: f32) -> f32 {
    let ax = x.abs();
    if ax <= 0.90 {
        x
    } else {
        x.signum() * (0.90 + 0.10 * ((ax - 0.90) / 0.10).tanh())
    }
}

/// Подготовка 16 кГц моно PCM для VAD и ASR:
/// 1) 1st-order High-Pass ~70 Гц (снимает DC-смещение, гул 50/60 Гц, задувание в микрофон);
/// 2) мягкая нормализация по 85-му перцентилю активной речи (подтягивает тихий микрофон/звонок
///    в рабочий диапазон Silero VAD и INT8 ONNX до целевого RMS ~0.09, не усиливая пустой шум).
pub fn condition_audio_for_asr(pcm: &[f32]) -> Vec<f32> {
    if pcm.is_empty() {
        return Vec::new();
    }
    // 1. High-pass фильтр ~70 Гц при Fs = 16000 Гц: alpha = 1 / (1 + 2*pi*70/16000) ≈ 0.9732
    const HP_ALPHA: f32 = 0.9732;
    let mut out = Vec::with_capacity(pcm.len());
    let mut prev_x = 0.0f32;
    let mut prev_y = 0.0f32;
    for &raw in pcm {
        let x = if raw.is_finite() { raw } else { 0.0 };
        let y = HP_ALPHA * (prev_y + x - prev_x);
        prev_x = x;
        prev_y = y;
        out.push(y);
    }

    // 2. Оцениваем шумовой пол (20-й перцентиль) и уровень реальной речи (90-й перцентиль кадров
    //    с SNR >= +10 дБ над шумом) по 100 мс кадрам, чтобы НИКОГДА не усиливать пустой фон/эхо!
    const FRAME_100MS: usize = TARGET_SAMPLE_RATE as usize / 10;
    let mut all_rms: Vec<f32> = Vec::with_capacity(out.len() / FRAME_100MS + 1);
    for frame in out.chunks(FRAME_100MS) {
        if frame.len() < FRAME_100MS / 4 {
            continue;
        }
        let sum_sq: f64 = frame.iter().map(|&s| (s as f64) * (s as f64)).sum();
        let rms = (sum_sq / frame.len() as f64).sqrt() as f32;
        if rms > 1e-5 {
            all_rms.push(rms);
        }
    }
    if all_rms.is_empty() {
        return out;
    }
    all_rms.sort_by(|a, b| a.total_cmp(b));
    let noise_floor = all_rms[(all_rms.len() * 20 / 100).min(all_rms.len() - 1)];
    let speech_floor = (noise_floor * 3.0).max(0.008);
    let speech_rms: Vec<f32> = all_rms
        .iter()
        .copied()
        .filter(|&r| r >= speech_floor)
        .collect();
    if speech_rms.len() < 3 {
        // Нет уверенной речи выше шумового пола — не задираем тишину/фон
        return out;
    }
    let speech_p90 = speech_rms[(speech_rms.len() * 90 / 100).min(speech_rms.len() - 1)];
    // Ограничиваем усиление так, чтобы шумовой пол после нормализации не превышал 0.009
    let max_gain_by_noise = (0.009 / noise_floor.max(1e-5)).clamp(1.0, 4.0);
    if speech_p90 < 0.085 {
        let gain = (0.09 / speech_p90).min(max_gain_by_noise);
        if gain > 1.08 {
            for s in &mut out {
                *s = soft_limit(*s * gain);
            }
        }
    }
    out
}

/// Вычислить мягкий локальный коэффициент усиления для отдельного чанка.
/// Спасает тихого собеседника на групповом созвоне (когда другой участник на той же дорожке громкий),
/// но не усиливает ровный фоновый шум (проверяет контраст `p75 / p15`).
fn compute_chunk_gain(samples: &[f32]) -> f32 {
    const WIN_50MS: usize = TARGET_SAMPLE_RATE as usize / 20; // 800 сэмплов
    if samples.len() < WIN_50MS * 3 {
        return 1.0;
    }
    let mut rms_vals: Vec<f32> = Vec::with_capacity(samples.len() / WIN_50MS + 1);
    for frame in samples.chunks(WIN_50MS) {
        if frame.len() < WIN_50MS / 2 {
            continue;
        }
        let sum_sq: f64 = frame.iter().map(|&s| (s as f64) * (s as f64)).sum();
        rms_vals.push((sum_sq / frame.len() as f64).sqrt() as f32);
    }
    if rms_vals.len() < 3 {
        return 1.0;
    }
    rms_vals.sort_by(|a, b| a.total_cmp(b));
    let p15 = rms_vals[(rms_vals.len() * 15 / 100).min(rms_vals.len() - 1)];
    let p75 = rms_vals[(rms_vals.len() * 75 / 100).min(rms_vals.len() - 1)];
    // Усиливаем только если есть речь (`p75 > 0.006`), она тихая (`< 0.045`), и есть контраст речь/фон
    if p75 > 0.006 && p75 < 0.045 && p75 > p15 * 1.8 {
        let max_by_noise = (0.012 / p15.max(1e-5)).clamp(1.0, 3.0);
        (0.08 / p75).min(max_by_noise)
    } else {
        1.0
    }
}

#[derive(Debug, Clone)]
struct DecodedChunk {
    start: f64,
    end: f64,
    text: String,
    words: Vec<WordTiming>,
    avg_conf: f32,
    keep_from: Option<f64>,
    keep_until: Option<f64>,
}

fn decode_chunk_raw(
    recognizer: &OfflineRecognizer,
    chunk: &VadChunk<'_>,
    is_whisper: bool,
    padded_buf: &mut Vec<f32>,
) -> Option<DecodedChunk> {
    let stream = recognizer.create_stream();
    if is_whisper {
        // В русском языке 1 слово в BPE-токенизаторе Whisper = 3–5 токенов (~10–15 ток/с).
        // Лимит sherpa-onnx по умолчанию (6 ток/с) обрезает русские фразы — расширяем его.
        stream.set_option("max_tokens_per_second", "24");
        stream.set_option("max_context_tokens", "448");
    }
    let chunk_gain = compute_chunk_gain(chunk.samples);
    let prefix_shift_s = if !is_whisper {
        // Добавляем 0.15 с префиксной тишины (чтобы Conformer/RNN-T не съедал первую согласную)
        // и 0.4 с тишины в хвост (чтобы не обрезались финальные слоги и пунктуация).
        padded_buf.clear();
        let total_len =
            RNNT_PREFIX_SILENCE_SAMPLES + chunk.samples.len() + RNNT_TAIL_SILENCE_SAMPLES;
        padded_buf.reserve(total_len);
        padded_buf.resize(RNNT_PREFIX_SILENCE_SAMPLES, 0.0);
        if chunk_gain > 1.08 {
            padded_buf.extend(chunk.samples.iter().map(|&s| soft_limit(s * chunk_gain)));
        } else {
            padded_buf.extend_from_slice(chunk.samples);
        }
        padded_buf.resize(total_len, 0.0);
        stream.accept_waveform(TARGET_SAMPLE_RATE as i32, padded_buf);
        RNNT_PREFIX_SILENCE_S
    } else if chunk_gain > 1.08 {
        padded_buf.clear();
        padded_buf.reserve(chunk.samples.len());
        padded_buf.extend(chunk.samples.iter().map(|&s| soft_limit(s * chunk_gain)));
        stream.accept_waveform(TARGET_SAMPLE_RATE as i32, padded_buf);
        0.0
    } else {
        stream.accept_waveform(TARGET_SAMPLE_RATE as i32, chunk.samples);
        0.0
    };
    recognizer.decode(&stream);

    let res = stream.get_result()?;
    let text = res.text.trim().to_string();
    let has_log_probs = !res.ys_log_probs.is_empty();
    let avg_conf = if !has_log_probs {
        1.0
    } else {
        let mean: f32 = res.ys_log_probs.iter().sum::<f32>() / res.ys_log_probs.len() as f32;
        mean.exp()
    };
    let dur = chunk.end - chunk.start;
    if text.is_empty() || is_hallucination(&text, avg_conf, dur) {
        return None;
    }
    let ts = res.timestamps.as_deref().unwrap_or(&[]);
    let durs = res.durations.as_deref().unwrap_or(&[]);
    let mut words =
        tokens_to_words_with_durations(&res.tokens, ts, durs, chunk.start, chunk.end, prefix_shift_s);
    // Защита от коротких шумовых фантомов (например, «Okay.» / «Да.» на щелчке микрофона):
    // из-за контекстного паддинга ±0.30 с сам чанк длиннее 0.5 с, поэтому измеряем реальную
    // длительность и энергию именно вокруг распознанного слова.
    if text.split_whitespace().count() <= 1 && !chunk.samples.is_empty() {
        let word_span_s = match (words.first(), words.last()) {
            (Some(f), Some(l)) => (l.end - f.start).max(0.0),
            _ => dur,
        };
        if word_span_s < 0.22 || dur < 0.9 {
            let (lo_s, hi_s) = match (words.first(), words.last()) {
                (Some(f), Some(l)) => (
                    (f.start - chunk.start - 0.12).max(0.0),
                    (l.end - chunk.start + 0.12).min(dur),
                ),
                _ => (0.0, dur),
            };
            let sr = TARGET_SAMPLE_RATE as f64;
            let i0 = ((lo_s * sr).floor() as usize).min(chunk.samples.len());
            let i1 = ((hi_s * sr).ceil() as usize).min(chunk.samples.len());
            let slice = if i1 > i0 + 160 {
                &chunk.samples[i0..i1]
            } else {
                chunk.samples
            };
            let energy: f64 = slice.iter().map(|&s| (s as f64) * (s as f64)).sum();
            let rms = (energy / slice.len().max(1) as f64).sqrt();
            if rms < 0.015 || (has_log_probs && avg_conf < 0.55 && word_span_s < 0.22) {
                return None;
            }
        }
    }
    // Защита от вырожденных таймкодов Whisper (когда sherpa-onnx возвращает пустые или нулевые
    // timestamps и весь 20-секундный монолог сжимается в 0.2–0.3 с): распределяем таймкоды
    // слов пропорционально длине текста по реальной длительности чанка.
    let words_span = match (words.first(), words.last()) {
        (Some(f), Some(l)) => l.end - f.start,
        _ => 0.0,
    };
    if is_whisper && dur > 1.2 && (words.is_empty() || (words.len() >= 2 && words_span < dur * 0.12))
    {
        words = interpolate_words_from_text(&text, chunk.start, chunk.end);
    }

    Some(DecodedChunk {
        start: chunk.start,
        end: chunk.end,
        text,
        words,
        avg_conf,
        keep_from: chunk.keep_from,
        keep_until: chunk.keep_until,
    })
}

#[allow(clippy::too_many_arguments)]
fn decode_chunk_indices<F>(
    recognizer: &OfflineRecognizer,
    items: &[(String, usize, VadChunk<'_>)],
    indices: &[usize],
    is_whisper: bool,
    workers: usize,
    cancel: Option<&AtomicBool>,
    out_slots: &mut [Option<DecodedChunk>],
    mut on_tick: F,
) -> Result<(), AsrError>
where
    F: FnMut(usize, usize),
{
    let total = indices.len();
    if total == 0 {
        return Ok(());
    }
    if is_cancelled(cancel) {
        return Err(AsrError::Cancelled);
    }

    // LPT-сортировка: длинные чанки запускаются первыми, исключая хвостовое ожидание на последнем воркере.
    let mut order: Vec<usize> = indices.to_vec();
    order.sort_by(|&a, &b| items[b].2.samples.len().cmp(&items[a].2.samples.len()));

    if workers > 1 && total >= 3 {
        let next_pos = AtomicUsize::new(0);
        let (tx, rx) = std::sync::mpsc::channel::<()>();

        let per_worker: Vec<Vec<(usize, Option<DecodedChunk>)>> = std::thread::scope(|s| {
            let mut handles = Vec::with_capacity(workers);
            for _ in 0..workers {
                let tx_w = tx.clone();
                let next_ref = &next_pos;
                let order_ref = &order;
                handles.push(s.spawn(move || {
                    let mut local = Vec::new();
                    let mut padded_buf = Vec::new();
                    loop {
                        if is_cancelled(cancel) {
                            break;
                        }
                        let pos = next_ref.fetch_add(1, Ordering::Relaxed);
                        if pos >= order_ref.len() {
                            break;
                        }
                        let idx = order_ref[pos];
                        let dec = decode_chunk_raw(
                            recognizer,
                            &items[idx].2,
                            is_whisper,
                            &mut padded_buf,
                        );
                        local.push((idx, dec));
                        let _ = tx_w.send(());
                    }
                    local
                }));
            }
            drop(tx);

            let mut done = 0usize;
            while rx.recv().is_ok() {
                done += 1;
                on_tick(done, total);
            }

            handles
                .into_iter()
                .map(|h| h.join().unwrap_or_default())
                .collect()
        });

        if is_cancelled(cancel) {
            return Err(AsrError::Cancelled);
        }
        for batch in per_worker {
            for (idx, dec) in batch {
                out_slots[idx] = dec;
            }
        }
    } else {
        let mut padded_buf = Vec::new();
        for (done_idx, &idx) in order.iter().enumerate() {
            if is_cancelled(cancel) {
                return Err(AsrError::Cancelled);
            }
            out_slots[idx] =
                decode_chunk_raw(recognizer, &items[idx].2, is_whisper, &mut padded_buf);
            on_tick(done_idx + 1, total);
        }
    }
    Ok(())
}

/// Отобрать самые сложные / неуверенные чанки после быстрого прохода `greedy_search`
/// для точной перепроверки через `modified_beam_search` (с поддержкой `hotwords`).
/// Ограничено 35% чанков (макс. 28), чтобы гибридный режим давал качество почти полного beam
/// при скорости в 2.5–3× выше.
fn select_hybrid_beam_candidates(
    items: &[(String, usize, VadChunk<'_>)],
    results: &[Option<DecodedChunk>],
    has_hotwords: bool,
) -> Vec<usize> {
    if items.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(u8, f32, usize)> = Vec::new();
    for (idx, ((_, _, chunk), dec_opt)) in items.iter().zip(results.iter()).enumerate() {
        let Some(dec) = dec_opt.as_ref() else {
            continue;
        };
        let dur = (chunk.end - chunk.start).max(0.0);
        let word_cnt = dec.text.split_whitespace().count();
        let has_punct = dec.text.contains(['.', '?', '!', '…']);
        let priority = if dec.avg_conf < 0.80 || (dur >= 1.8 && word_cnt <= 1) {
            Some(0u8)
        } else if dur >= 6.0 && !has_punct {
            Some(1u8)
        } else if has_hotwords && dur >= 3.0 && dec.avg_conf < 0.88 {
            Some(2u8)
        } else {
            None
        };
        if let Some(p) = priority {
            scored.push((p, dec.avg_conf, idx));
        }
    }
    if scored.is_empty() {
        return Vec::new();
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let cap = ((items.len() * 35) / 100).clamp(1, 28);
    let mut selected: Vec<usize> = scored.into_iter().take(cap).map(|(_, _, idx)| idx).collect();
    selected.sort_unstable();
    selected
}

/// Пропорционально распределить таймкоды слов по длительности чанка (фолбэк для Whisper
/// без пословных таймкодов в sherpa-onnx).
fn interpolate_words_from_text(text: &str, chunk_start: f64, chunk_end: f64) -> Vec<WordTiming> {
    let raw_words: Vec<&str> = text.split_whitespace().collect();
    if raw_words.is_empty() {
        return Vec::new();
    }
    let dur = (chunk_end - chunk_start).max(0.1);
    // Слегка отступаем от краёв паддинга, если чанк длиннее 1 с
    let edge_pad = if dur > 1.2 { (dur * 0.04).min(0.22) } else { 0.0 };
    let usable_start = chunk_start + edge_pad;
    let usable_dur = (dur - 2.0 * edge_pad).max(0.1);

    let weights: Vec<f64> = raw_words
        .iter()
        .map(|w| {
            let chars = w.chars().count().max(1) as f64;
            let punct_pause = if w.ends_with(['.', '?', '!', '…']) {
                3.0
            } else if w.ends_with([',', ';', ':']) {
                1.5
            } else {
                0.0
            };
            chars + 1.0 + punct_pause
        })
        .collect();
    let total_w: f64 = weights.iter().sum::<f64>().max(1.0);

    let mut out = Vec::with_capacity(raw_words.len());
    let mut cursor = usable_start;
    for (word, w) in raw_words.into_iter().zip(weights) {
        let seg_dur = usable_dur * (w / total_w);
        let w_start = cursor;
        let w_end = (cursor + seg_dur * 0.92).min(chunk_end).max(w_start + 0.04);
        out.push(WordTiming {
            start: w_start,
            end: w_end,
            text: format!(" {word}"),
        });
        cursor += seg_dur;
    }
    out
}

fn norm_overlap_word(w: &str) -> String {
    w.trim()
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase()
        .replace('ё', "е")
}

/// Текстово-временная сшивка двух перекрывающихся списков слов на границе `split_t`.
/// Находит общее якорное слово/биграмму в зоне перекрытия, исключая дубли и потери слов
/// при дрейфе таймкодов RNN-T на ±150–250 мс.
fn stitch_overlapping_words(
    left: Vec<WordTiming>,
    right: Vec<WordTiming>,
    split_t: f64,
) -> Vec<WordTiming> {
    if left.is_empty() {
        return right;
    }
    if right.is_empty() {
        return left;
    }
    let left_tail_start = left
        .iter()
        .position(|w| w.end >= split_t - 0.95)
        .unwrap_or(left.len());
    let right_head_end = right
        .iter()
        .rposition(|w| w.start <= split_t + 0.95)
        .map(|i| i + 1)
        .unwrap_or(0);

    // 1. Пробуем найти совпадение биграммы (2 слова подряд) — самый надёжный якорь
    let mut best_anchor: Option<(usize, usize, f64)> = None;
    if left.len().saturating_sub(left_tail_start) >= 2 && right_head_end >= 2 {
        for ia in left_tail_start..(left.len() - 1) {
            let la0 = norm_overlap_word(&left[ia].text);
            let la1 = norm_overlap_word(&left[ia + 1].text);
            if la0.is_empty() || la1.is_empty() {
                continue;
            }
            for ib in 0..(right_head_end - 1) {
                if norm_overlap_word(&right[ib].text) == la0
                    && norm_overlap_word(&right[ib + 1].text) == la1
                {
                    let dt = (left[ia].start - right[ib].start).abs();
                    if dt <= 0.75
                        && best_anchor.is_none_or(|(_, _, best_dt)| dt < best_dt)
                    {
                        best_anchor = Some((ia, ib, dt));
                    }
                }
            }
        }
    }

    // 2. Если биграмма не нашлась — ищем одиночное якорное слово (длиной >= 3 или близкое по времени)
    if best_anchor.is_none() {
        for (ia, wl) in left.iter().enumerate().skip(left_tail_start) {
            let nl = norm_overlap_word(&wl.text);
            if nl.is_empty() {
                continue;
            }
            let min_len_ok = nl.chars().count() >= 3;
            for (ib, wr) in right.iter().enumerate().take(right_head_end) {
                let nr = norm_overlap_word(&wr.text);
                if nr.is_empty() {
                    continue;
                }
                let exact = nl == nr;
                let prefix_match = !exact
                    && nl.chars().count() >= 4
                    && nr.chars().count() >= 4
                    && nl.chars().take(4).eq(nr.chars().take(4));
                if !exact && !prefix_match {
                    continue;
                }
                let dt = (wl.start - wr.start).abs();
                let max_dt = if exact && min_len_ok { 0.65 } else { 0.35 };
                if dt <= max_dt {
                    let score = dt + if exact { 0.0 } else { 0.15 };
                    if best_anchor.is_none_or(|(_, _, best_s)| score < best_s) {
                        best_anchor = Some((ia, ib, score));
                    }
                }
            }
        }
    }

    let mut merged = Vec::with_capacity(left.len() + right.len());
    if let Some((ia, ib, _)) = best_anchor {
        merged.extend_from_slice(&left[..ia]);
        merged.extend_from_slice(&right[ib..]);
        return merged;
    }

    // 3. Фолбэк по временной границе `split_t` с защитой от дубля на самом стыке
    merged.extend(left.into_iter().filter(|w| (w.start + w.end) * 0.5 < split_t));
    let right_kept: Vec<WordTiming> = right
        .into_iter()
        .filter(|w| (w.start + w.end) * 0.5 >= split_t)
        .collect();
    let skip_first = match (merged.last(), right_kept.first()) {
        (Some(l), Some(r)) => {
            let nl = norm_overlap_word(&l.text);
            let nr = norm_overlap_word(&r.text);
            !nl.is_empty() && nl == nr && (r.start - l.end).abs() < 0.45
        }
        _ => false,
    };
    if skip_first {
        merged.extend(right_kept.into_iter().skip(1));
    } else {
        merged.extend(right_kept);
    }
    merged
}

/// Собрать декодированные чанки одной дорожки: сшить overlap-стыки на уровне слов
/// (чтобы предложение не рвалось на границе длинного монолога) и разбить в реплики.
fn stitch_and_split_track(track: &str, chunks: Vec<DecodedChunk>) -> Vec<RawSegment> {
    if chunks.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut run_words: Vec<WordTiming> = Vec::new();
    let mut run_start = 0.0f64;
    let mut run_end = 0.0f64;
    let mut run_text = String::new();
    let mut run_conf_sum = 0.0f32;
    let mut run_conf_cnt = 0usize;
    let mut pending_split_t: Option<f64> = None;

    let flush_run = |out: &mut Vec<RawSegment>,
                     run_words: &mut Vec<WordTiming>,
                     run_text: &mut String,
                     run_start: f64,
                     run_end: f64,
                     run_conf_sum: &mut f32,
                     run_conf_cnt: &mut usize| {
        if run_words.is_empty() && run_text.trim().is_empty() {
            return;
        }
        let avg_conf = if *run_conf_cnt > 0 {
            *run_conf_sum / *run_conf_cnt as f32
        } else {
            1.0
        };
        let words = std::mem::take(run_words);
        let fallback = std::mem::take(run_text);
        *run_conf_sum = 0.0;
        *run_conf_cnt = 0;
        out.extend(split_into_utterances(
            words,
            fallback.trim(),
            run_start,
            run_end,
            track,
            avg_conf,
        ));
    };

    for ch in chunks {
        let linked_prev = match (pending_split_t, ch.keep_from) {
            (Some(prev_t), Some(cur_t)) if (prev_t - cur_t).abs() < 0.05 => Some(cur_t),
            _ => None,
        };

        if let Some(split_t) = linked_prev {
            if !run_words.is_empty() && !ch.words.is_empty() {
                run_words = stitch_overlapping_words(std::mem::take(&mut run_words), ch.words, split_t);
            } else if !ch.words.is_empty() {
                run_words = ch
                    .words
                    .into_iter()
                    .filter(|w| (w.start + w.end) * 0.5 >= split_t)
                    .collect();
            } else if !ch.text.is_empty() {
                if !run_text.is_empty() {
                    run_text.push(' ');
                }
                run_text.push_str(&ch.text);
            }
            run_end = run_end.max(ch.end);
            run_conf_sum += ch.avg_conf;
            run_conf_cnt += 1;
            pending_split_t = ch.keep_until;
        } else {
            flush_run(
                &mut out,
                &mut run_words,
                &mut run_text,
                run_start,
                run_end,
                &mut run_conf_sum,
                &mut run_conf_cnt,
            );
            run_start = ch.start;
            run_end = ch.end;
            run_words = ch.words;
            // Если у одиночного чанка сбилась связь с предыдущим, всё равно применим его keep_from
            if let Some(lo) = ch.keep_from {
                run_words.retain(|w| (w.start + w.end) * 0.5 >= lo);
            }
            run_text = ch.text;
            run_conf_sum = ch.avg_conf;
            run_conf_cnt = 1;
            pending_split_t = ch.keep_until;
        }
    }

    flush_run(
        &mut out,
        &mut run_words,
        &mut run_text,
        run_start,
        run_end,
        &mut run_conf_sum,
        &mut run_conf_cnt,
    );
    out
}

fn normalize_provider(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "cpu" => "cpu".to_string(),
        "coreml" | "metal" | "mps" => "coreml".to_string(),
        "cuda" => "cuda".to_string(),
        "directml" | "dml" => "directml".to_string(),
        other => other.to_string(),
    }
}

fn find_file_with_suffix(dir: &Path, suffix: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_file()
            && p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(suffix))
        {
            return Some(p);
        }
    }
    None
}

fn resolve_asr_threads(default_threads: i32) -> i32 {
    std::env::var("MEET_ASR_THREADS")
        .ok()
        .and_then(|v| v.parse::<i32>().ok())
        .filter(|&t| (1..=16).contains(&t))
        .unwrap_or(default_threads)
}

fn build_recognizer(
    models_dir: &Path,
    preset: &str,
    language: &str,
    provider: &str,
    hotwords_file: Option<&Path>,
    force_beam: bool,
    threads_override: Option<i32>,
) -> Result<OfflineRecognizer, AsrError> {
    let model_id = preset_model_id(preset);
    let prov = Some(provider.to_string());
    let default_single_threads = threads_override.unwrap_or(1);

    match model_id {
        MODEL_WHISPER_TURBO_RU
        | MODEL_WHISPER_TURBO
        | MODEL_WHISPER_LARGE_V3
        | MODEL_WHISPER_MEDIUM => {
            let enc = model_path(models_dir, model_id)?;
            let dir = enc.parent().unwrap();
            let dec = find_file_with_suffix(dir, "-decoder.int8.onnx")
                .or_else(|| find_file_with_suffix(dir, "-decoder.onnx"))
                .ok_or_else(|| AsrError::Init(format!("Не найден decoder для {model_id}")))?;
            let tokens = find_file_with_suffix(dir, "-tokens.txt")
                .or_else(|| {
                    let p = dir.join("tokens.txt");
                    p.is_file().then_some(p)
                })
                .ok_or_else(|| AsrError::Init(format!("Не найден tokens.txt для {model_id}")))?;

            let lang = if model_id == MODEL_WHISPER_TURBO_RU && language == "auto" {
                "ru".to_string()
            } else if language == "auto" {
                String::new()
            } else {
                language.to_string()
            };
            let tail_paddings = if model_id == MODEL_WHISPER_TURBO_RU {
                1000
            } else {
                -1
            };
            let whisper_threads = threads_override.unwrap_or_else(|| {
                if provider == "cpu" && perf_cores() >= 6 {
                    (perf_cores() / 2).max(2)
                } else {
                    perf_cores()
                }
            });

            let cfg = OfflineRecognizerConfig {
                model_config: OfflineModelConfig {
                    whisper: OfflineWhisperModelConfig {
                        encoder: Some(enc.to_string_lossy().into_owned()),
                        decoder: Some(dec.to_string_lossy().into_owned()),
                        language: Some(lang),
                        task: Some("transcribe".to_string()),
                        tail_paddings,
                        enable_token_timestamps: true,
                        enable_segment_timestamps: true,
                    },
                    tokens: Some(tokens.to_string_lossy().into_owned()),
                    num_threads: whisper_threads,
                    provider: prov,
                    debug: false,
                    ..Default::default()
                },
                ..Default::default()
            };
            OfflineRecognizer::create(&cfg).ok_or_else(|| AsrError::Init(model_id.into()))
        }
        MODEL_GIGAAM_V4_CTC | MODEL_GIGAAM_V3_CTC => {
            let model_file = model_path(models_dir, model_id)?;
            let dir = model_file.parent().unwrap();
            let model_threads = resolve_asr_threads(default_single_threads);
            let mut cfg = OfflineRecognizerConfig {
                model_config: OfflineModelConfig {
                    nemo_ctc: OfflineNemoEncDecCtcModelConfig {
                        model: Some(model_file.to_string_lossy().into_owned()),
                    },
                    tokens: Some(dir.join("tokens.txt").to_string_lossy().into_owned()),
                    model_type: Some("nemo_ctc".to_string()),
                    num_threads: model_threads,
                    provider: prov,
                    debug: false,
                    ..Default::default()
                },
                decoding_method: Some("greedy_search".to_string()),
                ..Default::default()
            };
            cfg.feat_config.sample_rate = TARGET_SAMPLE_RATE as i32;
            cfg.feat_config.feature_dim = 64;
            OfflineRecognizer::create(&cfg).ok_or_else(|| AsrError::Init(model_id.into()))
        }
        MODEL_PARAKEET_TDT_V3 => {
            let enc = model_path(models_dir, model_id)?;
            let dir = enc.parent().unwrap();
            let model_threads = resolve_asr_threads(default_single_threads);
            let dec = dir.join("decoder.int8.onnx");
            let joiner = dir.join("joiner.int8.onnx");
            let mut cfg = OfflineRecognizerConfig {
                model_config: OfflineModelConfig {
                    transducer: OfflineTransducerModelConfig {
                        encoder: Some(enc.to_string_lossy().into_owned()),
                        decoder: Some(dec.to_string_lossy().into_owned()),
                        joiner: Some(joiner.to_string_lossy().into_owned()),
                    },
                    tokens: Some(dir.join("tokens.txt").to_string_lossy().into_owned()),
                    model_type: Some("nemo_transducer".to_string()),
                    num_threads: model_threads,
                    provider: prov,
                    debug: false,
                    ..Default::default()
                },
                decoding_method: Some("greedy_search".to_string()),
                ..Default::default()
            };
            cfg.feat_config.sample_rate = TARGET_SAMPLE_RATE as i32;
            cfg.feat_config.feature_dim = 80;
            OfflineRecognizer::create(&cfg).ok_or_else(|| AsrError::Init(model_id.into()))
        }
        _ => {
            // GigaAM-v4 RNN-T / GigaAM-v3 RNN-T
            let enc = model_path(models_dir, model_id)?;
            let dir = enc.parent().unwrap();
            let use_hw = hotwords_file.is_some();
            let use_beam = force_beam || use_hw;
            // Параллельные воркеры по 1 intra-op потоку убирают барьеры синхронизации ONNX
            // и исключают переподписку P-ядер при одновременной работе с диаризацией.
            let model_threads = resolve_asr_threads(default_single_threads);
            let mut cfg = OfflineRecognizerConfig {
                model_config: OfflineModelConfig {
                    transducer: OfflineTransducerModelConfig {
                        encoder: Some(enc.to_string_lossy().into_owned()),
                        decoder: Some(dir.join("decoder.onnx").to_string_lossy().into_owned()),
                        joiner: Some(dir.join("joiner.onnx").to_string_lossy().into_owned()),
                    },
                    tokens: Some(dir.join("tokens.txt").to_string_lossy().into_owned()),
                    model_type: Some("nemo_transducer".to_string()),
                    num_threads: model_threads,
                    provider: prov,
                    debug: false,
                    ..Default::default()
                },
                decoding_method: Some(if use_beam {
                    "modified_beam_search".to_string()
                } else {
                    "greedy_search".to_string()
                }),
                max_active_paths: HOTWORDS_MAX_ACTIVE_PATHS,
                hotwords_file: hotwords_file.map(|p| p.to_string_lossy().into_owned()),
                hotwords_score: if use_hw { HOTWORDS_SCORE_DEFAULT } else { 0.0 },
                ..Default::default()
            };
            cfg.feat_config.sample_rate = TARGET_SAMPLE_RATE as i32;
            cfg.feat_config.feature_dim = 64;
            OfflineRecognizer::create(&cfg).ok_or_else(|| AsrError::Init(model_id.into()))
        }
    }
}

fn is_cancelled(cancel: Option<&AtomicBool>) -> bool {
    cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false)
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Загрузить словарь `tokens.txt` модели GigaAM (`<token> <id>`).
pub fn load_tokens_vocab(path: &Path) -> io::Result<HashMap<String, usize>> {
    let raw = fs::read_to_string(path)?;
    Ok(parse_tokens_vocab(&raw))
}

/// Разобрать содержимое `tokens.txt` в карту `token -> id` (исключая служебные `<unk>` и `<blk>`).
pub fn parse_tokens_vocab(content: &str) -> HashMap<String, usize> {
    let mut vocab = HashMap::new();
    for line in content.lines() {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            continue;
        }
        let Some((tok, id_str)) = trimmed.rsplit_once(' ') else {
            continue;
        };
        if tok.is_empty() || tok == "<unk>" || tok == "<blk>" {
            continue;
        }
        if let Ok(id) = id_str.trim().parse::<usize>() {
            vocab.insert(tok.to_string(), id);
        }
    }
    vocab
}

/// Токенизировать одно слово (с префиксом `▁`) через ДП: минимум токенов, при равенстве —
/// наименьшая сумма ID токенов. Если слово содержит символы вне словаря, пробует нижний регистр,
/// и при неудаче возвращает `None`.
pub fn tokenize_word_dp(word: &str, vocab: &HashMap<String, usize>) -> Option<Vec<String>> {
    if word.is_empty() || vocab.is_empty() {
        return None;
    }
    if let Some(tokens) = dp_segment_exact(&format!("\u{2581}{word}"), vocab) {
        return Some(tokens);
    }
    let lower = word.to_lowercase();
    if lower != word {
        return dp_segment_exact(&format!("\u{2581}{lower}"), vocab);
    }
    None
}

fn dp_segment_exact(s: &str, vocab: &HashMap<String, usize>) -> Option<Vec<String>> {
    let mut offsets: Vec<usize> = s.char_indices().map(|(i, _)| i).collect();
    offsets.push(s.len());
    let n = offsets.len() - 1;
    if n == 0 {
        return None;
    }

    // dp[i] = Some((token_count, sum_of_token_ids, prev_char_index))
    let mut dp: Vec<Option<(usize, usize, usize)>> = vec![None; n + 1];
    dp[0] = Some((0, 0, 0));

    for i in 0..n {
        let Some((cnt, id_sum, _)) = dp[i] else {
            continue;
        };
        for j in (i + 1)..=n {
            let piece = &s[offsets[i]..offsets[j]];
            if let Some(&tok_id) = vocab.get(piece) {
                let cand = (cnt + 1, id_sum.saturating_add(tok_id));
                let better = match dp[j] {
                    None => true,
                    Some((cur_cnt, cur_sum, _)) => cand < (cur_cnt, cur_sum),
                };
                if better {
                    dp[j] = Some((cand.0, cand.1, i));
                }
            }
        }
    }

    dp[n]?;
    let mut rev_tokens = Vec::new();
    let mut cur = n;
    while cur > 0 {
        let (_, _, prev) = dp[cur]?;
        rev_tokens.push(s[offsets[prev]..offsets[cur]].to_string());
        cur = prev;
    }
    rev_tokens.reverse();
    Some(rev_tokens)
}

/// Подготовить список hotwords для `sherpa-onnx` (`hotwords_file`):
/// - убирает `#`-комментарии и пустые строки, поддерживает перечисление через запятую (`,` и `\n`);
/// - короткие чисто-латинские слова длиной <= 3 символов (`AI`, `UI`, `POP` и т.п.) не отправляет
///   в `modified_beam_search`, чтобы не провоцировать соскок двуязычной GigaAM-v4 в латиницу
///   (их детерминированно восстанавливает `translit.rs`);
/// - токенизирует фразы в SentencePiece-токены из `tokens.txt`.
pub fn tokenize_hotwords(raw: &str, vocab: &HashMap<String, usize>) -> Vec<String> {
    if vocab.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for raw_line in raw.lines() {
        let no_comment = raw_line.split('#').next().unwrap_or("").trim();
        if no_comment.is_empty() {
            continue;
        }
        for segment in no_comment.split(',') {
            let trimmed = segment.trim();
            if trimmed.is_empty() {
                continue;
            }
            let mut parts: Vec<&str> = trimmed.split_whitespace().collect();
            if parts.is_empty() {
                continue;
            }
            // Опциональный вес sherpa-onnx в конце строки вида `:2.0`
            let score_suffix = if parts.len() > 1
                && parts
                    .last()
                    .is_some_and(|t| t.starts_with(':') && t[1..].parse::<f32>().is_ok())
            {
                parts.pop()
            } else {
                None
            };
            // Пропускаем одиночные короткие чисто-латинские слова <= 4 символов (без явного `:score`),
            // чтобы не тянуть beam search в английский на похожих русских слогах (их чинит translit.rs)
            if score_suffix.is_none()
                && parts.len() == 1
                && parts[0].chars().count() <= 4
                && parts[0].chars().all(|c| c.is_ascii_alphabetic())
            {
                continue;
            }

            let mut line_tokens = Vec::new();
            let mut valid = true;
            for word in parts {
                match tokenize_word_dp(word, vocab) {
                    Some(toks) => line_tokens.extend(toks),
                    None => {
                        valid = false;
                        break;
                    }
                }
            }

            if valid && !line_tokens.is_empty() {
                let mut formatted = line_tokens.join(" ");
                if let Some(suffix) = score_suffix {
                    formatted.push(' ');
                    formatted.push_str(suffix);
                }
                if seen.insert(formatted.clone()) {
                    out.push(formatted);
                }
            }
        }
    }
    out
}

#[derive(Debug, Clone)]
struct VadChunk<'a> {
    start: f64,
    end: f64,
    samples: &'a [f32],
    keep_from: Option<f64>,
    keep_until: Option<f64>,
}

/// Атомарный речевой участок для DP-нарезки.
#[derive(Debug, Clone, Copy)]
struct SpeechAtom {
    start: f64,
    end: f64,
    /// `true`, если граница слева — вынужденный разрез внутри сплошной речи (нужно перекрытие).
    hard_left: bool,
    /// `true`, если граница справа — вынужденный разрез внутри сплошной речи (нужно перекрытие).
    hard_right: bool,
    /// `true`, если слева проходит граница смены спикера из диаризации Pyannote.
    speaker_break_left: bool,
    /// `true`, если справа проходит граница смены спикера из диаризации Pyannote.
    speaker_break_right: bool,
}

/// Вычислить 20 мс кадровую энергию (RMS) для диапазона `[seg_s, seg_e]` и медианный порог паузы
/// (медиана устойчива к одиночным громким хлопкам/смеху, в отличие от общего RMS).
fn frame_rms_and_quiet_threshold(full_audio: &[f32], seg_s: f64, seg_e: f64) -> (Vec<f32>, f32) {
    let sr = TARGET_SAMPLE_RATE as f64;
    let i0 = ((seg_s * sr).floor() as usize).min(full_audio.len());
    let i1 = ((seg_e * sr).ceil() as usize).min(full_audio.len());
    if i1 <= i0 + FRAME_RMS_SAMPLES {
        return (Vec::new(), 0.01);
    }
    let slice = &full_audio[i0..i1];
    let n_frames = slice.len() / FRAME_RMS_SAMPLES;
    let mut rms = Vec::with_capacity(n_frames);
    let mut active = Vec::with_capacity(n_frames);
    for frame in slice[..n_frames * FRAME_RMS_SAMPLES]
        .as_chunks::<FRAME_RMS_SAMPLES>()
        .0
    {
        let energy: f64 = frame.iter().map(|&x| (x as f64) * (x as f64)).sum();
        let val = (energy / FRAME_RMS_SAMPLES as f64).sqrt() as f32;
        rms.push(val);
        if val > 0.003 {
            active.push(val);
        }
    }
    let median = if active.is_empty() {
        0.03
    } else {
        active.sort_by(|a, b| a.total_cmp(b));
        active[active.len() / 2]
    };
    let quiet_thr = (median * 0.28).clamp(0.006, 0.045);
    (rms, quiet_thr)
}

/// Разбить один непрерывный VAD-спан на атомарные под-участки:
/// 1) сначала разрезаем по внутренним границам смены спикера (если переданы от Pyannote),
///    привязывая точку разреза к ближайшему 100 мс провалу RMS в ±250 мс;
/// 2) сверхдлинные под-участки (`> max_chunk_s`) бьём по настоящим паузам (`>= 140 мс`),
///    а при полном отсутствии пауз — с безопасным вынужденным разрезом (`hard_overlap`).
fn decompose_long_span(
    seg_s: f64,
    seg_e: f64,
    full_audio: &[f32],
    max_chunk_s: f64,
    speaker_boundaries: &[f64],
) -> Vec<SpeechAtom> {
    let mut spk_cuts: Vec<f64> = Vec::new();
    for &tb in speaker_boundaries {
        if tb > seg_s + 1.2
            && tb < seg_e - 1.2
            && spk_cuts.last().is_none_or(|&prev| tb - prev >= 1.2)
        {
            spk_cuts.push(tb);
        }
    }

    if seg_e - seg_s <= max_chunk_s && spk_cuts.is_empty() {
        return vec![SpeechAtom {
            start: seg_s,
            end: seg_e,
            hard_left: false,
            hard_right: false,
            speaker_break_left: false,
            speaker_break_right: false,
        }];
    }

    let (rms, quiet_thr) = frame_rms_and_quiet_threshold(full_audio, seg_s, seg_e);
    let frame_s = FRAME_RMS_SAMPLES as f64 / TARGET_SAMPLE_RATE as f64;

    // 0. Разрезаем спан по границам смены спикера (в ближайшей 100 мс впадине энергии)
    let mut spk_pieces: Vec<(f64, f64, bool, bool)> = Vec::with_capacity(spk_cuts.len() + 1);
    let mut cur_s = seg_s;
    let mut prev_spk = false;
    for tb in spk_cuts {
        let split_t = find_softest_frame_in_window(&rms, seg_s, frame_s, tb - 0.25, tb + 0.25)
            .unwrap_or(tb)
            .clamp(cur_s + 0.8, seg_e - 0.8);
        if split_t > cur_s + 0.6 && seg_e - split_t > 0.6 {
            spk_pieces.push((cur_s, split_t, prev_spk, true));
            cur_s = split_t;
            prev_spk = true;
        }
    }
    spk_pieces.push((cur_s, seg_e, prev_spk, false));

    let mut atoms = Vec::with_capacity(spk_pieces.len());
    for (piece_s, piece_e, piece_spk_left, piece_spk_right) in spk_pieces {
        if piece_e - piece_s <= max_chunk_s {
            atoms.push(SpeechAtom {
                start: piece_s,
                end: piece_e,
                hard_left: false,
                hard_right: false,
                speaker_break_left: piece_spk_left,
                speaker_break_right: piece_spk_right,
            });
            continue;
        }

        // 1. Находим все настоящие тихие паузы длиной >= 140 мс внутри под-спана
        let lo_frame = (((piece_s - seg_s) / frame_s).floor().max(0.0) as usize).min(rms.len());
        let hi_frame = (((piece_e - seg_s) / frame_s).ceil().max(0.0) as usize).min(rms.len());
        let mut pauses: Vec<(f64, f64)> = Vec::new();
        let mut run_start: Option<usize> = None;
        for (offset, &v) in rms[lo_frame..hi_frame].iter().enumerate() {
            let idx = lo_frame + offset;
            if v <= quiet_thr {
                if run_start.is_none() {
                    run_start = Some(idx);
                }
            } else if let Some(rs) = run_start.take() {
                if idx - rs >= MIN_PAUSE_FRAMES {
                    let p_s = seg_s + rs as f64 * frame_s;
                    let p_e = seg_s + idx as f64 * frame_s;
                    if p_s > piece_s + 0.8 && p_e < piece_e - 0.8 {
                        pauses.push((p_s, p_e));
                    }
                }
            }
        }

        // 2. Разбиваем по найденным паузам на под-спаны (сохраняя реальную длительность паузы между ними)
        let mut sub_spans: Vec<(f64, f64)> = Vec::new();
        let mut cur = piece_s;
        for (p_s, p_e) in pauses {
            if p_s > cur + 0.25 {
                sub_spans.push((cur, p_s));
                cur = p_e;
            }
        }
        if piece_e > cur + 0.2 {
            sub_spans.push((cur, piece_e));
        }
        if sub_spans.is_empty() {
            sub_spans.push((piece_s, piece_e));
        }

        // 3. Если какой-то под-спан всё ещё > max_chunk_s (настоящая скороговорка без 140 мс пауз) —
        //    делим его по самому тихому 100 мс провалу в верхней части окна с флагом `hard_overlap`.
        let piece_start_atom_idx = atoms.len();
        for (sub_s, sub_e) in sub_spans {
            if sub_e - sub_s <= max_chunk_s {
                atoms.push(SpeechAtom {
                    start: sub_s,
                    end: sub_e,
                    hard_left: false,
                    hard_right: false,
                    speaker_break_left: false,
                    speaker_break_right: false,
                });
                continue;
            }
            let mut s = sub_s;
            let mut left_hard = false;
            while sub_e - s > max_chunk_s {
                let rem = sub_e - s;
                let ideal = if rem <= max_chunk_s * 1.75 {
                    rem * 0.5
                } else {
                    max_chunk_s * 0.82
                };
                let win_lo = (s + (ideal - 4.0).max(max_chunk_s * 0.42)).min(sub_e - 1.5);
                let win_hi = (s + (ideal + 3.0).min(max_chunk_s * 0.94)).min(sub_e - 1.0);
                let split_t = find_softest_frame_in_window(&rms, seg_s, frame_s, win_lo, win_hi)
                    .unwrap_or_else(|| (s + ideal).min(sub_e - 1.0));
                atoms.push(SpeechAtom {
                    start: s,
                    end: split_t,
                    hard_left: left_hard,
                    hard_right: true,
                    speaker_break_left: false,
                    speaker_break_right: false,
                });
                s = split_t;
                left_hard = true;
            }
            atoms.push(SpeechAtom {
                start: s,
                end: sub_e,
                hard_left: left_hard,
                hard_right: false,
                speaker_break_left: false,
                speaker_break_right: false,
            });
        }
        if let Some(first) = atoms.get_mut(piece_start_atom_idx) {
            first.speaker_break_left = piece_spk_left;
        }
        if atoms.len() > piece_start_atom_idx {
            if let Some(last) = atoms.last_mut() {
                last.speaker_break_right = piece_spk_right;
            }
        }
    }
    atoms
}

fn find_softest_frame_in_window(
    rms: &[f32],
    base_s: f64,
    frame_s: f64,
    win_lo_s: f64,
    win_hi_s: f64,
) -> Option<f64> {
    if rms.is_empty() || win_hi_s <= win_lo_s + frame_s {
        return None;
    }
    let lo = (((win_lo_s - base_s) / frame_s).floor().max(0.0) as usize).min(rms.len() - 1);
    let hi = (((win_hi_s - base_s) / frame_s).ceil().max(0.0) as usize).min(rms.len());
    if hi <= lo + 3 {
        return None;
    }
    // 5-кадровое (100 мс) скользящее среднее RMS — устойчивее одиночного 20 мс кадра
    let win = 5usize.min(hi - lo);
    let mut best_sum = f32::INFINITY;
    let mut best_pos = lo;
    let mut cur_sum: f32 = rms[lo..lo + win].iter().sum();
    best_sum = best_sum.min(cur_sum);
    for pos in (lo + 1)..=(hi - win) {
        cur_sum += rms[pos + win - 1] - rms[pos - 1];
        if cur_sum < best_sum {
            best_sum = cur_sum;
            best_pos = pos;
        }
    }
    Some(base_s + (best_pos as f64 + win as f64 * 0.5) * frame_s)
}

#[cfg(test)]
fn build_smart_chunks<'a>(
    raw: Vec<(f64, f64)>,
    full_audio: &'a [f32],
    profile: ChunkProfile,
) -> Vec<VadChunk<'a>> {
    build_smart_chunks_with_speakers(raw, full_audio, profile, &[])
}

fn has_speaker_boundary_between(boundaries: &[f64], left_end: f64, right_start: f64) -> bool {
    if boundaries.is_empty() {
        return false;
    }
    let lo = left_end - 0.35;
    let hi = right_start + 0.35;
    let pos = boundaries.partition_point(|&t| t < lo);
    pos < boundaries.len() && boundaries[pos] <= hi
}

/// Умная Speaker-Aware DP-нарезка:
/// 1) непрерывные спаны разбиваются по внутренним сменам спикера и настоящим паузам (`>= 140 мс`);
/// 2) атомы группируются по естественным длинным паузам (`> max_gap_s`);
/// 3) внутри каждой группы точное ДП выбирает оптимальные границы чанков,
///    бесплатно разрезая на границах смены спикера, штрафуя смешивание двух голосов в одном чанке,
///    предпочитая длинные паузы и сбалансированные длины вместо 1–2-секундных огрызков;
/// 4) на внешних краях чанков добавляется контекстный паддинг `±pad_s`, ограниченный серединами
///    пауз до соседей; на принудительных стыках ставится перекрытие `±overlap_half_s`.
fn build_smart_chunks_with_speakers<'a>(
    mut raw: Vec<(f64, f64)>,
    full_audio: &'a [f32],
    profile: ChunkProfile,
    speaker_boundaries: &[f64],
) -> Vec<VadChunk<'a>> {
    if raw.is_empty() || full_audio.is_empty() {
        return Vec::new();
    }
    let sr = TARGET_SAMPLE_RATE as f64;
    let audio_dur = full_audio.len() as f64 / sr;

    raw.retain(|(s, e)| *e > *s && *s < audio_dur);
    if raw.is_empty() {
        return Vec::new();
    }
    raw.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    let mut spk_bounds: Vec<f64> = speaker_boundaries
        .iter()
        .copied()
        .filter(|t| t.is_finite() && *t > 0.0 && *t < audio_dur)
        .collect();
    spk_bounds.sort_by(|a, b| a.total_cmp(b));
    let mut dedup_bounds: Vec<f64> = Vec::with_capacity(spk_bounds.len());
    for t in spk_bounds {
        if dedup_bounds.last().is_none_or(|&prev| t - prev >= 0.25) {
            dedup_bounds.push(t);
        }
    }

    // Схлопываем перекрывающиеся сырые спаны от VAD
    let mut cleaned: Vec<(f64, f64)> = Vec::with_capacity(raw.len());
    for (s, e) in raw {
        let s = s.clamp(0.0, audio_dur);
        let e = e.clamp(0.0, audio_dur);
        if e <= s {
            continue;
        }
        if let Some(last) = cleaned.last_mut() {
            if s <= last.1 + 0.05 {
                last.1 = last.1.max(e);
                continue;
            }
        }
        cleaned.push((s, e));
    }

    // 1. Превращаем все спаны в атомы (с разбивкой по сменам спикера и медианным паузам)
    let mut atoms: Vec<SpeechAtom> = Vec::with_capacity(cleaned.len());
    for (s, e) in cleaned {
        atoms.extend(decompose_long_span(
            s,
            e,
            full_audio,
            profile.max_chunk_s,
            &dedup_bounds,
        ));
    }
    if atoms.is_empty() {
        return Vec::new();
    }

    // 2. Разделяем поток атомов на связные группы по естественным длинным паузам (> max_gap_s)
    let mut groups: Vec<Vec<SpeechAtom>> = Vec::new();
    let mut cur_group: Vec<SpeechAtom> = vec![atoms[0]];
    for atom in atoms.into_iter().skip(1) {
        let prev = *cur_group.last().unwrap();
        let gap = (atom.start - prev.end).max(0.0);
        if !prev.hard_right && !atom.hard_left && gap > profile.max_gap_s {
            groups.push(std::mem::take(&mut cur_group));
        }
        cur_group.push(atom);
    }
    if !cur_group.is_empty() {
        groups.push(cur_group);
    }

    // 3. Для каждой группы через ДП находим оптимальное разбиение на логические чанки
    #[derive(Debug, Clone, Copy)]
    struct PlannedChunk {
        start: f64,
        end: f64,
        hard_left: bool,
        hard_right: bool,
    }
    let mut planned: Vec<PlannedChunk> = Vec::new();

    for group in groups {
        let n = group.len();
        let total_dur = group[n - 1].end - group[0].start;
        // Помечаем, какие стыки `k -> k+1` внутри группы соответствуют смене спикера
        let mut is_spk_seam = vec![false; n.saturating_sub(1)];
        let mut group_has_spk_seam = false;
        for k in 0..n.saturating_sub(1) {
            let seam = group[k].speaker_break_right
                || group[k + 1].speaker_break_left
                || has_speaker_boundary_between(&dedup_bounds, group[k].end, group[k + 1].start);
            is_spk_seam[k] = seam;
            group_has_spk_seam |= seam;
        }

        if total_dur <= profile.max_chunk_s && !group_has_spk_seam {
            planned.push(PlannedChunk {
                start: group[0].start,
                end: group[n - 1].end,
                hard_left: group[0].hard_left,
                hard_right: group[n - 1].hard_right,
            });
            continue;
        }

        // dp[i] = (min_cost, prev_split_idx) для префикса group[0..i]
        let mut dp: Vec<(f64, usize)> = vec![(f64::INFINITY, 0); n + 1];
        dp[0] = (0.0, 0);

        for i in 0..n {
            if !dp[i].0.is_finite() {
                continue;
            }
            let mut internal_spk_breaks = 0usize;
            for j in (i + 1)..=n {
                if j > i + 1 && is_spk_seam[j - 2] {
                    internal_spk_breaks += 1;
                }
                let dur = group[j - 1].end - group[i].start;
                if j > i + 1 && dur > profile.max_chunk_s {
                    break;
                }
                // Стоимость длины чанка: жёстко штрафуем огрызки (< 3 с), поощряем target_chunk_s
                let len_cost = if dur < 3.0 {
                    12.0 + (3.0 - dur) * 2.0
                } else if dur < profile.min_chunk_s {
                    4.0 + (profile.min_chunk_s - dur)
                } else {
                    let diff = dur - profile.target_chunk_s;
                    0.035 * diff * diff
                };
                // Штраф за смешивание нескольких спикеров в одном чанке (сильный, но слабее
                // штрафа за огрызок < 2.5 с, чтобы короткое «угу» не рвало монолог на крошки)
                let mix_cost = internal_spk_breaks as f64 * 7.5;
                // Стоимость разреза справа после group[j - 1] (конец группы или граница смены спикера бесплатны)
                let cut_cost = if j == n || is_spk_seam[j - 1] {
                    0.0
                } else {
                    let left_a = group[j - 1];
                    let right_a = group[j];
                    let gap = (right_a.start - left_a.end).max(0.0);
                    if left_a.hard_right || right_a.hard_left {
                        18.0
                    } else if gap >= 1.2 {
                        0.2
                    } else if gap >= 0.7 {
                        1.0
                    } else if gap >= 0.35 {
                        3.0
                    } else if gap >= 0.14 {
                        6.5
                    } else {
                        14.0
                    }
                };
                // Базовая цена чанка (+1.8), чтобы не дробить лишний раз при прочих равных
                let cand = dp[i].0 + 1.8 + len_cost + mix_cost + cut_cost;
                if cand < dp[j].0 {
                    dp[j] = (cand, i);
                }
            }
        }

        let mut ranges: Vec<(usize, usize)> = Vec::new();
        let mut cur = n;
        while cur > 0 {
            let prev = dp[cur].1;
            ranges.push((prev, cur));
            cur = prev;
        }
        ranges.reverse();
        for (a, b) in ranges {
            planned.push(PlannedChunk {
                start: group[a].start,
                end: group[b - 1].end,
                hard_left: group[a].hard_left,
                hard_right: group[b - 1].hard_right,
            });
        }
    }

    // 4. Применяем безопасный контекстный паддинг ±pad_s или перекрытие ±overlap_half_s на стыках
    let mut out = Vec::with_capacity(planned.len());
    for i in 0..planned.len() {
        let p = planned[i];
        let (s, keep_from) = if p.hard_left {
            let split_t = p.start;
            ((split_t - profile.overlap_half_s).max(0.0), Some(split_t))
        } else {
            let prev_mid = if i > 0 {
                0.5 * (planned[i - 1].end + p.start)
            } else {
                0.0
            };
            ((p.start - profile.pad_s).max(prev_mid).max(0.0), None)
        };

        let (e, keep_until) = if p.hard_right {
            let split_t = p.end;
            (
                (split_t + profile.overlap_half_s).min(audio_dur),
                Some(split_t),
            )
        } else {
            let next_mid = if i + 1 < planned.len() {
                0.5 * (p.end + planned[i + 1].start)
            } else {
                audio_dur
            };
            ((p.end + profile.pad_s).min(next_mid).min(audio_dur), None)
        };

        let i0 = ((s * sr).floor() as usize).min(full_audio.len());
        let i1 = ((e * sr).ceil() as usize).min(full_audio.len());
        if i1.saturating_sub(i0) < 1600 {
            continue;
        }
        out.push(VadChunk {
            start: s,
            end: e,
            samples: &full_audio[i0..i1],
            keep_from,
            keep_until,
        });
    }
    out
}

#[cfg(test)]
fn build_vad_chunks<'a>(
    raw: Vec<(f64, f64)>,
    full_audio: &'a [f32],
    max_chunk_s: f64,
    max_gap_s: f64,
) -> Vec<VadChunk<'a>> {
    build_smart_chunks(
        raw,
        full_audio,
        ChunkProfile {
            max_chunk_s,
            target_chunk_s: (max_chunk_s * 0.72).max(8.0),
            min_chunk_s: 5.0,
            max_gap_s,
            pad_s: VAD_PAD_S,
            overlap_half_s: 0.50,
        },
    )
}

fn estimate_word_duration(text: &str) -> f64 {
    let chars = text.trim().chars().count().max(1) as f64;
    (chars * 0.065).clamp(0.12, 0.65)
}

#[cfg(test)]
fn tokens_to_words(
    tokens: &[String],
    timestamps: &[f32],
    chunk_start: f64,
    chunk_end: f64,
) -> Vec<WordTiming> {
    tokens_to_words_with_durations(tokens, timestamps, &[], chunk_start, chunk_end, 0.0)
}

fn tokens_to_words_with_durations(
    tokens: &[String],
    timestamps: &[f32],
    durations: &[f32],
    chunk_start: f64,
    chunk_end: f64,
    prefix_shift_s: f64,
) -> Vec<WordTiming> {
    let mut words: Vec<WordTiming> = Vec::new();
    let mut pending_word_break = false;
    for (idx, tok) in tokens.iter().enumerate() {
        let raw_ts =
            timestamps.get(idx).copied().unwrap_or(0.0) as f64 - prefix_shift_s + chunk_start;
        let ts = raw_ts.clamp(chunk_start, chunk_end);
        let tok_dur = durations
            .get(idx)
            .copied()
            .filter(|d| d.is_finite() && *d > 0.0)
            .map(|d| d as f64);
        let tok_end = tok_dur.map(|d| (ts + d).min(chunk_end));
        let has_leading_sep = tok.starts_with(' ') || tok.starts_with('\u{2581}');
        let has_trailing_sep = tok.ends_with(' ') || tok.ends_with('\u{2581}');
        let piece = tok.trim_matches([' ', '\u{2581}']);
        if piece.is_empty() {
            // Character-level CTC (GigaAM-v4/v3 CTC) и часть BPE-словарей выдают пробел
            // отдельным токеном (" " или "▁"). Помечаем границу, чтобы следующий токен
            // начал новое слово, а не склеился с предыдущим.
            if !words.is_empty() {
                pending_word_break = true;
            }
            continue;
        }
        let starts_word = has_leading_sep || pending_word_break || words.is_empty();
        pending_word_break = has_trailing_sep;
        if starts_word {
            if let Some(prev) = words.last_mut() {
                if prev.end <= prev.start {
                    // Не растягиваем однотокенное слово через паузу тишины до следующего слова!
                    let est = estimate_word_duration(&prev.text);
                    prev.end = (prev.start + est).min(ts).max(prev.start + 0.04);
                } else {
                    prev.end = (prev.end + 0.06).min(ts).max(prev.start + 0.04);
                }
            }
            words.push(WordTiming {
                start: ts,
                end: tok_end.unwrap_or(ts),
                text: format!(" {piece}"),
            });
        } else if let Some(cur) = words.last_mut() {
            cur.text.push_str(piece);
            cur.end = tok_end.unwrap_or(ts).max(cur.start);
        }
    }
    if let Some(last) = words.last_mut() {
        if last.end <= last.start {
            let est = estimate_word_duration(&last.text);
            last.end = (last.start + est).min(chunk_end).max(last.start + 0.05);
        } else {
            last.end = (last.end + 0.08).min(chunk_end).max(last.start + 0.05);
        }
    }
    words
}

/// Делит длинный кусок на естественные реплики по паузам >= 1.5 с или концу предложения.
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
            let ended_sentence = prev.text.trim_end().ends_with(['.', '?', '!', '…']);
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

/// Единый фильтр галлюцинаций (работает и в офлайне, и в живом режиме, в т.ч. для Whisper и beam search).
pub fn is_hallucination(text: &str, avg_confidence: f32, duration_s: f64) -> bool {
    let trimmed = text.trim();
    let lower = trimmed.to_lowercase();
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

    // Аномальная скорость речи (> 35 симв/с на >= 0.5 с или < 0.8 симв/с на > 4 с)
    let char_count = trimmed.chars().count() as f64;
    if duration_s >= 0.5 && char_count >= 20.0 && (char_count / duration_s) > 35.0 {
        return true;
    }
    if duration_s > 4.0 && (char_count / duration_s) < 0.8 {
        return true;
    }

    let words: Vec<&str> = lower
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '-'))
        .filter(|w| !w.is_empty())
        .collect();

    // Петли повторений одного слова 5+ раз подряд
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

    // Петли повторений 2-грамм и 3-грамм (3+ раза подряд, например «и так далее и так далее и так далее»)
    for n in [2usize, 3usize] {
        if words.len() >= n * 3 {
            for start in 0..=(words.len() - n * 3) {
                let pat = &words[start..start + n];
                let mut reps = 1usize;
                let mut pos = start + n;
                while pos + n <= words.len() && &words[pos..pos + n] == pat {
                    reps += 1;
                    pos += n;
                    if reps >= 3 {
                        return true;
                    }
                }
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

    #[test]
    fn filters_ngram_loops_and_abnormal_speech_rate() {
        // 2-gram loop (3+ repeats)
        assert!(is_hallucination("и так и так и так", 1.0, 2.5));
        assert!(is_hallucination("ну да, ну да, ну да, ну да", 1.0, 3.0));
        // 3-gram loop (3+ repeats)
        assert!(is_hallucination(
            "и так далее и так далее и так далее",
            1.0,
            4.0
        ));
        // Too fast (> 35 chars/sec)
        let too_fast = "проверка ".repeat(15); // 135 chars in 2s = 67.5 cps
        assert!(is_hallucination(&too_fast, 1.0, 2.0));
        // Too slow (< 0.8 chars/sec on > 4s chunk)
        assert!(is_hallucination("Да.", 1.0, 6.0));
        // Normal speech stays intact
        assert!(!is_hallucination(
            "Мы обсудили архитектуру нового движка и решили перенести релиз.",
            1.0,
            4.5
        ));
    }

    #[test]
    fn hotwords_dp_tokenizer_cyrillic_latin_comments_and_invalid_lines() {
        let tokens_txt = "\
<unk> 0
▁ 1
▁S 2
m 3
ar 4
t 5
▁Sm 6
art 7
▁M 8
on 9
it 10
or 11
▁С 12
ма 13
рт 14
▁См 15
а 16
р 17
т 18
▁Мо 19
ни 20
то 21
р 22
▁п 23
р 24
о 25
д 26
▁прод 27
<blk> 1024
";
        let vocab = parse_tokens_vocab(tokens_txt);
        assert!(!vocab.contains_key("<unk>"));
        assert!(!vocab.contains_key("<blk>"));

        let raw = "\
# Комментарий в начале
   
Smart Monitor, Смарт Монитор # встроенный комментарий
AI
Невалидная строка с эмодзи 🚀
прод :2.0
";
        let res = tokenize_hotwords(raw, &vocab);
        assert_eq!(res.len(), 3);
        // Comma-separated entries are split; short <=3 ASCII "AI" is skipped from beam search
        assert_eq!(res[0], "▁Sm art ▁M on it or");
        assert_eq!(res[1], "▁С ма рт ▁Мо ни то р");
        // Preserves optional boost suffix
        assert_eq!(res[2], "▁прод :2.0");
    }

    #[test]
    fn hotwords_dp_tiebreaks_by_lowest_token_id() {
        let tokens_txt = "\
▁a 10
bc 20
▁ab 5
c 6
";
        let vocab = parse_tokens_vocab(tokens_txt);
        // Both ["▁a", "bc"] (id sum 30) and ["▁ab", "c"] (id sum 11) have 2 tokens -> lower ID sum wins
        let toks = tokenize_word_dp("abc", &vocab).unwrap();
        assert_eq!(toks, vec!["▁ab", "c"]);
    }

    #[test]
    fn tokens_to_words_preserves_pause_gaps_for_single_token_words() {
        // Two 1-token words separated by a 2.0 s silence pause
        let tokens = vec!["▁Да".to_string(), "▁хорошо".to_string()];
        let timestamps = vec![0.2f32, 2.2f32];
        let words = tokens_to_words(&tokens, &timestamps, 10.0, 14.0);
        assert_eq!(words.len(), 2);
        assert!((words[0].start - 10.2).abs() < 1e-6);
        // Must NOT stretch across the 2s silence to 12.2!
        assert!(words[0].end < 10.6, "word[0].end was {}", words[0].end);
        assert!((words[1].start - 12.2).abs() < 1e-6);
        let gap = words[1].start - words[0].end;
        assert!(gap >= SEGMENT_GAP_S, "gap was {gap}");

        // Splitting into utterances must separate them into 2 segments
        let utts = split_into_utterances(words, "Да хорошо", 10.0, 14.0, "sys", 0.95);
        assert_eq!(utts.len(), 2);
        assert_eq!(utts[0].text, "Да");
        assert_eq!(utts[1].text, "хорошо");
    }

    #[test]
    fn build_vad_chunks_pads_and_splits_long_segment_at_quiet_valley() {
        // 28 s audio: loud speech everywhere except a 0.4 s silence valley around 14.0 s
        let sr = TARGET_SAMPLE_RATE as usize;
        let mut pcm = vec![0.2f32; 28 * sr];
        for s in &mut pcm[(13 * sr + sr * 8 / 10)..(14 * sr + sr * 2 / 10)] {
            *s = 0.0;
        }
        let chunks = build_vad_chunks(vec![(0.5, 27.5)], &pcm, 20.0, 2.5);
        assert_eq!(chunks.len(), 2);
        // Padded start by 0.30s -> 0.20s
        assert!((chunks[0].start - 0.20).abs() < 0.02, "start was {}", chunks[0].start);
        // Clean split right at the middle of the 400ms silence valley (~14.0 s), without hard overlap
        assert!((chunks[0].end - 14.0).abs() < 0.15, "chunk0 end was {}", chunks[0].end);
        assert!((chunks[1].start - 14.0).abs() < 0.15, "chunk1 start was {}", chunks[1].start);
        assert!(chunks[0].keep_until.is_none());
        assert!(chunks[1].keep_from.is_none());
    }

    #[test]
    fn build_vad_chunks_falls_back_to_overlap_when_no_quiet_valley() {
        // 28 s of constant loud audio (no quiet valley)
        let sr = TARGET_SAMPLE_RATE as usize;
        let pcm = vec![0.3f32; 28 * sr];
        let chunks = build_vad_chunks(vec![(0.0, 28.0)], &pcm, 20.0, 2.5);
        assert_eq!(chunks.len(), 2);
        assert!(chunks[0].keep_until.is_some());
        assert_eq!(chunks[0].keep_until, chunks[1].keep_from);
        // Balanced split around ~14 s (no tiny 2s tail!) with 1.0 s total overlap (±0.50 s)
        let overlap = chunks[0].end - chunks[1].start;
        assert!((overlap - 1.0).abs() < 0.05, "overlap was {overlap}");
        assert!(chunks[1].end - chunks[1].start >= 8.0, "second chunk too short");
    }

    #[test]
    fn smart_dp_chunking_prefers_long_pause_and_avoids_tiny_tail() {
        // 25 s of speech with spans:
        // [0.5..12.0] (1.2s pause — sentence boundary!)
        // [13.2..20.5] (0.2s breath)
        // [20.7..25.0]
        // Greedy would pack [0.5..20.5] + tiny 4.3s tail cut on 0.2s breath.
        // DP must cut at the 1.2s natural pause -> [0.5..12.0] and [13.2..25.0]!
        let sr = TARGET_SAMPLE_RATE as usize;
        let pcm = vec![0.15f32; 27 * sr];
        let chunks = build_smart_chunks(
            vec![(0.5, 12.0), (13.2, 20.5), (20.7, 25.0)],
            &pcm,
            ModelFamily::GigaAm.chunk_profile(),
        );
        assert_eq!(chunks.len(), 2);
        assert!(
            chunks[0].end >= 12.2 && chunks[0].end <= 12.7,
            "DP should cut at the 1.2s pause (~12.6), got {}",
            chunks[0].end
        );
        assert!(
            chunks[1].start >= 12.6 && chunks[1].start <= 13.0,
            "second chunk should start near 12.9, got {}",
            chunks[1].start
        );
    }

    #[test]
    fn condition_audio_removes_dc_and_boosts_quiet_speech() {
        let sr = TARGET_SAMPLE_RATE as usize;
        // 1 s quiet background noise (amp 0.0005) + 1.5 s quiet 440 Hz speech (amp 0.018) on +0.3 DC
        let mut pcm = Vec::with_capacity(sr * 5 / 2);
        for i in 0..sr {
            let t = i as f32 / sr as f32;
            pcm.push(0.3 + 0.0005 * (2.0 * std::f32::consts::PI * 200.0 * t).sin());
        }
        for i in 0..(sr * 3 / 2) {
            let t = i as f32 / sr as f32;
            pcm.push(0.3 + 0.018 * (2.0 * std::f32::consts::PI * 440.0 * t).sin());
        }
        let out = condition_audio_for_asr(&pcm);
        assert_eq!(out.len(), pcm.len());
        // Speech tail: DC mean ~0 and RMS boosted near ~0.05..0.11
        let tail = &out[(sr * 3 / 2)..];
        let mean: f32 = tail.iter().sum::<f32>() / tail.len() as f32;
        assert!(mean.abs() < 0.01, "DC offset not removed: mean={mean}");
        let rms = (tail.iter().map(|&x| (x as f64) * (x as f64)).sum::<f64>() / tail.len() as f64).sqrt();
        assert!(rms > 0.04 && rms < 0.15, "quiet speech should be boosted, got {rms}");
    }

    #[test]
    fn stitch_overlapping_words_dedupes_anchor_even_with_timestamp_drift() {
        let left = vec![
            WordTiming { start: 18.8, end: 19.2, text: " мы".into() },
            WordTiming { start: 19.3, end: 19.7, text: " решили".into() },
            WordTiming { start: 19.8, end: 20.15, text: " сделать".into() },
            WordTiming { start: 20.2, end: 20.45, text: " рели".into() },
        ];
        // Right chunk has +0.18s timestamp drift on the overlap boundary
        let right = vec![
            WordTiming { start: 19.98, end: 20.30, text: " сделать".into() },
            WordTiming { start: 20.35, end: 20.80, text: " релиз".into() },
            WordTiming { start: 20.85, end: 21.20, text: " завтра.".into() },
        ];
        let merged = stitch_overlapping_words(left, right, 20.0);
        let joined: Vec<&str> = merged.iter().map(|w| w.text.trim()).collect();
        assert_eq!(joined, vec!["мы", "решили", "сделать", "релиз", "завтра."]);
    }

    #[test]
    fn whisper_fallback_interpolates_timestamps_across_chunk() {
        let words = interpolate_words_from_text("Привет, как дела? Всё отлично.", 10.0, 20.0);
        assert_eq!(words.len(), 5);
        assert!(words.first().unwrap().start >= 10.0 && words.first().unwrap().start < 10.5);
        assert!(words.last().unwrap().end > 19.0 && words.last().unwrap().end <= 20.0);
        for pair in words.windows(2) {
            assert!(pair[1].start >= pair[0].end, "words must be monotonic");
        }
    }

    #[test]
    fn tokens_to_words_splits_character_ctc_space_tokens() {
        // GigaAM-v4/v3 CTC emits one character per token and standalone " " between words
        let tokens: Vec<String> = ["И", " ", "ч", "ё", ",", " ", "о", "н", "а", " ", "п", "р", "я", "м"]
            .into_iter()
            .map(String::from)
            .collect();
        let timestamps: Vec<f32> = (0..tokens.len()).map(|i| i as f32 * 0.08).collect();
        let words = tokens_to_words(&tokens, &timestamps, 0.0, 2.0);
        let texts: Vec<&str> = words.iter().map(|w| w.text.trim()).collect();
        assert_eq!(texts, vec!["И", "чё,", "она", "прям"]);

        let utts = split_into_utterances(words, "И чё, она прям", 0.0, 2.0, "mic", 0.95);
        assert_eq!(utts.len(), 1);
        assert_eq!(utts[0].text, "И чё, она прям");
    }

    #[test]
    fn tokens_to_words_handles_standalone_sentencepiece_separator() {
        // Standalone "▁" or trailing space must also break the next token into a new word
        let tokens = vec![
            "▁".to_string(),
            "при".to_string(),
            "вет".to_string(),
            "▁".to_string(),
            "мир".to_string(),
        ];
        let timestamps = vec![0.1f32, 0.12, 0.25, 0.35, 0.40];
        let words = tokens_to_words(&tokens, &timestamps, 0.0, 1.0);
        let texts: Vec<&str> = words.iter().map(|w| w.text.trim()).collect();
        assert_eq!(texts, vec!["привет", "мир"]);
    }

    #[test]
    fn speaker_aware_dp_chunking_splits_at_speaker_change() {
        // Один 16-секундный спан без больших пауз, но на 8.0 с происходит смена спикера.
        // Без speaker_boundaries он пошёл бы единым чанком (< 22 с); с speaker_boundaries
        // DP должен разделить его ровно по границе смены спикера ~8.0 с.
        let sr = TARGET_SAMPLE_RATE as usize;
        let mut pcm = vec![0.18f32; 18 * sr];
        // Небольшое затухание вокруг 8.0 с, как при смене говорящего
        for s in &mut pcm[(sr * 79 / 10)..(sr * 81 / 10)] {
            *s = 0.01;
        }
        let chunks = build_smart_chunks_with_speakers(
            vec![(0.5, 16.5)],
            &pcm,
            ModelFamily::GigaAm.chunk_profile(),
            &[8.0],
        );
        assert_eq!(chunks.len(), 2, "expected split at speaker change, got {chunks:?}");
        assert!(
            (chunks[0].end - 8.0).abs() < 0.3,
            "chunk0 end was {}",
            chunks[0].end
        );
        assert!(
            (chunks[1].start - 8.0).abs() < 0.3,
            "chunk1 start was {}",
            chunks[1].start
        );
    }

    #[test]
    fn select_hybrid_beam_candidates_picks_low_conf_and_caps_ratio() {
        let pcm = vec![0.1f32; TARGET_SAMPLE_RATE as usize * 10];
        let mut items = Vec::new();
        let mut results = Vec::new();
        for i in 0..10 {
            let chunk = VadChunk {
                start: 0.0,
                end: 8.0,
                samples: &pcm[..(TARGET_SAMPLE_RATE as usize * 8)],
                keep_from: None,
                keep_until: None,
            };
            items.push(("sys".to_string(), i, chunk));
            // 0 и 1 — низкая уверенность (prio 0), 2 — длинный без пунктуации (prio 1), остальные уверенные с точкой
            let (conf, text) = match i {
                0 => (0.62, "сложный кусок."),
                1 => (0.71, "ещё один нечёткий."),
                2 => (0.91, "длинная фраза без знаков препинания вообще"),
                3 => (0.85, "термин с hotwords."),
                _ => (0.95, "Всё отлично и понятно."),
            };
            results.push(Some(DecodedChunk {
                start: 0.0,
                end: 8.0,
                text: text.to_string(),
                words: Vec::new(),
                avg_conf: conf,
                keep_from: None,
                keep_until: None,
            }));
        }
        // 35% от 10 = 3 кандидата максимум -> должны выбрать [0, 1, 2] (приоритеты 0, 0, 1), а не 3 (приоритет 2)
        let picked = select_hybrid_beam_candidates(&items, &results, true);
        assert_eq!(picked, vec![0, 1, 2]);
    }

    #[test]
    #[ignore = "требует установленную модель GigaAM-v4 в Application Support/meet/models"]
    fn smoke_real_gigaam_hotwords_beam_search() {
        let home = std::env::var("HOME").unwrap();
        let models_dir = PathBuf::from(home).join("Library/Application Support/meet/models");
        if !models_dir.is_dir() {
            return;
        }
        let engine = AsrEngine::load(&models_dir, "gigaam-v4", "ru").expect("load gigaam");
        let hw = "# Тест\nSmart Monitor\nOpenSearch\nВолгаБлоб\nСмайлик 🚀\nGigaAM :2.0\n";
        let tokenized = tokenize_hotwords(hw, &engine.tokens_vocab);
        assert_eq!(tokenized.len(), 4, "got: {tokenized:?}");
        // Прогоняем 1 с аудио в режиме Beam с hotwords — убеждаемся, что sherpa-onnx принимает hotwords_file + modified_beam_search
        let pcm = vec![0.02f32; TARGET_SAMPLE_RATE as usize];
        let inp = TrackAsrInput {
            track: "sys",
            pcm: &pcm,
            spans: vec![(0.0, 1.0)],
            speaker_boundaries: &[],
        };
        let _ = engine.transcribe_tracks_with_options(
            &[inp],
            Some(hw),
            DecodingMode::Beam,
            None,
            |_, _| {},
        );
        let cache = engine.beam_cache.lock().unwrap();
        let cached = cache.as_ref().expect("beam recognizer must be cached");
        assert_ne!(cached.hotwords_hash, 0, "hotwords recognizer must be active");
        assert!(cached.hotwords_temp_file.is_some());
    }

    #[test]
    #[ignore = "требует установленную модель gigaam-v4-ctc и MEET_TEST_AUDIO"]
    fn smoke_real_gigaam_v4_ctc_spaces() {
        let home = std::env::var("HOME").unwrap();
        let models_dir = PathBuf::from(home).join("Library/Application Support/meet/models");
        let audio_path = PathBuf::from(std::env::var("MEET_TEST_AUDIO").expect("set MEET_TEST_AUDIO"));
        let pcm = crate::audio::decode_to_mono_16k(&audio_path).expect("decode audio");
        let engine = AsrEngine::load(&models_dir, "gigaam-v4-ctc", "ru").expect("load gigaam-v4-ctc");
        let segs = engine.transcribe_pcm(&pcm, "mic", None, |_, _| {});
        for s in &segs {
            println!("[{:.2}-{:.2}] {}", s.start, s.end, s.text);
        }
        assert!(!segs.is_empty(), "expected non-empty transcription");
        assert!(
            segs.iter().any(|s| s.text.contains(' ')),
            "expected spaces between words, got: {segs:?}"
        );
    }
}
