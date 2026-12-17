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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use thiserror::Error;
use uuid::Uuid;

const SEGMENT_GAP_S: f64 = 1.5;
const VAD_PAD_S: f64 = 0.12;
const RNNT_PREFIX_SILENCE_S: f64 = 0.15;
const RNNT_PREFIX_SILENCE_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize * 15) / 100; // 0.15 s
const RNNT_TAIL_SILENCE_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize * 4) / 10; // 0.4 s
const RMS_VALLEY_WIN_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize * 20) / 100; // 200 ms
const RMS_VALLEY_HOP_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize * 2) / 100; // 20 ms
const OVERLAP_HALF_S: f64 = 0.25; // 0.5 s total overlap
const HOTWORDS_SCORE_DEFAULT: f32 = 1.2;
const HOTWORDS_MAX_ACTIVE_PATHS: i32 = 4;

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
    is_whisper: bool,
    supports_hotwords: bool,
    tokens_vocab: HashMap<String, usize>,
    model_threads_override: Option<i32>,
    vad: VoiceActivityDetector,
    mic_vad: Mutex<Option<VoiceActivityDetector>>,
    recognizer_cache: Mutex<CachedRecognizer>,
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
        let is_whisper = matches!(
            model_id,
            MODEL_WHISPER_TURBO_RU
                | MODEL_WHISPER_TURBO
                | MODEL_WHISPER_LARGE_V3
                | MODEL_WHISPER_MEDIUM
        );
        // Контекстный boosting (modified_beam_search + hotwords) поддерживается для GigaAM RNN-T
        let supports_hotwords = matches!(model_id, MODEL_GIGAAM_V4 | MODEL_GIGAAM_V3);
        let tokens_vocab = if supports_hotwords {
            let enc = model_path(models_dir, model_id)?;
            let dir = enc.parent().unwrap();
            load_tokens_vocab(&dir.join("tokens.txt")).unwrap_or_default()
        } else {
            HashMap::new()
        };

        // Если переданы initial_hotwords — сразу готовим временный файл hotwords,
        // чтобы не загружать 248 МБ ONNX-модель дважды подряд.
        let mut init_hw_hash = 0u64;
        let mut init_hw_file: Option<PathBuf> = None;
        if supports_hotwords {
            if let Some(raw_hw) = initial_hotwords {
                let lines = tokenize_hotwords(raw_hw, &tokens_vocab);
                if !lines.is_empty() {
                    let content = lines.join("\n");
                    let hash = fnv1a_64(content.as_bytes()).max(1);
                    let tmp_path = std::env::temp_dir().join(format!(
                        "meet-hotwords-{}-{hash:016x}.txt",
                        Uuid::new_v4().simple()
                    ));
                    if fs::write(&tmp_path, content).is_ok() {
                        init_hw_hash = hash;
                        init_hw_file = Some(tmp_path);
                    }
                }
            }
        }

        let requested = normalize_provider(provider);
        let (recognizer, active_provider) = if requested != "cpu" {
            match build_recognizer(
                models_dir,
                preset,
                language,
                &requested,
                init_hw_file.as_deref(),
                model_threads_override,
            ) {
                Ok(rec) => (rec, requested),
                Err(_) => (
                    build_recognizer(
                        models_dir,
                        preset,
                        language,
                        "cpu",
                        init_hw_file.as_deref(),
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
                    init_hw_file.as_deref(),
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
            is_whisper,
            supports_hotwords,
            tokens_vocab,
            model_threads_override,
            vad,
            mic_vad: Mutex::new(None),
            recognizer_cache: Mutex::new(CachedRecognizer {
                recognizer,
                hotwords_hash: init_hw_hash,
                hotwords_temp_file: init_hw_file,
            }),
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
        let spans = self.run_vad(pcm);
        if is_cancelled(cancel) {
            return Err(AsrError::Cancelled);
        }
        let mut by_track = self.transcribe_tracks_with_vad_cancellable(
            &[(track, pcm, spans)],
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
        mut on_progress: F,
    ) -> Result<HashMap<String, Vec<RawSegment>>, AsrError>
    where
        F: FnMut(usize, usize),
    {
        if is_cancelled(cancel) {
            return Err(AsrError::Cancelled);
        }

        // Подготавливаем кэшированный recognizer с токенизированными hotwords (только для GigaAM RNN-T)
        let tokenized_hw = if self.supports_hotwords {
            hotwords
                .map(|raw| tokenize_hotwords(raw, &self.tokens_vocab))
                .filter(|lines| !lines.is_empty())
                .map(|lines| lines.join("\n"))
        } else {
            None
        };
        self.ensure_recognizer_for_hotwords(tokenized_hw.as_deref());

        let mut items: Vec<(String, usize, VadChunk<'_>)> = Vec::new();
        for (track_name, pcm, spans) in tracks {
            if pcm.is_empty() || spans.is_empty() {
                continue;
            }
            let track_chunks = build_vad_chunks(spans.clone(), pcm, 20.0, 0.6);
            for (local_idx, chunk) in track_chunks.into_iter().enumerate() {
                items.push(((*track_name).to_string(), local_idx, chunk));
            }
        }
        let total = items.len();
        if total == 0 {
            return Ok(HashMap::new());
        }

        let cache = self.recognizer_cache.lock().unwrap();
        let recognizer = &cache.recognizer;

        let default_workers = if self.is_whisper {
            if self.provider == "cpu" && perf_cores() >= 6 {
                2
            } else {
                1
            }
        } else if self.provider == "cuda" {
            // На NVIDIA GPU держим 2 параллельных потока декодирования без всплесков VRAM
            2
        } else if cache.hotwords_hash != 0 {
            // При hotwords (beam search) используем до 8 воркеров, но не перегреваем тонкие ноутбуки
            let cap = ((logical_cores() as usize) * 3 / 4).clamp(2, 8);
            cap.min((perf_cores() as usize).max(4))
        } else {
            // В greedy оптимально число P-ядер (2..=10): ускоряет 8–12-ядерные Mac Pro/Max и Ryzen/Core i9
            (perf_cores() as usize).clamp(2, 10)
        };
        let env_workers = std::env::var("MEET_ASR_WORKERS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&w| (1..=16).contains(&w));
        let workers = env_workers.unwrap_or(default_workers).min(total);
        let use_parallel_decode = workers > 1 && total >= 3;

        let mut results_per_item: Vec<Vec<RawSegment>> = vec![Vec::new(); total];

        if use_parallel_decode {
            // LPT-планирование (Longest Processing Time first): самые длинные 15–20 с чанки
            // уходят в работу первыми, чтобы исключить длинный хвост ожидания в конце.
            let mut order: Vec<usize> = (0..total).collect();
            order.sort_by(|&a, &b| items[b].2.samples.len().cmp(&items[a].2.samples.len()));

            let next_pos = std::sync::atomic::AtomicUsize::new(0);
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            let slots: Vec<Mutex<Option<Vec<RawSegment>>>> =
                (0..total).map(|_| Mutex::new(None)).collect();

            std::thread::scope(|s| {
                let next_pos_ref = &next_pos;
                let order_ref = &order;
                let items_ref = &items;
                let slots_ref = &slots;
                let is_whisper = self.is_whisper;
                for _ in 0..workers {
                    let tx_w = tx.clone();
                    s.spawn(move || {
                        let mut padded_buf: Vec<f32> = Vec::new();
                        loop {
                            if is_cancelled(cancel) {
                                break;
                            }
                            let pos = next_pos_ref.fetch_add(1, Ordering::Relaxed);
                            if pos >= total {
                                break;
                            }
                            let idx = order_ref[pos];
                            let (ref track, _, ref chunk) = items_ref[idx];
                            let segs = decode_single_chunk(
                                recognizer,
                                chunk,
                                is_whisper,
                                track,
                                &mut padded_buf,
                            );
                            *slots_ref[idx].lock().unwrap() = Some(segs);
                            let _ = tx_w.send(());
                        }
                    });
                }
                drop(tx);
                let mut done = 0usize;
                while rx.recv().is_ok() {
                    done += 1;
                    on_progress(done, total);
                }
            });

            if is_cancelled(cancel) {
                return Err(AsrError::Cancelled);
            }
            for (idx, slot) in slots.into_iter().enumerate() {
                if let Some(segs) = slot.into_inner().unwrap() {
                    results_per_item[idx] = segs;
                }
            }
        } else {
            let mut padded_buf: Vec<f32> = Vec::new();
            for (idx, (track, _, chunk)) in items.iter().enumerate() {
                if is_cancelled(cancel) {
                    return Err(AsrError::Cancelled);
                }
                results_per_item[idx] = decode_single_chunk(
                    recognizer,
                    chunk,
                    self.is_whisper,
                    track,
                    &mut padded_buf,
                );
                on_progress(idx + 1, total);
            }
        }

        // Собираем результаты по дорожкам, сохраняя строгий хронологический порядок исходных чанков
        let mut out_by_track: HashMap<String, Vec<RawSegment>> = HashMap::new();
        for ((track, _, _), segs) in items.into_iter().zip(results_per_item) {
            out_by_track.entry(track).or_default().extend(segs);
        }
        Ok(out_by_track)
    }

    fn ensure_recognizer_for_hotwords(&self, tokenized: Option<&str>) {
        if !self.supports_hotwords {
            return;
        }
        let desired_hash = match tokenized {
            Some(s) if !s.is_empty() => fnv1a_64(s.as_bytes()).max(1),
            _ => 0,
        };

        let mut cache = self.recognizer_cache.lock().unwrap();
        if cache.hotwords_hash == desired_hash {
            return;
        }

        if desired_hash == 0 {
            if let Ok(rec) = build_recognizer(
                &self.models_dir,
                &self.preset,
                &self.language,
                &self.provider,
                None,
                self.model_threads_override,
            ) {
                if let Some(old) = cache.hotwords_temp_file.take() {
                    let _ = fs::remove_file(old);
                }
                cache.recognizer = rec;
                cache.hotwords_hash = 0;
            }
            return;
        }

        let content = tokenized.unwrap();
        let tmp_path = std::env::temp_dir().join(format!(
            "meet-hotwords-{}-{desired_hash:016x}.txt",
            Uuid::new_v4().simple()
        ));
        if fs::write(&tmp_path, content).is_err() {
            return;
        }

        match build_recognizer(
            &self.models_dir,
            &self.preset,
            &self.language,
            &self.provider,
            Some(&tmp_path),
            self.model_threads_override,
        ) {
            Ok(rec) => {
                if let Some(old) = cache.hotwords_temp_file.replace(tmp_path) {
                    let _ = fs::remove_file(old);
                }
                cache.recognizer = rec;
                cache.hotwords_hash = desired_hash;
            }
            Err(_) => {
                let _ = fs::remove_file(&tmp_path);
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
        let end_s = start_s + pcm_16k.len() as f64 / TARGET_SAMPLE_RATE as f64;
        let chunk = VadChunk {
            start: start_s,
            end: end_s,
            samples: pcm_16k,
            keep_from: None,
            keep_until: None,
        };
        let cache = self.recognizer_cache.lock().unwrap();
        let mut padded_buf = Vec::new();
        decode_single_chunk(
            &cache.recognizer,
            &chunk,
            self.is_whisper,
            track,
            &mut padded_buf,
        )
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
            threshold: 0.45,
            min_silence_duration: 0.65,
            min_speech_duration: 0.25,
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
            threshold: 0.38,
            min_silence_duration: 0.28,
            min_speech_duration: 0.15,
            window_size: 512,
            // Позволяем длинной речи доходить до нашего RMS-valley сплиттера
            // вместо слепого разреза на 20 с посреди слова.
            max_speech_duration: 45.0,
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

fn decode_single_chunk(
    recognizer: &OfflineRecognizer,
    chunk: &VadChunk<'_>,
    is_whisper: bool,
    track: &str,
    padded_buf: &mut Vec<f32>,
) -> Vec<RawSegment> {
    let stream = recognizer.create_stream();
    let prefix_shift_s = if !is_whisper {
        // Добавляем 0.15 с префиксной тишины (чтобы Conformer/RNN-T не съедал первую согласную)
        // и 0.4 с тишины в хвост (чтобы не обрезались финальные слоги и пунктуация).
        padded_buf.clear();
        let total_len =
            RNNT_PREFIX_SILENCE_SAMPLES + chunk.samples.len() + RNNT_TAIL_SILENCE_SAMPLES;
        padded_buf.reserve(total_len);
        padded_buf.resize(RNNT_PREFIX_SILENCE_SAMPLES, 0.0);
        padded_buf.extend_from_slice(chunk.samples);
        padded_buf.resize(total_len, 0.0);
        stream.accept_waveform(TARGET_SAMPLE_RATE as i32, padded_buf);
        RNNT_PREFIX_SILENCE_S
    } else {
        stream.accept_waveform(TARGET_SAMPLE_RATE as i32, chunk.samples);
        0.0
    };
    recognizer.decode(&stream);

    let Some(res) = stream.get_result() else {
        return Vec::new();
    };
    let text = res.text.trim().to_string();
    let has_log_probs = !res.ys_log_probs.is_empty();
    let avg_conf = if !has_log_probs {
        1.0
    } else {
        let mean: f32 = res.ys_log_probs.iter().sum::<f32>() / res.ys_log_probs.len() as f32;
        mean.exp()
    };
    let dur = chunk.end - chunk.start;
    // В modified_beam_search sherpa-onnx не заполняет ys_log_probs (avg_conf == 1.0):
    // защищаемся от коротких шумовых фантомов по RMS самого фрагмента.
    if !has_log_probs && dur < 0.5 && text.split_whitespace().count() <= 1 && !chunk.samples.is_empty()
    {
        let energy: f64 = chunk
            .samples
            .iter()
            .map(|&s| (s as f64) * (s as f64))
            .sum();
        let rms = (energy / chunk.samples.len() as f64).sqrt();
        if rms < 0.012 {
            return Vec::new();
        }
    }
    if text.is_empty() || is_hallucination(&text, avg_conf, dur) {
        return Vec::new();
    }
    let ts = res.timestamps.as_deref().unwrap_or(&[]);
    let durs = res.durations.as_deref().unwrap_or(&[]);
    let mut words =
        tokens_to_words_with_durations(&res.tokens, ts, durs, chunk.start, chunk.end, prefix_shift_s);
    let had_words = !words.is_empty();
    if chunk.keep_from.is_some() || chunk.keep_until.is_some() {
        let lo = chunk.keep_from.unwrap_or(f64::NEG_INFINITY);
        let hi = chunk.keep_until.unwrap_or(f64::INFINITY);
        words.retain(|w| {
            let mid = (w.start + w.end) * 0.5;
            mid >= lo && mid < hi
        });
    }
    if had_words && words.is_empty() {
        return Vec::new();
    }
    split_into_utterances(words, &text, chunk.start, chunk.end, track, avg_conf)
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
                decoding_method: Some(if use_hw {
                    "modified_beam_search".to_string()
                } else {
                    "greedy_search".to_string()
                }),
                max_active_paths: if use_hw {
                    HOTWORDS_MAX_ACTIVE_PATHS
                } else {
                    4
                },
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
            // Пропускаем одиночные короткие чисто-латинские слова <= 3 символов (без явного `:score`),
            // чтобы не тянуть beam search в английский на похожих слогах
            if score_suffix.is_none()
                && parts.len() == 1
                && parts[0].chars().count() <= 3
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
                out.push(formatted);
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

/// Найти самую тихую 120 мс впадину RMS в окне `[win_lo_s, win_hi_s]` внутри сегмента `[seg_lo_s, seg_hi_s]`.
fn find_quietest_rms_valley(
    full_audio: &[f32],
    win_lo_s: f64,
    win_hi_s: f64,
    seg_lo_s: f64,
    seg_hi_s: f64,
) -> Option<f64> {
    let sr = TARGET_SAMPLE_RATE as f64;
    let seg_i0 = ((seg_lo_s * sr).floor() as usize).min(full_audio.len());
    let seg_i1 = ((seg_hi_s * sr).ceil() as usize).min(full_audio.len());
    if seg_i1 <= seg_i0 + RMS_VALLEY_WIN_SAMPLES {
        return None;
    }

    let overall_energy: f64 = full_audio[seg_i0..seg_i1]
        .iter()
        .map(|&x| (x as f64) * (x as f64))
        .sum();
    let overall_rms = (overall_energy / (seg_i1 - seg_i0) as f64).sqrt();

    let lo_i = ((win_lo_s * sr).floor() as usize).min(full_audio.len());
    let hi_i = ((win_hi_s * sr).ceil() as usize).min(full_audio.len());
    if hi_i < lo_i + RMS_VALLEY_WIN_SAMPLES {
        return None;
    }

    let mut best_rms = f64::INFINITY;
    let mut best_center = lo_i;
    let mut pos = lo_i;
    while pos + RMS_VALLEY_WIN_SAMPLES <= hi_i {
        let energy: f64 = full_audio[pos..pos + RMS_VALLEY_WIN_SAMPLES]
            .iter()
            .map(|&x| (x as f64) * (x as f64))
            .sum();
        let rms = (energy / RMS_VALLEY_WIN_SAMPLES as f64).sqrt();
        if rms < best_rms {
            best_rms = rms;
            best_center = pos + RMS_VALLEY_WIN_SAMPLES / 2;
        }
        pos += RMS_VALLEY_HOP_SAMPLES;
    }

    // Считаем впадину тихой, если её RMS заметно ниже общего уровня фрагмента или ниже шумового порога.
    if best_rms < overall_rms * 0.40 || best_rms < 0.015 {
        Some(best_center as f64 / sr)
    } else {
        None
    }
}

fn build_vad_chunks<'a>(
    mut raw: Vec<(f64, f64)>,
    full_audio: &'a [f32],
    max_chunk_s: f64,
    max_gap_s: f64,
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

    // 1. Паддинг ±120 мс вокруг каждого VAD-сегмента, ограниченный серединами пауз между соседями.
    let mut padded: Vec<(f64, f64)> = Vec::with_capacity(raw.len());
    for i in 0..raw.len() {
        let s = raw[i].0.clamp(0.0, audio_dur);
        let e = raw[i].1.clamp(0.0, audio_dur);
        let prev_mid = if i > 0 {
            0.5 * (raw[i - 1].1.clamp(0.0, audio_dur) + s)
        } else {
            0.0
        };
        let next_mid = if i + 1 < raw.len() {
            0.5 * (e + raw[i + 1].0.clamp(0.0, audio_dur))
        } else {
            audio_dur
        };
        let ps = (s - VAD_PAD_S).max(prev_mid).max(0.0);
        let pe = (e + VAD_PAD_S).min(next_mid).min(audio_dur);
        if pe > ps {
            padded.push((ps, pe));
        }
    }

    // 2. Склеиваем близкие речевые фрагменты до `max_chunk_s`.
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (s, e) in padded {
        if let Some(last) = merged.last_mut() {
            if s - last.1 <= max_gap_s && e - last.0 <= max_chunk_s {
                last.1 = last.1.max(e);
                continue;
            }
        }
        merged.push((s, e));
    }

    // 3. Длинные непрерывные фрагменты > 20 с режем по самой тихой 120 мс RMS-впадине в [8 с, 22 с],
    //    либо (если впадины нет) с перекрытием 0.5 с и дедупликацией слов по средней точке.
    let mut spans: Vec<(f64, f64, Option<f64>, Option<f64>)> = Vec::new();
    for (seg_s, seg_e) in merged {
        if seg_e - seg_s <= max_chunk_s {
            spans.push((seg_s, seg_e, None, None));
            continue;
        }
        let mut cur_s = seg_s;
        let mut pending_keep_from: Option<f64> = None;
        while seg_e - cur_s > max_chunk_s {
            let win_lo = cur_s + 8.0;
            let win_hi = (cur_s + 22.0).min(seg_e - 1.5);
            let valley = if win_hi > win_lo + 0.12 {
                find_quietest_rms_valley(
                    full_audio,
                    win_lo,
                    win_hi,
                    cur_s,
                    (cur_s + 22.0).min(seg_e),
                )
            } else {
                None
            };

            if let Some(split_t) = valley {
                // Даже на тихой впадине оставляем перекрытие ±0.25 с и дедуплицируем слова
                // по средней точке `split_t`, чтобы глухие согласные не разрезались пополам.
                let chunk_end = (split_t + OVERLAP_HALF_S).min(seg_e);
                spans.push((cur_s, chunk_end, pending_keep_from, Some(split_t)));
                cur_s = (split_t - OVERLAP_HALF_S).max(cur_s + 0.5);
                pending_keep_from = Some(split_t);
            } else {
                let mid = (cur_s + 19.5).min(seg_e - 1.0);
                let chunk_end = (mid + OVERLAP_HALF_S).min(seg_e);
                spans.push((cur_s, chunk_end, pending_keep_from, Some(mid)));
                cur_s = (mid - OVERLAP_HALF_S).max(cur_s + 0.5);
                pending_keep_from = Some(mid);
            }
        }
        spans.push((cur_s, seg_e, pending_keep_from, None));
    }

    spans
        .into_iter()
        .filter_map(|(s, e, keep_from, keep_until)| {
            let i0 = ((s * sr).floor() as usize).min(full_audio.len());
            let i1 = ((e * sr).ceil() as usize).min(full_audio.len());
            if i1.saturating_sub(i0) < 1600 {
                return None;
            }
            Some(VadChunk {
                start: s,
                end: e,
                samples: &full_audio[i0..i1],
                keep_from,
                keep_until,
            })
        })
        .collect()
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
        let chunks = build_vad_chunks(vec![(0.5, 27.5)], &pcm, 20.0, 0.6);
        assert_eq!(chunks.len(), 2);
        // Padded start by 0.12s -> 0.38s
        assert!((chunks[0].start - 0.38).abs() < 0.02);
        // Split near 14.0s valley with safe ±0.25s overlap and keep_until == keep_from
        let split_t = chunks[0].keep_until.expect("keep_until must be set");
        assert!((split_t - 14.0).abs() < 0.25);
        assert_eq!(chunks[1].keep_from, Some(split_t));
        assert!((chunks[0].end - chunks[1].start - 0.5).abs() < 0.05);
    }

    #[test]
    fn build_vad_chunks_falls_back_to_overlap_when_no_quiet_valley() {
        // 28 s of constant loud audio (no quiet valley)
        let sr = TARGET_SAMPLE_RATE as usize;
        let pcm = vec![0.3f32; 28 * sr];
        let chunks = build_vad_chunks(vec![(0.0, 28.0)], &pcm, 20.0, 0.6);
        assert_eq!(chunks.len(), 2);
        assert!(chunks[0].keep_until.is_some());
        assert_eq!(chunks[0].keep_until, chunks[1].keep_from);
        // Overlap should be ~0.5 s
        let overlap = chunks[0].end - chunks[1].start;
        assert!((overlap - 0.5).abs() < 0.02, "overlap was {overlap}");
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
        // Прогоняем 1 с тишины с hotwords — убеждаемся, что sherpa-onnx принимает hotwords_file + modified_beam_search
        let pcm = vec![0.0f32; TARGET_SAMPLE_RATE as usize];
        let _ = engine.transcribe_pcm(&pcm, "sys", Some(hw), |_, _| {});
        let cache = engine.recognizer_cache.lock().unwrap();
        assert_ne!(cache.hotwords_hash, 0, "hotwords recognizer must be active");
        assert!(cache.hotwords_temp_file.is_some());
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
