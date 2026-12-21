//! Разделение на спикеров (Pyannote Segmentation fp32 + WeSpeaker ResNet34 256-dim),
//! быстрый пост-мердж микрокластеров по центроидам без повторного прохода WeSpeaker,
//! пословная атрибуция спикеров, глобальное узнавание голосов из базы 0.6.x (включая `owner_voice`)
//! и AHC + k-means++ разделение спикера.

use crate::asr::RawSegment;
use crate::audio::TARGET_SAMPLE_RATE;
use crate::models::{model_path, perf_cores, ModelError, MODEL_PYANNOTE_SEG, MODEL_WESPEAKER_R34};
use crate::post::AttributedSegment;
use meet_core::{Segment, VoiceFile};
use serde::{Deserialize, Serialize};
use sherpa_onnx::{
    FastClusteringConfig, OfflineSpeakerDiarization, OfflineSpeakerDiarizationConfig,
    OfflineSpeakerSegmentationModelConfig, OfflineSpeakerSegmentationPyannoteModelConfig,
    SpeakerEmbeddingExtractor, SpeakerEmbeddingExtractorConfig,
};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use thiserror::Error;
use unicode_normalization::UnicodeNormalization;

const MICRO_CLUSTER_MAX_S: f64 = 20.0;
const TINY_CLUSTER_MAX_S: f64 = 6.0;
const GHOST_CLUSTER_MAX_S: f64 = 4.0;
const GHOST_CLUSTER_MAX_S_ROOM: f64 = 5.0;
const MICRO_MERGE_COSINE: f32 = 0.55;
const MICRO_MARGIN_COSINE: f32 = 0.50;
const MICRO_MARGIN_MIN: f32 = 0.12;
const TINY_MERGE_COSINE: f32 = 0.44;
const TINY_MARGIN_COSINE: f32 = 0.38;
const TINY_MARGIN_MIN: f32 = 0.10;
const GHOST_MIN_COSINE: f32 = 0.25;
const SAME_SPEAKER_MERGE_COSINE: f32 = 0.65;
const SAME_SPEAKER_MERGE_COSINE_ROOM: f32 = 0.58;
const VOICE_MARGIN: f32 = 0.05;
const OWNER_VOICE_EXTRA_THRESHOLD: f32 = 0.04;
const ONE_WORD_FLIP_MAX_S: f64 = 0.4;
const RNNT_EMISSION_LAG_S: f64 = 0.08;
const BOUNDARY_PAUSE_MAX_S: f64 = 0.25;
const OVERLAP_RATIO_THRESHOLD: f64 = 0.40;

const DEFAULT_WINDOW_SHIFT_RATIO: f32 = 0.20;
const DEFAULT_CLUSTERING_THRESHOLD: f32 = 0.62;
const ROOM_CLUSTERING_THRESHOLD: f32 = 0.66;
const COMPACT_MERGE_GAP_S: f64 = 1.0;
const COMPACT_ISLAND_PAD_S: f64 = 0.25;
const COMPACT_SEPARATOR_S: f64 = 0.5;
const COMPACT_MIN_SAVING_RATIO: f64 = 0.92;
const CENTROID_CLIP_MAX_S: f64 = 6.0;
const CENTROID_CLIP_TARGET_S: f64 = 4.5;
const CENTROID_TOTAL_MAX_S: f64 = 24.0;

#[derive(Debug, Error)]
pub enum DiarError {
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error("Не удалось инициализировать модель диаризации: {0}")]
    Init(String),
    #[error("Ошибка выполнения диаризации")]
    RunFailed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiarTurn {
    pub start: f64,
    pub end: f64,
    pub speaker: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpeakerCluster {
    pub label: String,
    pub display: String,
    pub embedding: Vec<f32>,
}

#[derive(Debug, Clone)]
pub struct DiarizationResult {
    pub turns: Vec<DiarTurn>,
    pub clusters: Vec<SpeakerCluster>,
    pub label_to_display: HashMap<i32, String>,
    pub centroids: HashMap<i32, Vec<f32>>,
}

#[derive(Debug, Clone)]
pub struct DiarizeOptions {
    pub voice_threshold: f32,
    pub owner_name: Option<String>,
    /// Явное число спикеров (`--speakers N`); `None` — автоопределение.
    pub num_speakers: Option<i32>,
    /// Очная встреча в один микрофон без системной дорожки: более агрессивное слияние
    /// кластеров и поглощение коротких призрачных осколков.
    pub is_room_only: bool,
}

impl Default for DiarizeOptions {
    fn default() -> Self {
        Self {
            voice_threshold: 0.72,
            owner_name: None,
            num_speakers: None,
            is_room_only: false,
        }
    }
}

pub struct Diarizer {
    diar: OfflineSpeakerDiarization,
    extractor: SpeakerEmbeddingExtractor,
    provider: String,
    seg_path: std::path::PathBuf,
    emb_path: std::path::PathBuf,
    seg_provider: String,
    emb_provider: String,
}

impl Diarizer {
    /// Загрузить модели диаризации на CPU (откалиброванные `window_shift_ratio = 0.15`, `threshold = 0.58`).
    pub fn load(models_dir: &Path) -> Result<Self, DiarError> {
        Self::load_with_provider(models_dir, "cpu")
    }

    /// Загрузить модели диаризации с указанным ONNX-провайдером (`"cpu"`, `"coreml"`, `"cuda"`).
    /// При ошибке инициализации ускорителя прозрачно откатывается на `"cpu"`.
    pub fn load_with_provider(models_dir: &Path, provider: &str) -> Result<Self, DiarError> {
        Self::load_with_providers(models_dir, provider, provider)
    }

    /// Загрузить модели диаризации с отдельными провайдерами для Pyannote segmentation и WeSpeaker embedding.
    pub fn load_with_providers(
        models_dir: &Path,
        seg_provider: &str,
        emb_provider: &str,
    ) -> Result<Self, DiarError> {
        let seg_path = model_path(models_dir, MODEL_PYANNOTE_SEG)?;
        let emb_path = model_path(models_dir, MODEL_WESPEAKER_R34)?;
        let seg = normalize_diar_provider(seg_provider);
        let emb = normalize_diar_provider(emb_provider);

        if seg != "cpu" || emb != "cpu" {
            if let Ok(d) = try_create_diarizer(&seg_path, &emb_path, &seg, &emb) {
                return Ok(d);
            }
            if seg != "cpu" && emb != "cpu" {
                if let Ok(d) = try_create_diarizer(&seg_path, &emb_path, "cpu", &emb) {
                    return Ok(d);
                }
                if let Ok(d) = try_create_diarizer(&seg_path, &emb_path, &seg, "cpu") {
                    return Ok(d);
                }
            }
            return try_create_diarizer(&seg_path, &emb_path, "cpu", "cpu");
        }

        try_create_diarizer(&seg_path, &emb_path, "cpu", "cpu")
    }

    pub fn provider(&self) -> &str {
        &self.provider
    }

    /// Используется ли аппаратный ускоритель GPU/ANE (CoreML на macOS или CUDA на Windows/Linux).
    pub fn uses_gpu(&self) -> bool {
        self.provider.contains("coreml") || self.provider.contains("cuda")
    }

    /// Выполнить диаризацию `sys` дорожки, слить короткие микрокластеры и сопоставить с `voices_dir`.
    pub fn diarize<F>(
        &self,
        pcm: &[f32],
        voices_dir: &Path,
        voice_threshold: f32,
        on_progress: F,
    ) -> Result<DiarizationResult, DiarError>
    where
        F: FnMut(i32, i32),
    {
        self.diarize_with_options(
            pcm,
            voices_dir,
            &DiarizeOptions {
                voice_threshold,
                owner_name: None,
                num_speakers: None,
                is_room_only: false,
            },
            on_progress,
        )
    }

    /// Выполнить диаризацию `sys` дорожки с расширенными параметрами (включая `owner_name` для `_owner/owner.json`).
    pub fn diarize_with_options<F>(
        &self,
        pcm: &[f32],
        voices_dir: &Path,
        opts: &DiarizeOptions,
        on_progress: F,
    ) -> Result<DiarizationResult, DiarError>
    where
        F: FnMut(i32, i32),
    {
        self.diarize_with_vad(pcm, None, voices_dir, opts, on_progress)
    }

    /// Выполнить диаризацию `sys` дорожки, используя уже вычисленные Silero VAD интервалы речи
    /// для вырезания длинной тишины перед Pyannote (ускоряет диаризацию на 35–55% без потери качества).
    pub fn diarize_with_vad<F>(
        &self,
        pcm: &[f32],
        speech_spans: Option<&[(f64, f64)]>,
        voices_dir: &Path,
        opts: &DiarizeOptions,
        on_progress: F,
    ) -> Result<DiarizationResult, DiarError>
    where
        F: FnMut(i32, i32),
    {
        if pcm.is_empty() {
            return Ok(DiarizationResult {
                turns: Vec::new(),
                clusters: Vec::new(),
                label_to_display: HashMap::new(),
                centroids: HashMap::new(),
            });
        }

        let compacted = speech_spans.and_then(|spans| compact_pcm_for_diarization(pcm, spans));
        let work_pcm: &[f32] = match &compacted {
            Some((buf, _)) => buf.as_slice(),
            None => pcm,
        };

        // Если задано явное число спикеров (--speakers N) или это очная встреча (`is_room_only`),
        // меняем конфиг кластеризации на месте через `set_config` без повторной загрузки моделей с диска.
        let custom_clusters = opts.num_speakers.filter(|&n| n > 0);
        let needs_custom_cfg = custom_clusters.is_some() || opts.is_room_only;
        if needs_custom_cfg {
            let threshold = if opts.is_room_only {
                ROOM_CLUSTERING_THRESHOLD
            } else {
                DEFAULT_CLUSTERING_THRESHOLD
            };
            let cfg = build_diar_config_with_threshold(
                &self.seg_path,
                &self.emb_path,
                &self.seg_provider,
                &self.emb_provider,
                custom_clusters.unwrap_or(-1),
                threshold,
            );
            self.diar.set_config(&cfg);
        }

        let proc_res = self.diar.process_with_callback(work_pcm, on_progress);

        if needs_custom_cfg {
            let default_cfg = build_diar_config(
                &self.seg_path,
                &self.emb_path,
                &self.seg_provider,
                &self.emb_provider,
                -1,
            );
            self.diar.set_config(&default_cfg);
        }

        let res = proc_res.ok_or(DiarError::RunFailed)?;

        let work_turns: Vec<DiarTurn> = res
            .sort_by_start_time()
            .into_iter()
            .map(|s| DiarTurn {
                start: s.start as f64,
                end: s.end as f64,
                speaker: s.speaker,
            })
            .collect();

        // 1. Один проход WeSpeaker по сжатой/исходной дорожке: считаем 256-dim центроиды и веса
        let (centroids, weights) = self.compute_cluster_centroids(work_pcm, &work_turns);

        let turns = match &compacted {
            Some((_, islands)) => remap_turns_from_compact(work_turns, islands),
            None => work_turns,
        };

        Ok(finalize_diarization(
            turns,
            centroids,
            weights,
            voices_dir,
            opts.voice_threshold,
            opts.owner_name.as_deref(),
            opts.is_room_only,
        ))
    }

    fn compute_cluster_centroids(
        &self,
        pcm: &[f32],
        turns: &[DiarTurn],
    ) -> (HashMap<i32, Vec<f32>>, HashMap<i32, f64>) {
        let mut by_spk: HashMap<i32, Vec<&DiarTurn>> = HashMap::new();
        for t in turns {
            by_spk.entry(t.speaker).or_default().push(t);
        }

        // Сначала планируем чистые клипы для всех спикеров, затем извлекаем эмбеддинги параллельно на CPU.
        let mut jobs: Vec<(i32, usize, usize, f64)> = Vec::new();
        for (spk_id, list) in by_spk {
            // 1. Вычитаем пересечения с другими спикерами, чтобы не загрязнять центроид нахлёстами
            let mut solo_spans: Vec<(f64, f64)> = Vec::new();
            for t in &list {
                solo_spans.extend(subtract_overlaps(t, turns));
            }
            let solo_total: f64 = solo_spans.iter().map(|(s, e)| (e - s).max(0.0)).sum();
            let spans: Vec<(f64, f64)> = if solo_total >= 0.8 {
                solo_spans
            } else {
                list.iter().map(|t| (t.start, t.end)).collect()
            };

            // 2. Режем длинные отрезки (> 6 с) на чистые клипы 4–6 с и сортируем по длительности
            let mut clips: Vec<(f64, f64)> = Vec::new();
            for (s, e) in spans {
                let dur = e - s;
                if dur <= CENTROID_CLIP_MAX_S {
                    clips.push((s, e));
                } else {
                    let mut cur = s;
                    while cur < e {
                        let rem = e - cur;
                        let step = if rem <= CENTROID_CLIP_MAX_S {
                            rem
                        } else {
                            CENTROID_CLIP_TARGET_S
                        };
                        clips.push((cur, (cur + step).min(e)));
                        cur += step;
                    }
                }
            }
            clips.sort_by(|a, b| {
                (b.1 - b.0)
                    .partial_cmp(&(a.1 - a.0))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });

            // Сначала берём чистые клипы >= 0.8 с; если их нет — фолбэк на >= 0.35 с
            let min_dur = if clips.iter().any(|(s, e)| (e - s) >= 0.8) {
                0.8
            } else {
                0.35
            };
            let min_samples = (min_dur * TARGET_SAMPLE_RATE as f64) as usize;
            let mut planned_s = 0.0f64;

            for (s, e) in clips {
                let dur = e - s;
                if dur < min_dur {
                    continue;
                }
                let i0 = ((s * TARGET_SAMPLE_RATE as f64).floor() as usize).min(pcm.len());
                let i1 = ((e * TARGET_SAMPLE_RATE as f64).ceil() as usize).min(pcm.len());
                if i1 <= i0 + min_samples.min(5600) {
                    continue;
                }
                jobs.push((spk_id, i0, i1, dur.min(CENTROID_CLIP_MAX_S)));
                planned_s += dur;
                if planned_s >= CENTROID_TOTAL_MAX_S {
                    break;
                }
            }
        }

        if jobs.is_empty() {
            return (HashMap::new(), HashMap::new());
        }

        // На CPU извлекаем эмбеддинги параллельно (до 4 потоков), на GPU/ANE — в 1 поток без конкуренции
        let total = jobs.len();
        let workers = if self.uses_gpu() {
            1
        } else {
            (perf_cores() as usize).clamp(1, 4).min(total)
        };
        let results: Vec<std::sync::Mutex<Option<Vec<f32>>>> =
            (0..total).map(|_| std::sync::Mutex::new(None)).collect();

        if workers > 1 && total >= 3 {
            let next_idx = std::sync::atomic::AtomicUsize::new(0);
            std::thread::scope(|s| {
                for _ in 0..workers {
                    let next_ref = &next_idx;
                    let jobs_ref = &jobs;
                    let res_ref = &results;
                    s.spawn(move || loop {
                        let idx = next_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if idx >= total {
                            break;
                        }
                        let (_, i0, i1, _) = jobs_ref[idx];
                        let emb = self.extract_embedding(&pcm[i0..i1]);
                        *res_ref[idx].lock().unwrap() = emb;
                    });
                }
            });
        } else {
            for (idx, &(_, i0, i1, _)) in jobs.iter().enumerate() {
                *results[idx].lock().unwrap() = self.extract_embedding(&pcm[i0..i1]);
            }
        }

        let mut grouped: HashMap<i32, (Vec<Vec<f32>>, Vec<f64>)> = HashMap::new();
        for ((spk_id, _, _, w), slot) in jobs.into_iter().zip(results) {
            if let Some(emb) = slot.into_inner().unwrap() {
                let entry = grouped.entry(spk_id).or_default();
                entry.0.push(emb);
                entry.1.push(w);
            }
        }

        let mut centroids = HashMap::new();
        let mut weights = HashMap::new();
        for (spk_id, (clip_embs, clip_weights)) in grouped {
            let weight_sum: f64 = clip_weights.iter().sum();
            if clip_embs.is_empty() || weight_sum <= 0.0 {
                continue;
            }
            // При ≥ 3 клипах используем робастный центроид с отсечением выбросов (кашель, смех, остатки нахлёста)
            let centroid = if clip_embs.len() >= 3 {
                compute_clean_centroid(&clip_embs)
            } else {
                None
            }
            .unwrap_or_else(|| {
                let mut acc = vec![0.0f32; clip_embs[0].len()];
                for (emb, &w) in clip_embs.iter().zip(&clip_weights) {
                    let wf = w as f32;
                    for (a, &v) in acc.iter_mut().zip(emb) {
                        *a += v * wf;
                    }
                }
                l2_normalize(&mut acc);
                acc
            });

            centroids.insert(spk_id, centroid);
            weights.insert(spk_id, weight_sum);
        }
        (centroids, weights)
    }

    pub fn extract_embedding(&self, samples: &[f32]) -> Option<Vec<f32>> {
        let stream = self.extractor.create_stream()?;
        stream.accept_waveform(TARGET_SAMPLE_RATE as i32, samples);
        stream.input_finished();
        if !self.extractor.is_ready(&stream) {
            return None;
        }
        let mut emb = self.extractor.compute(&stream)?;
        l2_normalize(&mut emb);
        Some(emb)
    }
}

/// Извлечь отсортированный список моментов смены спикера (секунды) из ходов диаризации `DiarTurn`
/// для Speaker-Aware DP-нарезки ASR.
pub fn extract_speaker_boundaries(turns: &[DiarTurn]) -> Vec<f64> {
    if turns.len() < 2 {
        return Vec::new();
    }
    let mut sorted: Vec<&DiarTurn> = turns
        .iter()
        .filter(|t| (t.end - t.start) >= 0.7)
        .collect();
    sorted.sort_by(|a, b| {
        a.start
            .partial_cmp(&b.start)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut out: Vec<f64> = Vec::new();
    for pair in sorted.windows(2) {
        let prev = pair[0];
        let cur = pair[1];
        if prev.speaker == cur.speaker {
            continue;
        }
        // Берём середину паузы между спикерами (или точку стыка при нахлёсте)
        let boundary = if cur.start >= prev.end {
            0.5 * (prev.end + cur.start)
        } else {
            cur.start
        };
        if out.last().is_none_or(|&last| (boundary - last).abs() >= 0.6) {
            out.push(boundary);
        }
    }
    out
}

fn normalize_diar_provider(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "cpu" => "cpu".to_string(),
        "coreml" | "metal" | "mps" => "coreml".to_string(),
        "cuda" => "cuda".to_string(),
        "directml" | "dml" => "directml".to_string(),
        other => other.to_string(),
    }
}

/// Вычесть из интервала `target` все пересекающиеся интервалы других спикеров,
/// оставив только чистую solo-речь для извлечения WeSpeaker-центроида.
fn subtract_overlaps(target: &DiarTurn, all_turns: &[DiarTurn]) -> Vec<(f64, f64)> {
    let mut others: Vec<(f64, f64)> = all_turns
        .iter()
        .filter(|t| t.speaker != target.speaker && t.end > target.start && t.start < target.end)
        .map(|t| (t.start.max(target.start), t.end.min(target.end)))
        .collect();
    if others.is_empty() {
        return vec![(target.start, target.end)];
    }
    others.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut solo = Vec::new();
    let mut cur = target.start;
    for (os, oe) in others {
        if os > cur {
            solo.push((cur, os));
        }
        if oe > cur {
            cur = oe;
        }
        if cur >= target.end {
            break;
        }
    }
    if cur < target.end {
        solo.push((cur, target.end));
    }
    solo
}

fn build_diar_config(
    seg_path: &Path,
    emb_path: &Path,
    seg_provider: &str,
    emb_provider: &str,
    num_clusters: i32,
) -> OfflineSpeakerDiarizationConfig {
    build_diar_config_with_threshold(
        seg_path,
        emb_path,
        seg_provider,
        emb_provider,
        num_clusters,
        DEFAULT_CLUSTERING_THRESHOLD,
    )
}

fn build_diar_config_with_threshold(
    seg_path: &Path,
    emb_path: &Path,
    seg_provider: &str,
    emb_provider: &str,
    num_clusters: i32,
    clustering_threshold: f32,
) -> OfflineSpeakerDiarizationConfig {
    let cores = perf_cores();
    let emb_is_gpu = emb_provider == "coreml" || emb_provider == "cuda";
    let seg_threads = if emb_is_gpu {
        (cores / 2).clamp(1, 2)
    } else {
        cores
    };
    let emb_threads = if emb_is_gpu { 1 } else { cores };
    let shift_ratio = std::env::var("MEET_DIAR_SHIFT")
        .ok()
        .and_then(|v| v.parse::<f32>().ok())
        .filter(|&x| (0.1..=0.5).contains(&x))
        .unwrap_or(DEFAULT_WINDOW_SHIFT_RATIO);
    OfflineSpeakerDiarizationConfig {
        segmentation: OfflineSpeakerSegmentationModelConfig {
            pyannote: OfflineSpeakerSegmentationPyannoteModelConfig {
                model: Some(seg_path.to_string_lossy().into_owned()),
                window_shift_ratio: shift_ratio,
            },
            num_threads: seg_threads,
            debug: false,
            provider: Some(seg_provider.to_string()),
        },
        embedding: SpeakerEmbeddingExtractorConfig {
            model: Some(emb_path.to_string_lossy().into_owned()),
            num_threads: emb_threads,
            debug: false,
            provider: Some(emb_provider.to_string()),
        },
        clustering: FastClusteringConfig {
            num_clusters,
            threshold: clustering_threshold,
            compute_confidence: false,
        },
        min_duration_on: 0.3,
        min_duration_off: 0.5,
    }
}

fn create_offline_diarizer(
    seg_path: &Path,
    emb_path: &Path,
    seg_provider: &str,
    emb_provider: &str,
    num_clusters: i32,
) -> Result<OfflineSpeakerDiarization, DiarError> {
    let cfg = build_diar_config(seg_path, emb_path, seg_provider, emb_provider, num_clusters);
    OfflineSpeakerDiarization::create(&cfg).ok_or_else(|| {
        DiarError::Init(format!(
            "OfflineSpeakerDiarization (seg={seg_provider}, emb={emb_provider}, clusters={num_clusters})"
        ))
    })
}

fn try_create_diarizer(
    seg_path: &Path,
    emb_path: &Path,
    seg_provider: &str,
    emb_provider: &str,
) -> Result<Diarizer, DiarError> {
    let cores = perf_cores();
    let emb_is_gpu = emb_provider == "coreml" || emb_provider == "cuda";
    let emb_threads = if emb_is_gpu { 1 } else { cores };
    let diar = create_offline_diarizer(seg_path, emb_path, seg_provider, emb_provider, -1)?;

    let ext_cfg = SpeakerEmbeddingExtractorConfig {
        model: Some(emb_path.to_string_lossy().into_owned()),
        num_threads: emb_threads,
        debug: false,
        provider: Some(emb_provider.to_string()),
    };
    let extractor = SpeakerEmbeddingExtractor::create(&ext_cfg)
        .ok_or_else(|| DiarError::Init(format!("SpeakerEmbeddingExtractor ({emb_provider})")))?;

    Ok(Diarizer {
        diar,
        extractor,
        provider: format!("seg:{seg_provider}+emb:{emb_provider}"),
        seg_path: seg_path.to_path_buf(),
        emb_path: emb_path.to_path_buf(),
        seg_provider: seg_provider.to_string(),
        emb_provider: emb_provider.to_string(),
    })
}

#[derive(Debug, Clone)]
pub(crate) struct CompactIsland {
    pub compact_start: f64,
    pub compact_end: f64,
    pub orig_start: f64,
    pub orig_end: f64,
}

/// Вырезать длинные участки тишины из `pcm` по VAD-интервалам, вставив между речевыми
/// «островами» чистый разделитель 0.6 с (чтобы Pyannote гарантированно разрывал реплики).
/// Возвращает `None`, если экономия меньше 15% (тогда проще прогнать исходный буфер без копий).
pub(crate) fn compact_pcm_for_diarization(
    pcm: &[f32],
    speech_spans: &[(f64, f64)],
) -> Option<(Vec<f32>, Vec<CompactIsland>)> {
    if pcm.is_empty() || speech_spans.is_empty() {
        return None;
    }
    let sr = TARGET_SAMPLE_RATE as f64;
    let total_dur = pcm.len() as f64 / sr;

    let mut sorted: Vec<(f64, f64)> = speech_spans
        .iter()
        .filter_map(|&(s, e)| {
            let s0 = (s - COMPACT_ISLAND_PAD_S).clamp(0.0, total_dur);
            let e0 = (e + COMPACT_ISLAND_PAD_S).clamp(0.0, total_dur);
            (e0 > s0 + 0.05).then_some((s0, e0))
        })
        .collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    // Сливаем близкие острова с паузой < 1.5 с, сохраняя естественный ритм диалога
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(sorted.len());
    for (s, e) in sorted {
        if let Some(last) = merged.last_mut() {
            if s - last.1 <= COMPACT_MERGE_GAP_S {
                last.1 = last.1.max(e);
                continue;
            }
        }
        merged.push((s, e));
    }

    let sep_samples = (COMPACT_SEPARATOR_S * sr).round() as usize;
    let est_samples: usize = merged
        .iter()
        .map(|&(s, e)| {
            let i0 = ((s * sr).floor() as usize).min(pcm.len());
            let i1 = ((e * sr).ceil() as usize).min(pcm.len());
            i1.saturating_sub(i0)
        })
        .sum::<usize>()
        + sep_samples * merged.len();

    if est_samples as f64 >= pcm.len() as f64 * COMPACT_MIN_SAVING_RATIO {
        return None;
    }

    let mut out = Vec::with_capacity(est_samples);
    let mut islands = Vec::with_capacity(merged.len());
    for (idx, (s, e)) in merged.into_iter().enumerate() {
        if idx > 0 {
            out.resize(out.len() + sep_samples, 0.0);
        }
        let i0 = ((s * sr).floor() as usize).min(pcm.len());
        let i1 = ((e * sr).ceil() as usize).min(pcm.len());
        if i1 <= i0 {
            continue;
        }
        let c0 = out.len() as f64 / sr;
        out.extend_from_slice(&pcm[i0..i1]);
        let c1 = out.len() as f64 / sr;
        islands.push(CompactIsland {
            compact_start: c0,
            compact_end: c1,
            orig_start: i0 as f64 / sr,
            orig_end: i1 as f64 / sr,
        });
    }
    // Хвостовая тишина 0.6 с для чистого закрытия последнего окна Pyannote
    out.resize(out.len() + sep_samples, 0.0);

    if islands.is_empty() {
        return None;
    }
    Some((out, islands))
}

/// Перевести интервалы диаризации из сжатого VAD-буфера обратно в исходные таймкоды записи.
pub(crate) fn remap_turns_from_compact(
    turns: Vec<DiarTurn>,
    islands: &[CompactIsland],
) -> Vec<DiarTurn> {
    let mut out = Vec::with_capacity(turns.len());
    for t in turns {
        for isl in islands {
            if isl.compact_end <= t.start {
                continue;
            }
            if isl.compact_start >= t.end {
                break;
            }
            let cs = t.start.max(isl.compact_start);
            let ce = t.end.min(isl.compact_end);
            if ce <= cs + 0.02 {
                continue;
            }
            let os = (isl.orig_start + (cs - isl.compact_start)).min(isl.orig_end);
            let oe = (isl.orig_start + (ce - isl.compact_start)).min(isl.orig_end);
            if oe > os + 0.02 {
                out.push(DiarTurn {
                    start: os,
                    end: oe,
                    speaker: t.speaker,
                });
            }
        }
    }
    out.sort_by(|a, b| {
        a.start
            .partial_cmp(&b.start)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}

/// Пересобрать `DiarizationResult` из кэшированных `turns` и `centroids` (для быстрого `rediarize_recording`
/// при обновлении базы голосов или порога без повторного декодирования аудио).
pub fn build_diarization_result_from_cached(
    turns: Vec<DiarTurn>,
    centroids: HashMap<i32, Vec<f32>>,
    voices_dir: &Path,
    voice_threshold: f32,
    owner_name: Option<&str>,
) -> DiarizationResult {
    let mut weights: HashMap<i32, f64> = HashMap::new();
    for t in &turns {
        *weights.entry(t.speaker).or_insert(0.0) += (t.end - t.start).max(0.0);
    }
    finalize_diarization(
        turns,
        centroids,
        weights,
        voices_dir,
        voice_threshold,
        owner_name,
        false,
    )
}

fn finalize_diarization(
    mut turns: Vec<DiarTurn>,
    mut centroids: HashMap<i32, Vec<f32>>,
    mut weights: HashMap<i32, f64>,
    voices_dir: &Path,
    voice_threshold: f32,
    owner_name: Option<&str>,
    is_room_only: bool,
) -> DiarizationResult {
    // 1. Итеративно сливаем кластеры одного человека (`cos >= 0.65`, для очной встречи `0.58`)
    // с прямым взвешенным пересчётом центроидов (без повторного прохода WeSpeaker!).
    let merge_cos = if is_room_only {
        SAME_SPEAKER_MERGE_COSINE_ROOM
    } else {
        SAME_SPEAKER_MERGE_COSINE
    };
    for _ in 0..4 {
        let sim_merge = merge_similar_clusters_with_threshold(&turns, &centroids, merge_cos);
        if sim_merge.is_empty() {
            break;
        }
        apply_cluster_merge(&mut turns, &mut centroids, &mut weights, &sim_merge);
    }

    let micro_merge = merge_micro_clusters(&turns, &centroids);
    if !micro_merge.is_empty() {
        apply_cluster_merge(&mut turns, &mut centroids, &mut weights, &micro_merge);
    }

    // 2. Загружаем базу голосов и сливаем кластеры, уверенно матчащие одного человека
    let voice_db = load_voice_db(voices_dir);
    let owner_voice = load_owner_voice(voices_dir, owner_name);

    let db_merge = merge_clusters_matching_same_voice(
        &turns,
        &centroids,
        &voice_db,
        voice_threshold,
    );
    if !db_merge.is_empty() {
        apply_cluster_merge(&mut turns, &mut centroids, &mut weights, &db_merge);
    }

    // 3. Поглощаем «призрачные» кластеры (< 4 с для sys / < 5 с для очной встречи, не опознанные по базе голосов),
    // чтобы единичные обрывки не плодили лишних спикеров.
    let ghost_max_s = if is_room_only {
        GHOST_CLUSTER_MAX_S_ROOM
    } else {
        GHOST_CLUSTER_MAX_S
    };
    let ghost_merge =
        absorb_ghost_clusters_with_max(&turns, &centroids, &voice_db, voice_threshold, ghost_max_s);
    if !ghost_merge.is_empty() {
        apply_cluster_merge(&mut turns, &mut centroids, &mut weights, &ghost_merge);
    }

    // Упорядочиваем финальных спикеров по первому появлению
    let mut order: Vec<i32> = Vec::new();
    for t in &turns {
        if !order.contains(&t.speaker) {
            order.push(t.speaker);
        }
    }

    let assigned = assign_voices_global_ex(
        &order,
        &centroids,
        &voice_db,
        owner_voice.as_ref().map(|(n, e)| (n.as_str(), e.as_slice())),
        voice_threshold,
        is_room_only,
    );

    let mut clusters = Vec::new();
    let mut label_to_display = HashMap::new();
    let mut unknown_idx = 0usize;

    for (i, &spk_id) in order.iter().enumerate() {
        let label = format!("SPEAKER_{i:02}");
        let display = match assigned.get(&spk_id) {
            Some(name) => name.clone(),
            None => {
                unknown_idx += 1;
                format!("Спикер {unknown_idx}")
            }
        };
        label_to_display.insert(spk_id, display.clone());
        clusters.push(SpeakerCluster {
            label,
            display,
            embedding: centroids.get(&spk_id).cloned().unwrap_or_default(),
        });
    }

    DiarizationResult {
        turns,
        clusters,
        label_to_display,
        centroids,
    }
}

/// Прямой пересчёт объединённых центроидов как взвешенного по длительности L2-нормализованного среднего
/// уже вычисленных центроидов (выполняется за микросекунды, без повторного WeSpeaker).
pub fn merge_cluster_centroids(
    centroids: &HashMap<i32, Vec<f32>>,
    weights: &HashMap<i32, f64>,
    merge_map: &HashMap<i32, i32>,
) -> HashMap<i32, Vec<f32>> {
    let mut acc_by_target: HashMap<i32, Vec<f32>> = HashMap::new();
    for (&spk_id, emb) in centroids {
        if emb.is_empty() {
            continue;
        }
        let target = merge_map.get(&spk_id).copied().unwrap_or(spk_id);
        let w = weights.get(&spk_id).copied().unwrap_or(1.0).max(0.1) as f32;
        let entry = acc_by_target
            .entry(target)
            .or_insert_with(|| vec![0.0f32; emb.len()]);
        if entry.len() == emb.len() {
            for (a, &v) in entry.iter_mut().zip(emb) {
                *a += v * w;
            }
        }
    }
    for vec in acc_by_target.values_mut() {
        l2_normalize(vec);
    }
    acc_by_target
}

/// Извлечь нормализованный 256-dim WeSpeaker-вектор из произвольного 16 кГц фрагмента («Мой голос»).
pub fn extract_voice_embedding(models_dir: &Path, pcm_16k: &[f32]) -> Result<Vec<f32>, DiarError> {
    let mut batch = extract_voice_embeddings_batch(models_dir, &[(0, pcm_16k)])?;
    batch.pop().map(|(_, v)| v).ok_or(DiarError::RunFailed)
}

/// Рекомендуемый ONNX-провайдер по умолчанию для WeSpeaker ResNet34 на текущей платформе.
pub fn default_embedding_provider() -> &'static str {
    if cfg!(target_os = "macos") {
        "coreml"
    } else {
        "cpu"
    }
}

/// Пакетно извлечь 256-dim WeSpeaker-векторы для набора фрагментов за одну загрузку ONNX-модели.
pub fn extract_voice_embeddings_batch(
    models_dir: &Path,
    chunks: &[(usize, &[f32])],
) -> Result<Vec<(usize, Vec<f32>)>, DiarError> {
    let emb_path = model_path(models_dir, MODEL_WESPEAKER_R34)?;
    let preferred = default_embedding_provider();
    let create_with = |prov: &str| {
        let ext_cfg = SpeakerEmbeddingExtractorConfig {
            model: Some(emb_path.to_string_lossy().into_owned()),
            num_threads: perf_cores(),
            debug: false,
            provider: Some(prov.to_string()),
        };
        SpeakerEmbeddingExtractor::create(&ext_cfg)
    };
    let extractor = if preferred != "cpu" {
        create_with(preferred).or_else(|| create_with("cpu"))
    } else {
        create_with("cpu")
    }
    .ok_or_else(|| DiarError::Init("SpeakerEmbeddingExtractor".into()))?;

    let mut out = Vec::with_capacity(chunks.len());
    for &(idx, samples) in chunks {
        if samples.len() < 8000 {
            continue;
        }
        let Some(stream) = extractor.create_stream() else {
            continue;
        };
        stream.accept_waveform(TARGET_SAMPLE_RATE as i32, samples);
        stream.input_finished();
        if !extractor.is_ready(&stream) {
            continue;
        }
        if let Some(mut emb) = extractor.compute(&stream) {
            l2_normalize(&mut emb);
            out.push((idx, emb));
        }
    }
    Ok(out)
}

/// Привязать распознанный сегмент `sys` к спикеру по суммарному перекрытию интервалов.
pub fn assign_speaker_to_segment(seg: &RawSegment, diar: &DiarizationResult) -> String {
    assign_speaker_for_span(seg.start, seg.end, diar)
}

/// Найти ID спикера для интервала `[start, end]` суммируя перекрытия по каждому `speaker_id`
/// (а не по одиночному самому длинному интервалу).
fn assign_speaker_id_for_span(start: f64, end: f64, turns: &[DiarTurn]) -> Option<i32> {
    if turns.is_empty() {
        return None;
    }
    let mut overlap_by_spk: HashMap<i32, f64> = HashMap::new();
    let span_is_point = (end - start).abs() <= 1e-4;
    let mid = (start + end) * 0.5;

    for t in turns {
        let ov = if span_is_point {
            if mid >= t.start && mid <= t.end {
                1.0
            } else {
                0.0
            }
        } else {
            t.end.min(end) - t.start.max(start)
        };
        if ov > 0.0 {
            *overlap_by_spk.entry(t.speaker).or_insert(0.0) += ov;
        }
    }

    if let Some((&best_spk, _)) = overlap_by_spk.iter().max_by(|a, b| {
        a.1.partial_cmp(b.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.0.cmp(a.0))
    }) {
        return Some(best_spk);
    }

    // Если нет прямого перекрытия — ищем ближайший интервал в пределах 3 с
    let mut best_spk = None;
    let mut best_dist = 3.0f64;
    for t in turns {
        let dist = if mid < t.start {
            t.start - mid
        } else if mid > t.end {
            mid - t.end
        } else {
            0.0
        };
        if dist < best_dist {
            best_dist = dist;
            best_spk = Some(t.speaker);
        }
    }
    best_spk
}

/// Привязать произвольный временной интервал `[start, end]` к спикеру по суммарному перекрытию диаризации.
pub fn assign_speaker_for_span(start: f64, end: f64, diar: &DiarizationResult) -> String {
    assign_speaker_id_for_span(start, end, &diar.turns)
        .and_then(|id| diar.label_to_display.get(&id).cloned())
        .unwrap_or_else(|| "Собеседник".to_string())
}

/// Проверить, перекрываются ли 2+ различных спикера одновременно более чем на 40% интервала `[start, end]`.
pub fn has_speaker_overlap(start: f64, end: f64, turns: &[DiarTurn]) -> bool {
    let dur = end - start;
    if dur <= 1e-4 || turns.len() < 2 {
        return false;
    }

    // Собираем и сливаем интервалы отдельно по каждому спикеру внутри `[start, end]`.
    let mut by_spk: HashMap<i32, Vec<(f64, f64)>> = HashMap::new();
    for t in turns {
        let s = t.start.max(start);
        let e = t.end.min(end);
        if e > s {
            by_spk.entry(t.speaker).or_default().push((s, e));
        }
    }
    if by_spk.len() < 2 {
        return false;
    }

    // Sweep-line события (+1 / -1) по слитым интервалам каждого спикера
    let mut events: Vec<(f64, i32)> = Vec::new();
    for mut spans in by_spk.into_values() {
        spans.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut merged: Vec<(f64, f64)> = Vec::new();
        for (s, e) in spans {
            if let Some(last) = merged.last_mut() {
                if s <= last.1 {
                    last.1 = last.1.max(e);
                    continue;
                }
            }
            merged.push((s, e));
        }
        for (s, e) in merged {
            events.push((s, 1));
            events.push((e, -1));
        }
    }

    events.sort_by(|a, b| {
        a.0.partial_cmp(&b.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.cmp(&b.1))
    });

    let mut active = 0i32;
    let mut prev_t = start;
    let mut overlap_s = 0.0f64;
    for (t, delta) in events {
        if active >= 2 && t > prev_t {
            overlap_s += t - prev_t;
        }
        active += delta;
        prev_t = t;
    }

    (overlap_s / dur) > OVERLAP_RATIO_THRESHOLD
}

/// Пословная атрибуция спикера с разбиением сегмента при смене говорящего,
/// сглаживанием изолированных однословных флипов (`A -> B (<0.4 с) -> A`) и детекцией нахлёстов (`overlap`).
pub fn split_segment_by_speaker(
    seg: RawSegment,
    diar: &DiarizationResult,
) -> Vec<AttributedSegment> {
    let fallback_spk_id = assign_speaker_id_for_span(seg.start, seg.end, &diar.turns);
    if diar.turns.is_empty() || seg.words.is_empty() {
        let speaker = fallback_spk_id
            .and_then(|id| diar.label_to_display.get(&id).cloned())
            .unwrap_or_else(|| "Собеседник".to_string());
        let overlap = has_speaker_overlap(seg.start, seg.end, &diar.turns);
        return vec![AttributedSegment {
            seg: Segment {
                start: seg.start,
                end: seg.end,
                speaker,
                text: seg.text,
                uncertain: seg.avg_confidence < 0.55,
                overlap,
                track: Some(seg.track),
                extra: Default::default(),
            },
            words: seg.words,
        }];
    }

    // 1. Назначаем спикера каждому слову с лёгкой компенсацией emission-lag RNN-T (~80 мс)
    let mut word_spks: Vec<Option<i32>> = seg
        .words
        .iter()
        .map(|w| {
            let lag = if w.start >= RNNT_EMISSION_LAG_S && (w.end - w.start) >= 0.12 {
                RNNT_EMISSION_LAG_S
            } else {
                0.0
            };
            let ws = (w.start - lag).max(0.0);
            let we = (w.end - lag).max(ws + 0.04);
            assign_speaker_id_for_span(ws, we, &diar.turns).or(fallback_spk_id)
        })
        .collect();

    // 2. Сглаживаем изолированные однословные флипы A -> B (< 0.4 с) -> A
    if word_spks.len() >= 3 {
        for _ in 0..2 {
            let mut changed = false;
            for i in 1..(word_spks.len() - 1) {
                let prev = word_spks[i - 1];
                let cur = word_spks[i];
                let next = word_spks[i + 1];
                if prev.is_some() && prev == next && cur != prev {
                    let dur = (seg.words[i].end - seg.words[i].start).max(0.0);
                    if dur < ONE_WORD_FLIP_MAX_S {
                        word_spks[i] = prev;
                        changed = true;
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }

    // 2b. Sentence-aware выравнивание краёв: не отрываем одиночное короткое слово (< 0.4 с)
    // в самом начале/конце реплики, если оно слито паузой < 0.25 с и не отделено знаком `.?!`
    if word_spks.len() >= 3 {
        let ends_sentence = |text: &str| {
            let t = text.trim_end();
            t.ends_with('.') || t.ends_with('?') || t.ends_with('!') || t.ends_with('…')
        };
        if word_spks[0] != word_spks[1]
            && word_spks[1] == word_spks[2]
            && (seg.words[0].end - seg.words[0].start).max(0.0) < ONE_WORD_FLIP_MAX_S
            && (seg.words[1].start - seg.words[0].end).max(0.0) < BOUNDARY_PAUSE_MAX_S
            && !ends_sentence(&seg.words[0].text)
        {
            word_spks[0] = word_spks[1];
        }
        let n = word_spks.len();
        if word_spks[n - 1] != word_spks[n - 2]
            && word_spks[n - 2] == word_spks[n - 3]
            && (seg.words[n - 1].end - seg.words[n - 1].start).max(0.0) < ONE_WORD_FLIP_MAX_S
            && (seg.words[n - 1].start - seg.words[n - 2].end).max(0.0) < BOUNDARY_PAUSE_MAX_S
            && !ends_sentence(&seg.words[n - 2].text)
        {
            word_spks[n - 1] = word_spks[n - 2];
        }
    }

    // 3. Группируем смежные слова с одинаковым спикером и формируем чистые сегменты
    let mut out = Vec::new();
    let mut run_start = 0usize;
    while run_start < seg.words.len() {
        let spk_id = word_spks[run_start];
        let mut run_end = run_start + 1;
        while run_end < seg.words.len() && word_spks[run_end] == spk_id {
            run_end += 1;
        }
        let group_words = seg.words[run_start..run_end].to_vec();
        let text = group_words
            .iter()
            .map(|w| w.text.trim())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if !text.is_empty() {
            let start = group_words.first().unwrap().start;
            let end = group_words.last().unwrap().end.max(start + 0.05);
            let speaker = spk_id
                .and_then(|id| diar.label_to_display.get(&id).cloned())
                .unwrap_or_else(|| "Собеседник".to_string());
            let overlap = has_speaker_overlap(start, end, &diar.turns);
            out.push(AttributedSegment {
                seg: Segment {
                    start,
                    end,
                    speaker,
                    text,
                    uncertain: seg.avg_confidence < 0.55,
                    overlap,
                    track: Some(seg.track.clone()),
                    extra: Default::default(),
                },
                words: group_words,
            });
        }
        run_start = run_end;
    }

    if out.is_empty() {
        let speaker = fallback_spk_id
            .and_then(|id| diar.label_to_display.get(&id).cloned())
            .unwrap_or_else(|| "Собеседник".to_string());
        let overlap = has_speaker_overlap(seg.start, seg.end, &diar.turns);
        out.push(AttributedSegment {
            seg: Segment {
                start: seg.start,
                end: seg.end,
                speaker,
                text: seg.text,
                uncertain: seg.avg_confidence < 0.55,
                overlap,
                track: Some(seg.track),
                extra: Default::default(),
            },
            words: seg.words,
        });
    }

    out
}

/// Разделить набор L2-нормализованных эмбеддингов на 2 кластера с помощью
/// взвешенной иерархической кластеризации (average-linkage AHC) + k-means++ уточнения.
pub fn split_embeddings_two_means(items: &[(usize, Vec<f32>)]) -> HashMap<usize, u8> {
    let weighted: Vec<(usize, Vec<f32>, f32)> = items
        .iter()
        .map(|(idx, emb)| (*idx, emb.clone(), 1.0))
        .collect();
    split_embeddings_weighted(&weighted)
}

/// Разделить взвешенные эмбеддинги `(idx, embedding, weight)` на 2 спикера:
/// взвешенный average-linkage AHC (устойчивый к одиночным выбросам) + k-means++ уточнение.
pub fn split_embeddings_weighted(items: &[(usize, Vec<f32>, f32)]) -> HashMap<usize, u8> {
    let mut labels = HashMap::new();
    let n = items.len();
    if n < 2 {
        for (idx, _, _) in items {
            labels.insert(*idx, 0);
        }
        return labels;
    }
    if n == 2 {
        labels.insert(items[0].0, 0);
        labels.insert(items[1].0, 1);
        return labels;
    }

    let dim = items[0].1.len();
    let mut vecs: Vec<Vec<f32>> = Vec::with_capacity(n);
    let mut weights: Vec<f32> = Vec::with_capacity(n);
    for (_, emb, w) in items {
        let mut v = emb.clone();
        l2_normalize(&mut v);
        vecs.push(v);
        weights.push(w.max(0.1));
    }

    // Кандидат 1: взвешенная average-linkage AHC (UPGMA) с защитой от одиночного выброса
    let ahc_inits = ahc_initial_centroids(&vecs, &weights, dim);

    // Кандидат 2: детерминированная взвешенная инициализация k-means++
    let kmpp_init = kmeans_pp_initial_centroids(&vecs, &weights);

    let mut candidates: Vec<(Vec<f32>, Vec<f32>)> = ahc_inits;
    candidates.push(kmpp_init);

    let mut best_assign: Option<Vec<u8>> = None;
    let mut best_score = f32::NEG_INFINITY;
    let mut best_is_balanced = false;

    for (c0, c1) in candidates {
        let (assign, score) = refine_spherical_two_means(&vecs, &weights, c0, c1);
        let cnt0 = assign.iter().filter(|&&g| g == 0).count();
        let cnt1 = n - cnt0;
        if cnt0 == 0 || cnt1 == 0 {
            continue;
        }
        // На >= 5 сегментах предпочитаем разбиение, не сводящееся к одному выбросу (min >= 2),
        // если такое существует.
        let is_balanced = n < 5 || (cnt0 >= 2 && cnt1 >= 2);
        let better = match (is_balanced, best_is_balanced) {
            (true, false) => true,
            (false, true) => false,
            _ => score > best_score,
        };
        if better {
            best_score = score;
            best_is_balanced = is_balanced;
            best_assign = Some(assign);
        }
    }

    let mut assign = best_assign.unwrap_or_else(|| {
        (0..n).map(|i| if i < n / 2 { 0 } else { 1 }).collect()
    });

    // Канонический порядок: первый сегмент всегда получает метку 0 («А»)
    if assign[0] == 1 {
        for g in &mut assign {
            *g = 1 - *g;
        }
    }

    for ((idx, _, _), grp) in items.iter().zip(assign) {
        labels.insert(*idx, grp);
    }
    labels
}

fn ahc_initial_centroids(vecs: &[Vec<f32>], weights: &[f32], dim: usize) -> Vec<(Vec<f32>, Vec<f32>)> {
    let n = vecs.len();
    // Попарные косинусные расстояния
    let mut dist = vec![vec![0.0f32; n]; n];
    for i in 0..n {
        for j in (i + 1)..n {
            let d = (1.0 - cosine_sim(&vecs[i], &vecs[j])).clamp(0.0, 2.0);
            dist[i][j] = d;
            dist[j][i] = d;
        }
    }

    #[derive(Clone)]
    struct Cluster {
        members: Vec<usize>,
        weight: f32,
        active: bool,
    }

    let mut clusters: Vec<Cluster> = (0..n)
        .map(|i| Cluster {
            members: vec![i],
            weight: weights[i],
            active: true,
        })
        .collect();
    let mut active_count = n;

    let mut snapshots: Vec<Vec<(Vec<usize>, f32)>> = Vec::new();

    while active_count > 2 {
        // Сохраняем снимки на k=3 и k=4, чтобы 1-2 шумных выброса не сломали разбиение
        if active_count == 3 || active_count == 4 {
            let snap: Vec<(Vec<usize>, f32)> = clusters
                .iter()
                .filter(|c| c.active)
                .map(|c| (c.members.clone(), c.weight))
                .collect();
            snapshots.push(snap);
        }

        // Находим ближайшую пару активных кластеров (UPGMA)
        let mut best_pair = None;
        let mut best_d = f32::INFINITY;
        for i in 0..n {
            if !clusters[i].active {
                continue;
            }
            for j in (i + 1)..n {
                if !clusters[j].active {
                    continue;
                }
                if dist[i][j] < best_d {
                    best_d = dist[i][j];
                    best_pair = Some((i, j));
                }
            }
        }

        let Some((a, b)) = best_pair else {
            break;
        };

        // Объединяем `b` в `a` и обновляем расстояния по формуле Ланса–Уильямса для weighted UPGMA
        let wa = clusters[a].weight;
        let wb = clusters[b].weight;
        let w_new = wa + wb;
        for k in 0..n {
            if k == a || k == b || !clusters[k].active {
                continue;
            }
            let d_new = (wa * dist[a][k] + wb * dist[b][k]) / w_new;
            dist[a][k] = d_new;
            dist[k][a] = d_new;
        }
        let b_members = std::mem::take(&mut clusters[b].members);
        clusters[a].members.extend(b_members);
        clusters[a].weight = w_new;
        clusters[b].active = false;
        active_count -= 1;
    }

    // Финальный снимок k = 2
    let final_snap: Vec<(Vec<usize>, f32)> = clusters
        .iter()
        .filter(|c| c.active)
        .map(|c| (c.members.clone(), c.weight))
        .collect();
    snapshots.push(final_snap);

    let mut out = Vec::new();
    for mut snap in snapshots {
        if snap.len() < 2 {
            continue;
        }
        // Берём два самых тяжёлых кластера снимка (отбрасывая мелкие одиночные выбросы)
        snap.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let c0 = weighted_centroid(&snap[0].0, vecs, weights, dim);
        let c1 = weighted_centroid(&snap[1].0, vecs, weights, dim);
        out.push((c0, c1));
    }
    out
}

fn kmeans_pp_initial_centroids(vecs: &[Vec<f32>], weights: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let n = vecs.len();
    // Первый центроид — взвешенный медоид (наиболее центральная точка, не выброс)
    let mut best_c0 = 0usize;
    let mut best_central = f32::NEG_INFINITY;
    for i in 0..n {
        let mut s = 0.0f32;
        for j in 0..n {
            s += weights[j] * cosine_sim(&vecs[i], &vecs[j]);
        }
        if s > best_central {
            best_central = s;
            best_c0 = i;
        }
    }

    // Второй центроид — точка с максимальным w_i * d(i, c0)^2 (детерминированный k-means++)
    let mut best_c1 = if best_c0 == 0 { 1 } else { 0 };
    let mut best_d2 = f32::NEG_INFINITY;
    for i in 0..n {
        if i == best_c0 {
            continue;
        }
        let d = (1.0 - cosine_sim(&vecs[i], &vecs[best_c0])).clamp(0.0, 2.0);
        let score = weights[i] * d * d;
        if score > best_d2 {
            best_d2 = score;
            best_c1 = i;
        }
    }
    (vecs[best_c0].clone(), vecs[best_c1].clone())
}

fn weighted_centroid(
    members: &[usize],
    vecs: &[Vec<f32>],
    weights: &[f32],
    dim: usize,
) -> Vec<f32> {
    let mut acc = vec![0.0f32; dim];
    for &i in members {
        let w = weights[i];
        for (a, &v) in acc.iter_mut().zip(&vecs[i]) {
            *a += v * w;
        }
    }
    l2_normalize(&mut acc);
    acc
}

fn refine_spherical_two_means(
    vecs: &[Vec<f32>],
    weights: &[f32],
    mut c0: Vec<f32>,
    mut c1: Vec<f32>,
) -> (Vec<u8>, f32) {
    let n = vecs.len();
    let dim = c0.len();
    let mut assign = vec![0u8; n];

    for _ in 0..20 {
        let mut changed = false;
        for i in 0..n {
            let s0 = cosine_sim(&vecs[i], &c0);
            let s1 = cosine_sim(&vecs[i], &c1);
            let next = if s1 > s0 { 1 } else { 0 };
            if assign[i] != next {
                assign[i] = next;
                changed = true;
            }
        }
        if !changed {
            break;
        }

        let mut n0 = vec![0.0f32; dim];
        let mut n1 = vec![0.0f32; dim];
        let mut w0 = 0.0f32;
        let mut w1 = 0.0f32;
        for i in 0..n {
            let w = weights[i];
            if assign[i] == 0 {
                for (a, &v) in n0.iter_mut().zip(&vecs[i]) {
                    *a += v * w;
                }
                w0 += w;
            } else {
                for (a, &v) in n1.iter_mut().zip(&vecs[i]) {
                    *a += v * w;
                }
                w1 += w;
            }
        }
        if w0 > 0.0 {
            l2_normalize(&mut n0);
            c0 = n0;
        }
        if w1 > 0.0 {
            l2_normalize(&mut n1);
            c1 = n1;
        }
    }

    let obj: f32 = (0..n)
        .map(|i| {
            let c = if assign[i] == 0 { &c0 } else { &c1 };
            weights[i] * cosine_sim(&vecs[i], c)
        })
        .sum();
    (assign, obj)
}

fn apply_cluster_merge(
    turns: &mut [DiarTurn],
    centroids: &mut HashMap<i32, Vec<f32>>,
    weights: &mut HashMap<i32, f64>,
    merge_map: &HashMap<i32, i32>,
) {
    for t in turns.iter_mut() {
        if let Some(&target) = merge_map.get(&t.speaker) {
            t.speaker = target;
        }
    }
    *centroids = merge_cluster_centroids(centroids, weights, merge_map);
    let mut next_weights: HashMap<i32, f64> = HashMap::new();
    for (&id, &w) in weights.iter() {
        let target = *merge_map.get(&id).unwrap_or(&id);
        *next_weights.entry(target).or_insert(0.0) += w;
    }
    *weights = next_weights;
}

/// Слить любые два кластера одного и того же человека (`cos >= min_cosine`),
/// объединяя более короткий кластер в более длинный.
fn merge_similar_clusters_with_threshold(
    turns: &[DiarTurn],
    centroids: &HashMap<i32, Vec<f32>>,
    min_cosine: f32,
) -> HashMap<i32, i32> {
    let mut dur_by_spk: HashMap<i32, f64> = HashMap::new();
    for t in turns {
        *dur_by_spk.entry(t.speaker).or_insert(0.0) += (t.end - t.start).max(0.0);
    }
    let mut ids: Vec<i32> = centroids.keys().copied().collect();
    ids.sort_by(|a, b| {
        dur_by_spk
            .get(b)
            .copied()
            .unwrap_or(0.0)
            .partial_cmp(&dur_by_spk.get(a).copied().unwrap_or(0.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut parent: HashMap<i32, i32> = HashMap::new();
    let resolve = |mut x: i32, p: &HashMap<i32, i32>| -> i32 {
        while let Some(&nx) = p.get(&x) {
            if nx == x {
                break;
            }
            x = nx;
        }
        x
    };

    for i in 0..ids.len() {
        let major = resolve(ids[i], &parent);
        let Some(emb_a) = centroids.get(&major) else {
            continue;
        };
        for &cand in &ids[(i + 1)..] {
            if parent.contains_key(&cand) {
                continue;
            }
            let Some(emb_b) = centroids.get(&cand) else {
                continue;
            };
            if cosine_sim(emb_a, emb_b) >= min_cosine {
                parent.insert(cand, major);
            }
        }
    }

    let mut flat = HashMap::new();
    for &k in parent.keys() {
        let root = resolve(k, &parent);
        if root != k {
            flat.insert(k, root);
        }
    }
    flat
}

/// Если два кластера оба уверенно матчат одного и того же человека из базы голосов
/// (`score >= voice_threshold` и `margin >= VOICE_MARGIN`), сливаем их в один.
fn merge_clusters_matching_same_voice(
    turns: &[DiarTurn],
    centroids: &HashMap<i32, Vec<f32>>,
    voice_db: &[(String, Vec<f32>)],
    threshold: f32,
) -> HashMap<i32, i32> {
    if voice_db.is_empty() || centroids.len() < 2 {
        return HashMap::new();
    }
    let mut dur_by_spk: HashMap<i32, f64> = HashMap::new();
    for t in turns {
        *dur_by_spk.entry(t.speaker).or_insert(0.0) += (t.end - t.start).max(0.0);
    }

    let mut by_voice: HashMap<&str, Vec<i32>> = HashMap::new();
    for (&spk_id, emb) in centroids {
        let mut best_name: Option<&str> = None;
        let mut best_score = f32::NEG_INFINITY;
        let mut second_score = f32::NEG_INFINITY;
        for (name, v_emb) in voice_db {
            let s = cosine_sim(emb, v_emb);
            if s > best_score {
                second_score = best_score;
                best_score = s;
                best_name = Some(name.as_str());
            } else if s > second_score {
                second_score = s;
            }
        }
        let margin = if second_score.is_finite() {
            best_score - second_score
        } else {
            1.0
        };
        if let Some(name) = best_name {
            if best_score >= threshold && margin >= VOICE_MARGIN {
                by_voice.entry(name).or_default().push(spk_id);
            }
        }
    }

    let mut merge_map = HashMap::new();
    for (_, mut list) in by_voice {
        if list.len() < 2 {
            continue;
        }
        list.sort_by(|a, b| {
            dur_by_spk
                .get(b)
                .copied()
                .unwrap_or(0.0)
                .partial_cmp(&dur_by_spk.get(a).copied().unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let primary = list[0];
        for &dup in &list[1..] {
            merge_map.insert(dup, primary);
        }
    }
    merge_map
}

fn merge_micro_clusters(
    turns: &[DiarTurn],
    centroids: &HashMap<i32, Vec<f32>>,
) -> HashMap<i32, i32> {
    let mut dur_by_spk: HashMap<i32, f64> = HashMap::new();
    for t in turns {
        *dur_by_spk.entry(t.speaker).or_insert(0.0) += (t.end - t.start).max(0.0);
    }

    let majors: Vec<i32> = dur_by_spk
        .iter()
        .filter(|(_, &d)| d >= MICRO_CLUSTER_MAX_S)
        .map(|(&id, _)| id)
        .collect();
    if majors.is_empty() {
        return HashMap::new();
    }

    let mut map = HashMap::new();
    for (&spk_id, &dur) in &dur_by_spk {
        if dur >= MICRO_CLUSTER_MAX_S {
            continue;
        }
        let Some(emb) = centroids.get(&spk_id) else {
            continue;
        };
        let (abs_min, margin_floor, margin_min) = if dur < TINY_CLUSTER_MAX_S {
            (TINY_MERGE_COSINE, TINY_MARGIN_COSINE, TINY_MARGIN_MIN)
        } else {
            (MICRO_MERGE_COSINE, MICRO_MARGIN_COSINE, MICRO_MARGIN_MIN)
        };
        let mut best_major = None;
        let mut best_sim = f32::NEG_INFINITY;
        let mut second_sim = f32::NEG_INFINITY;
        for &m in &majors {
            if let Some(m_emb) = centroids.get(&m) {
                let sim = cosine_sim(emb, m_emb);
                if sim > best_sim {
                    second_sim = best_sim;
                    best_sim = sim;
                    best_major = Some(m);
                } else if sim > second_sim {
                    second_sim = sim;
                }
            }
        }
        let clear_margin = if second_sim.is_finite() {
            (best_sim - second_sim) >= margin_min
        } else {
            true
        };
        if let Some(target) = best_major {
            if best_sim >= abs_min || (best_sim >= margin_floor && clear_margin) {
                map.insert(spk_id, target);
            }
        }
    }
    map
}

/// Поглотить «призрачные» кластеры короче `ghost_max_s`, не совпавшие с известным голосом:
/// сначала по ближайшему центроиду среди крупных спикеров (`cos >= 0.25`), а если центроида нет вообще —
/// в ближайшего по времени крупного спикера.
#[cfg(test)]
fn absorb_ghost_clusters(
    turns: &[DiarTurn],
    centroids: &HashMap<i32, Vec<f32>>,
    voice_db: &[(String, Vec<f32>)],
    voice_threshold: f32,
) -> HashMap<i32, i32> {
    absorb_ghost_clusters_with_max(turns, centroids, voice_db, voice_threshold, GHOST_CLUSTER_MAX_S)
}

fn absorb_ghost_clusters_with_max(
    turns: &[DiarTurn],
    centroids: &HashMap<i32, Vec<f32>>,
    voice_db: &[(String, Vec<f32>)],
    voice_threshold: f32,
    ghost_max_s: f64,
) -> HashMap<i32, i32> {
    let mut dur_by_spk: HashMap<i32, f64> = HashMap::new();
    for t in turns {
        *dur_by_spk.entry(t.speaker).or_insert(0.0) += (t.end - t.start).max(0.0);
    }

    let majors: Vec<i32> = dur_by_spk
        .iter()
        .filter(|(_, &d)| d >= ghost_max_s)
        .map(|(&id, _)| id)
        .collect();
    if majors.is_empty() {
        return HashMap::new();
    }
    let major_set: HashSet<i32> = majors.iter().copied().collect();

    let mut map = HashMap::new();
    for (&spk_id, &dur) in &dur_by_spk {
        if dur >= ghost_max_s {
            continue;
        }
        // Если даже короткий кластер уверенно узнан по базе голосов — сохраняем его.
        if let Some(emb) = centroids.get(&spk_id) {
            let known = voice_db
                .iter()
                .any(|(_, v)| cosine_sim(emb, v) >= voice_threshold);
            if known {
                continue;
            }
            let mut best_m = None;
            let mut best_sim = GHOST_MIN_COSINE;
            for &m in &majors {
                if let Some(m_emb) = centroids.get(&m) {
                    let sim = cosine_sim(emb, m_emb);
                    if sim >= best_sim {
                        best_sim = sim;
                        best_m = Some(m);
                    }
                }
            }
            if let Some(target) = best_m {
                map.insert(spk_id, target);
                continue;
            }
        }

        // Фолбэк (нет центроида или слишком шумный 0.4 с фрагмент): ближайший по времени крупный спикер.
        let ghost_mid = turns
            .iter()
            .filter(|t| t.speaker == spk_id)
            .map(|t| (t.start + t.end) * 0.5)
            .next()
            .unwrap_or(0.0);
        let mut nearest_m = None;
        let mut nearest_dist = f64::INFINITY;
        for t in turns {
            if !major_set.contains(&t.speaker) {
                continue;
            }
            let dist = if ghost_mid < t.start {
                t.start - ghost_mid
            } else if ghost_mid > t.end {
                ghost_mid - t.end
            } else {
                0.0
            };
            if dist < nearest_dist {
                nearest_dist = dist;
                nearest_m = Some(t.speaker);
            }
        }
        if let Some(target) = nearest_m {
            map.insert(spk_id, target);
        }
    }
    map
}

/// Вычислить очищенный от выбросов L2-нормализованный центроид по набору образцов голоса.
pub fn compute_clean_centroid(samples: &[Vec<f32>]) -> Option<Vec<f32>> {
    let dim = samples.iter().find(|v| !v.is_empty())?.len();
    let mut norm_samples: Vec<Vec<f32>> = samples
        .iter()
        .filter(|v| v.len() == dim)
        .map(|v| {
            let mut copy = v.clone();
            l2_normalize(&mut copy);
            copy
        })
        .collect();
    if norm_samples.is_empty() {
        return None;
    }
    if norm_samples.len() == 1 {
        return norm_samples.pop();
    }

    let mut mean = vec![0.0f32; dim];
    for s in &norm_samples {
        for (a, &v) in mean.iter_mut().zip(s) {
            *a += v;
        }
    }
    l2_normalize(&mut mean);

    if norm_samples.len() < 3 {
        return Some(mean);
    }

    // Отфильтровываем шумные выбросы по косинусной близости к предварительному центроиду
    let mut scored: Vec<(usize, f32)> = norm_samples
        .iter()
        .enumerate()
        .map(|(i, s)| (i, cosine_sim(s, &mean)))
        .collect();
    let mut sims: Vec<f32> = scored.iter().map(|(_, s)| *s).collect();
    sims.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = sims[sims.len() / 2];
    let cutoff = (median - 0.15).max(0.50);

    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let mut inliers: Vec<usize> = scored
        .iter()
        .filter(|(_, s)| *s >= cutoff)
        .map(|(i, _)| *i)
        .collect();
    if inliers.len() < 2 {
        inliers = scored.iter().take(2).map(|(i, _)| *i).collect();
    }

    let mut clean = vec![0.0f32; dim];
    for idx in inliers {
        for (a, &v) in clean.iter_mut().zip(&norm_samples[idx]) {
            *a += v;
        }
    }
    l2_normalize(&mut clean);
    Some(clean)
}

pub(crate) fn load_voice_db(voices_dir: &Path) -> Vec<(String, Vec<f32>)> {
    let Ok(entries) = fs::read_dir(voices_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(name) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| s.nfc().collect::<String>())
        else {
            continue;
        };
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(vf) = serde_json::from_str::<VoiceFile>(&raw) else {
            continue;
        };
        let vecs: Vec<Vec<f32>> = vf
            .samples
            .into_iter()
            .filter(|s| !s.embedding.is_empty())
            .map(|s| s.embedding)
            .collect();
        if let Some(centroid) = compute_clean_centroid(&vecs) {
            out.push((name, centroid));
        }
    }
    out
}

pub(crate) fn load_owner_voice(
    voices_dir: &Path,
    owner_name: Option<&str>,
) -> Option<(String, Vec<f32>)> {
    let path = voices_dir.join("_owner").join("owner.json");
    let raw = fs::read_to_string(&path).ok()?;
    let vf = serde_json::from_str::<VoiceFile>(&raw).ok()?;
    let fallback_label = vf
        .samples
        .last()
        .and_then(|s| s.label.clone())
        .filter(|s| !s.trim().is_empty());
    let vecs: Vec<Vec<f32>> = vf
        .samples
        .into_iter()
        .filter(|s| !s.embedding.is_empty())
        .map(|s| s.embedding)
        .collect();
    let centroid = compute_clean_centroid(&vecs)?;
    let display = owner_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.nfc().collect::<String>())
        .or_else(|| fallback_label.map(|s| s.nfc().collect::<String>()))
        .unwrap_or_else(|| "Вы".to_string());
    Some((display, centroid))
}

/// Глобальное жадное сопоставление кластеров с базой голосов по убыванию косинусного сходства
/// с сохранением `VOICE_MARGIN >= 0.05` и приоритетным распознаванием голоса владельца (`owner_voice`).
pub fn assign_voices_global(
    order: &[i32],
    centroids: &HashMap<i32, Vec<f32>>,
    voice_db: &[(String, Vec<f32>)],
    owner_voice: Option<(&str, &[f32])>,
    threshold: f32,
) -> HashMap<i32, String> {
    assign_voices_global_ex(order, centroids, voice_db, owner_voice, threshold, false)
}

fn assign_voices_global_ex(
    order: &[i32],
    centroids: &HashMap<i32, Vec<f32>>,
    voice_db: &[(String, Vec<f32>)],
    owner_voice: Option<(&str, &[f32])>,
    threshold: f32,
    is_room_only: bool,
) -> HashMap<i32, String> {
    let mut assigned: HashMap<i32, String> = HashMap::new();
    let mut used_people: HashSet<usize> = HashSet::new();
    let mut unassigned_clusters: Vec<i32> = order
        .iter()
        .copied()
        .filter(|id| centroids.get(id).is_some_and(|e| !e.is_empty()))
        .collect();

    // 1. Проверяем утечку голоса владельца в `sys` (или самого владельца на очной встрече):
    //    при `is_room_only` не штрафуем владельца лишними +0.04, так как он говорит в свой же микрофон.
    if let Some((owner_name, owner_emb)) = owner_voice {
        let owner_threshold = if is_room_only {
            (threshold - OWNER_VOICE_EXTRA_THRESHOLD).max(0.45)
        } else {
            threshold + OWNER_VOICE_EXTRA_THRESHOLD
        };
        let mut best_owner_cluster: Option<(i32, f32)> = None;
        for &spk_id in &unassigned_clusters {
            let emb = &centroids[&spk_id];
            let score = cosine_sim(emb, owner_emb);
            if score < owner_threshold {
                continue;
            }
            let best_other = voice_db
                .iter()
                .filter(|(name, _)| name != owner_name)
                .map(|(_, p_emb)| cosine_sim(emb, p_emb))
                .fold(-1.0f32, f32::max);
            if (score - best_other) >= VOICE_MARGIN
                && best_owner_cluster.is_none_or(|(_, prev)| score > prev)
            {
                best_owner_cluster = Some((spk_id, score));
            }
        }
        if let Some((spk_id, _)) = best_owner_cluster {
            assigned.insert(spk_id, owner_name.to_string());
            unassigned_clusters.retain(|&id| id != spk_id);
            for (p_idx, (name, _)) in voice_db.iter().enumerate() {
                if name == owner_name {
                    used_people.insert(p_idx);
                }
            }
        }
    }

    if voice_db.is_empty() || unassigned_clusters.is_empty() {
        return assigned;
    }

    // 2. Итеративное глобальное жадное назначение по матрице `(cluster, person)`:
    //    на каждом шаге среди всех свободных кластеров и свободных людей выбираем пару
    //    с максимальным сходством, проходящую `threshold` и `VOICE_MARGIN >= 0.05` среди
    //    оставшихся кандидатов. Когда два кластера спорят за одного человека, победитель забирает
    //    его, а второй кластер на следующей итерации чисто получает своего второго лучшего кандидата!
    loop {
        let mut best_pick: Option<(i32, usize, f32)> = None;

        for &spk_id in &unassigned_clusters {
            let emb = &centroids[&spk_id];
            let mut top1: Option<(usize, f32)> = None;
            let mut top2_score = -1.0f32;

            for (p_idx, (_, p_emb)) in voice_db.iter().enumerate() {
                if used_people.contains(&p_idx) || p_emb.len() != emb.len() {
                    continue;
                }
                let score = cosine_sim(emb, p_emb);
                match top1 {
                    None => top1 = Some((p_idx, score)),
                    Some((_, s1)) if score > s1 => {
                        top2_score = s1;
                        top1 = Some((p_idx, score));
                    }
                    _ if score > top2_score => {
                        top2_score = score;
                    }
                    _ => {}
                }
            }

            if let Some((p_idx, s1)) = top1 {
                if s1 >= threshold
                    && (s1 - top2_score) >= VOICE_MARGIN
                    && best_pick.is_none_or(|(_, _, prev_s)| s1 > prev_s)
                {
                    best_pick = Some((spk_id, p_idx, s1));
                }
            }
        }

        let Some((spk_id, p_idx, _)) = best_pick else {
            break;
        };
        assigned.insert(spk_id, voice_db[p_idx].0.clone());
        used_people.insert(p_idx);
        unassigned_clusters.retain(|&id| id != spk_id);
    }

    assigned
}

pub(crate) fn l2_normalize(v: &mut [f32]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 1e-9 {
        for x in v.iter_mut() {
            *x /= norm;
        }
    }
}

pub fn cosine_sim(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use meet_core::WordTiming;

    fn norm(mut v: Vec<f32>) -> Vec<f32> {
        l2_normalize(&mut v);
        v
    }

    #[test]
    fn voice_matching_global_resolves_contention_and_respects_margin() {
        let alice = norm(vec![1.0, 0.0, 0.0]);
        let bob = norm(vec![0.55, 0.835, 0.0]);
        let voice_db = vec![("Алиса".to_string(), alice), ("Боб".to_string(), bob)];

        // Кластер 0: очень близок к Алисе (0.995 vs Боб ~0.63) -> забирает Алису
        // Кластер 1: чуть ближе к Алисе (~0.88), но также близок к Бобу (~0.86) —
        // после того как Алиса занята, Кластер 1 чисто получает Боба (вместо «Спикер N»)!
        let mut centroids = HashMap::new();
        centroids.insert(0, norm(vec![0.99, 0.1, 0.0]));
        centroids.insert(1, norm(vec![0.88, 0.47, 0.0]));

        let assigned = assign_voices_global(&[0, 1], &centroids, &voice_db, None, 0.72);
        assert_eq!(assigned.get(&0).map(String::as_str), Some("Алиса"));
        assert_eq!(assigned.get(&1).map(String::as_str), Some("Боб"));
    }

    #[test]
    fn voice_matching_rejects_ambiguous_single_cluster() {
        let a = norm(vec![1.0, 0.0, 0.0]);
        let b = norm(vec![0.0, 1.0, 0.0]);
        let voice_db = vec![("Илья".to_string(), a), ("Валерий".to_string(), b)];

        // Посередине между Ильёй и Валерием (оба ~0.707, разница 0 < VOICE_MARGIN)
        let mut centroids = HashMap::new();
        centroids.insert(0, norm(vec![0.71, 0.70, 0.0]));
        let assigned = assign_voices_global(&[0], &centroids, &voice_db, None, 0.65);
        assert!(assigned.is_empty());
    }

    #[test]
    fn owner_voice_labels_strong_sys_bleed_cluster() {
        let owner_emb = norm(vec![0.0, 0.0, 1.0]);
        let alice = norm(vec![1.0, 0.0, 0.0]);
        let voice_db = vec![("Алиса".to_string(), alice)];

        let mut centroids = HashMap::new();
        centroids.insert(0, norm(vec![0.98, 0.1, 0.0]));
        centroids.insert(1, norm(vec![0.05, 0.05, 0.99])); // >= 0.72 + 0.04

        let assigned = assign_voices_global(
            &[0, 1],
            &centroids,
            &voice_db,
            Some(("Андрей", &owner_emb)),
            0.72,
        );
        assert_eq!(assigned.get(&0).map(String::as_str), Some("Алиса"));
        assert_eq!(assigned.get(&1).map(String::as_str), Some("Андрей"));
    }

    #[test]
    fn clean_centroid_filters_noisy_outlier_sample() {
        let good1 = norm(vec![1.0, 0.02, 0.0]);
        let good2 = norm(vec![0.99, -0.02, 0.01]);
        let good3 = norm(vec![0.98, 0.01, -0.02]);
        let outlier = norm(vec![0.0, 0.0, 1.0]);
        let centroid = compute_clean_centroid(&[good1, good2, good3, outlier]).unwrap();
        assert!(centroid[0] > 0.99, "centroid was {centroid:?}");
        assert!(centroid[2].abs() < 0.05);
    }

    #[test]
    fn merge_cluster_centroids_computes_weighted_mean_without_wespeaker() {
        let mut centroids = HashMap::new();
        centroids.insert(0, norm(vec![1.0, 0.0]));
        centroids.insert(1, norm(vec![0.0, 1.0]));
        let mut weights = HashMap::new();
        weights.insert(0, 30.0);
        weights.insert(1, 10.0);
        let mut merge_map = HashMap::new();
        merge_map.insert(1, 0);

        let merged = merge_cluster_centroids(&centroids, &weights, &merge_map);
        assert_eq!(merged.len(), 1);
        let c = &merged[&0];
        // Должно быть пропорционально (30, 10) -> (0.9487, 0.3162)
        assert!((c[0] - 0.9487).abs() < 0.01);
        assert!((c[1] - 0.3162).abs() < 0.01);
    }

    #[test]
    fn assign_speaker_for_span_accumulates_overlap_across_multiple_turns() {
        // Спикер 0 имеет два коротких куска (1.5 с + 1.5 с = 3.0 с),
        // Спикер 1 — один кусок 2.0 с. Суммарно должен победить Спикер 0!
        let mut label_to_display = HashMap::new();
        label_to_display.insert(0, "Алиса".to_string());
        label_to_display.insert(1, "Боб".to_string());
        let diar = DiarizationResult {
            turns: vec![
                DiarTurn { start: 0.0, end: 1.5, speaker: 0 },
                DiarTurn { start: 1.5, end: 3.5, speaker: 1 },
                DiarTurn { start: 3.5, end: 5.0, speaker: 0 },
            ],
            clusters: vec![],
            label_to_display,
            centroids: HashMap::new(),
        };

        assert_eq!(assign_speaker_for_span(0.0, 5.0, &diar), "Алиса");
    }

    #[test]
    fn split_segment_by_speaker_smooths_one_word_flip_and_splits_on_real_change() {
        let mut label_to_display = HashMap::new();
        label_to_display.insert(0, "Алиса".to_string());
        label_to_display.insert(1, "Боб".to_string());
        let diar = DiarizationResult {
            turns: vec![
                DiarTurn { start: 0.0, end: 1.0, speaker: 0 },
                // Краткий 0.25 с флип на Боба посреди реплики Алисы
                DiarTurn { start: 1.0, end: 1.25, speaker: 1 },
                DiarTurn { start: 1.25, end: 2.5, speaker: 0 },
                // Настоящая смена спикера на Боба
                DiarTurn { start: 2.5, end: 5.0, speaker: 1 },
            ],
            clusters: vec![],
            label_to_display,
            centroids: HashMap::new(),
        };

        let raw = RawSegment {
            start: 0.0,
            end: 4.5,
            text: "Привет как дела всё отлично".into(),
            words: vec![
                WordTiming { start: 0.1, end: 0.8, text: " Привет".into() },
                WordTiming { start: 1.0, end: 1.25, text: " как".into() }, // 0.25s < 0.4s -> сгладится к Алисе!
                WordTiming { start: 1.3, end: 2.2, text: " дела".into() },
                WordTiming { start: 2.6, end: 3.3, text: " всё".into() },
                WordTiming { start: 3.4, end: 4.4, text: " отлично".into() },
            ],
            track: "sys".into(),
            avg_confidence: 0.95,
        };

        let parts = split_segment_by_speaker(raw, &diar);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].seg.speaker, "Алиса");
        assert_eq!(parts[0].seg.text, "Привет как дела");
        assert!(!parts[0].seg.overlap);
        assert_eq!(parts[1].seg.speaker, "Боб");
        assert_eq!(parts[1].seg.text, "всё отлично");
        assert!(!parts[1].seg.overlap);
    }

    #[test]
    fn has_speaker_overlap_detects_simultaneous_speech_over_40_percent() {
        let turns = vec![
            DiarTurn { start: 0.0, end: 4.0, speaker: 0 },
            DiarTurn { start: 1.0, end: 3.5, speaker: 1 }, // 2.5s / 4.0s = 62.5% overlap
        ];
        assert!(has_speaker_overlap(0.0, 4.0, &turns));

        let sequential = vec![
            DiarTurn { start: 0.0, end: 2.0, speaker: 0 },
            DiarTurn { start: 2.0, end: 4.0, speaker: 1 }, // 0% simultaneous overlap
        ];
        assert!(!has_speaker_overlap(0.0, 4.0, &sequential));
    }

    #[test]
    fn ahc_kmeans_split_resists_noisy_outlier() {
        // 4 сегмента спикера А, 4 сегмента спикера Б, 1 далёкий шумный выброс
        let items = vec![
            (0, norm(vec![1.0, 0.05, 0.0]), 3.0),
            (1, norm(vec![0.98, 0.02, 0.05]), 3.0),
            (2, norm(vec![0.99, -0.04, 0.02]), 3.0),
            (3, norm(vec![0.97, 0.06, -0.02]), 3.0),
            (4, norm(vec![0.05, 1.0, 0.0]), 3.0),
            (5, norm(vec![-0.03, 0.99, 0.04]), 3.0),
            (6, norm(vec![0.02, 0.98, -0.05]), 3.0),
            (7, norm(vec![0.04, 0.97, 0.03]), 3.0),
            // Шумный выброс (далёк от обоих; старый farthest-pair 2-means отделил бы его одного!)
            (8, norm(vec![-0.7, -0.7, 0.14]), 0.8),
        ];

        let groups = split_embeddings_weighted(&items);
        let g_a = groups[&0];
        let g_b = groups[&4];
        assert_ne!(g_a, g_b, "Спикеры А и Б должны разделиться в разные кластеры");
        for idx in 0..4 {
            assert_eq!(groups[&idx], g_a);
        }
        for idx in 4..8 {
            assert_eq!(groups[&idx], g_b);
        }
    }

    #[test]
    fn micro_cluster_margin_merges_clear_match_and_rejects_ambiguous() {
        let turns = vec![
            DiarTurn { start: 0.0, end: 40.0, speaker: 0 },
            DiarTurn { start: 40.0, end: 80.0, speaker: 1 },
            DiarTurn { start: 80.0, end: 92.0, speaker: 2 }, // 12s -> clear margin to spk 0
            DiarTurn { start: 92.0, end: 104.0, speaker: 3 }, // 12s -> ambiguous between spk 0 & spk 1
        ];
        let mut centroids = HashMap::new();
        centroids.insert(0, norm(vec![1.0, 0.0, 0.0]));
        centroids.insert(1, norm(vec![0.0, 1.0, 0.0]));
        // cos(2, 0) = 0.53, cos(2, 1) = 0.10 -> margin 0.43 >= 0.12 -> merge into 0
        centroids.insert(2, norm(vec![0.53, 0.10, 0.842]));
        // cos(3, 0) = 0.53, cos(3, 1) = 0.48 -> margin 0.05 < 0.12 -> keep separate
        centroids.insert(3, norm(vec![0.53, 0.48, 0.699]));

        let merged = merge_micro_clusters(&turns, &centroids);
        assert_eq!(merged.get(&2), Some(&0));
        assert_eq!(merged.get(&3), None);
    }

    #[test]
    fn absorb_ghost_clusters_merges_centroidless_and_keeps_known_voice() {
        let turns = vec![
            DiarTurn { start: 0.0, end: 30.0, speaker: 0 },
            DiarTurn { start: 50.0, end: 80.0, speaker: 1 },
            // Призрак 0.5 с без центроида рядом со спикером 1
            DiarTurn { start: 81.0, end: 81.5, speaker: 2 },
            // Короткий 1.2 с спикер, уверенно узнанный по базе голосов
            DiarTurn { start: 35.0, end: 36.2, speaker: 3 },
        ];
        let mut centroids = HashMap::new();
        centroids.insert(0, norm(vec![1.0, 0.0, 0.0]));
        centroids.insert(1, norm(vec![0.0, 1.0, 0.0]));
        centroids.insert(3, norm(vec![0.0, 0.0, 1.0]));

        let voice_db = vec![("Мария".to_string(), norm(vec![0.0, 0.0, 1.0]))];
        let absorbed = absorb_ghost_clusters(&turns, &centroids, &voice_db, 0.72);
        assert_eq!(absorbed.get(&2), Some(&1));
        assert_eq!(absorbed.get(&3), None);
    }

    #[test]
    fn vad_compaction_strips_silence_and_remaps_turns_accurately() {
        // 60 секунд аудио, из которых речь только на [5..10] и [40..48]
        let pcm = vec![0.1f32; (TARGET_SAMPLE_RATE as usize) * 60];
        let spans = vec![(5.0, 10.0), (40.0, 48.0)];
        let (compact, islands) = compact_pcm_for_diarization(&pcm, &spans)
            .expect("должна сработать компактизация при >50% тишины");
        assert_eq!(islands.len(), 2);
        // Остров 0: orig [4.75..10.25] (len 5.5s) -> compact [0.0..5.5]
        // Разделитель 0.5s -> Остров 1: orig [39.75..48.25] (len 8.5s) -> compact [6.0..14.5]
        assert!(compact.len() < pcm.len() / 2);
        assert!((islands[0].orig_start - 4.75).abs() < 0.01);
        assert!((islands[1].compact_start - 6.0).abs() < 0.01);

        let compact_turns = vec![
            DiarTurn { start: 0.25, end: 5.25, speaker: 0 },
            DiarTurn { start: 6.25, end: 14.25, speaker: 1 },
        ];
        let remapped = remap_turns_from_compact(compact_turns, &islands);
        assert_eq!(remapped.len(), 2);
        assert!((remapped[0].start - 5.0).abs() < 0.02);
        assert!((remapped[0].end - 10.0).abs() < 0.02);
        assert!((remapped[1].start - 40.0).abs() < 0.02);
        assert!((remapped[1].end - 48.0).abs() < 0.02);
    }

    #[test]
    fn room_only_finalize_merges_060_pair_and_absorbs_3s_ghost() {
        let tmp = tempfile::tempdir().unwrap();
        let turns = vec![
            DiarTurn { start: 0.0, end: 25.0, speaker: 0 },
            // Второй осколок того же спикера 0 (cos = 0.606 >= 0.58 для room_only)
            DiarTurn { start: 26.0, end: 38.0, speaker: 1 },
            // Призрак на 3.0 с (< 5.0 с для room_only)
            DiarTurn { start: 39.0, end: 42.0, speaker: 2 },
        ];
        let mut centroids = HashMap::new();
        centroids.insert(0, norm(vec![1.0, 0.0, 0.0]));
        centroids.insert(1, norm(vec![0.606, 0.795, 0.0]));
        centroids.insert(2, norm(vec![0.0, 0.0, 1.0]));
        let mut weights = HashMap::new();
        weights.insert(0, 25.0);
        weights.insert(1, 12.0);
        weights.insert(2, 3.0);

        let res = finalize_diarization(turns, centroids, weights, tmp.path(), 0.72, None, true);
        assert_eq!(res.clusters.len(), 1);
    }
}
