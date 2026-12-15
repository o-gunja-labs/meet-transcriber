//! Разделение на спикеров (Pyannote Segmentation fp32 + WeSpeaker ResNet34 256-dim),
//! пост-мердж коротких микрокластеров по центроидам и узнавание голосов из базы 0.6.x.

use crate::asr::RawSegment;
use crate::audio::TARGET_SAMPLE_RATE;
use crate::models::{model_path, perf_cores, ModelError, MODEL_PYANNOTE_SEG, MODEL_WESPEAKER_R34};
use meet_core::VoiceFile;
use serde::{Deserialize, Serialize};
use sherpa_onnx::{
    FastClusteringConfig, OfflineSpeakerDiarization, OfflineSpeakerDiarizationConfig,
    OfflineSpeakerSegmentationModelConfig, OfflineSpeakerSegmentationPyannoteModelConfig,
    SpeakerEmbeddingExtractor, SpeakerEmbeddingExtractorConfig,
};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use thiserror::Error;
use unicode_normalization::UnicodeNormalization;

const MICRO_CLUSTER_MAX_S: f64 = 20.0;
const MICRO_MERGE_COSINE: f32 = 0.62;
const VOICE_MARGIN: f32 = 0.05;

#[derive(Debug, Error)]
pub enum DiarError {
    #[error(transparent)]
    Model(#[from] ModelError),
    #[error("Не удалось инициализировать модель диаризации: {0}")]
    Init(String),
    #[error("Ошибка выполнения диаризации")]
    RunFailed,
}

#[derive(Debug, Clone)]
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
}

pub struct Diarizer {
    diar: OfflineSpeakerDiarization,
    extractor: SpeakerEmbeddingExtractor,
}

impl Diarizer {
    pub fn load(models_dir: &Path) -> Result<Self, DiarError> {
        let threads = perf_cores();
        let seg_path = model_path(models_dir, MODEL_PYANNOTE_SEG)?;
        let emb_path = model_path(models_dir, MODEL_WESPEAKER_R34)?;

        let cfg = OfflineSpeakerDiarizationConfig {
            segmentation: OfflineSpeakerSegmentationModelConfig {
                pyannote: OfflineSpeakerSegmentationPyannoteModelConfig {
                    model: Some(seg_path.to_string_lossy().into_owned()),
                    window_shift_ratio: 0.25,
                },
                num_threads: threads,
                debug: false,
                provider: Some("cpu".to_string()),
            },
            embedding: SpeakerEmbeddingExtractorConfig {
                model: Some(emb_path.to_string_lossy().into_owned()),
                num_threads: threads,
                debug: false,
                provider: Some("cpu".to_string()),
            },
            clustering: FastClusteringConfig {
                num_clusters: -1,
                threshold: 0.72,
                compute_confidence: false,
            },
            min_duration_on: 0.3,
            min_duration_off: 0.5,
        };

        let diar = OfflineSpeakerDiarization::create(&cfg)
            .ok_or_else(|| DiarError::Init("OfflineSpeakerDiarization".into()))?;

        let ext_cfg = SpeakerEmbeddingExtractorConfig {
            model: Some(emb_path.to_string_lossy().into_owned()),
            num_threads: threads,
            debug: false,
            provider: Some("cpu".to_string()),
        };
        let extractor = SpeakerEmbeddingExtractor::create(&ext_cfg)
            .ok_or_else(|| DiarError::Init("SpeakerEmbeddingExtractor".into()))?;

        Ok(Self { diar, extractor })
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
        if pcm.is_empty() {
            return Ok(DiarizationResult {
                turns: Vec::new(),
                clusters: Vec::new(),
                label_to_display: HashMap::new(),
            });
        }

        let res = self
            .diar
            .process_with_callback(pcm, on_progress)
            .ok_or(DiarError::RunFailed)?;

        let mut turns: Vec<DiarTurn> = res
            .sort_by_start_time()
            .into_iter()
            .map(|s| DiarTurn {
                start: s.start as f64,
                end: s.end as f64,
                speaker: s.speaker,
            })
            .collect();

        // 1. Считаем 256-dim WeSpeaker-центроиды каждого кластера
        let mut centroids = self.compute_cluster_centroids(pcm, &turns);

        // 2. Пост-мердж коротких микрокластеров (< 20 с) в ближайший крупный кластер
        let merge_map = merge_micro_clusters(&turns, &centroids);
        if !merge_map.is_empty() {
            for t in &mut turns {
                if let Some(&target) = merge_map.get(&t.speaker) {
                    t.speaker = target;
                }
            }
            centroids = self.compute_cluster_centroids(pcm, &turns);
        }

        // 3. Упорядочиваем финальных спикеров по первому появлению и сверяем с базой голосов 0.6.x
        let mut order: Vec<i32> = Vec::new();
        for t in &turns {
            if !order.contains(&t.speaker) {
                order.push(t.speaker);
            }
        }

        let voice_db = load_voice_db(voices_dir);
        let mut used_names: HashMap<String, f32> = HashMap::new();
        let mut matched: HashMap<i32, (String, f32)> = HashMap::new();

        for &spk_id in &order {
            if let Some(emb) = centroids.get(&spk_id) {
                if let Some((name, score)) = match_voice(emb, &voice_db, voice_threshold) {
                    let better = used_names
                        .get(&name)
                        .map(|&prev| score > prev)
                        .unwrap_or(true);
                    if better {
                        used_names.insert(name.clone(), score);
                        matched.insert(spk_id, (name, score));
                    }
                }
            }
        }

        let mut clusters = Vec::new();
        let mut label_to_display = HashMap::new();
        let mut unknown_idx = 0usize;

        for (i, &spk_id) in order.iter().enumerate() {
            let label = format!("SPEAKER_{i:02}");
            let display = match matched.get(&spk_id) {
                Some((name, score)) if used_names.get(name) == Some(score) => name.clone(),
                _ => {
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

        Ok(DiarizationResult {
            turns,
            clusters,
            label_to_display,
        })
    }

    fn compute_cluster_centroids(
        &self,
        pcm: &[f32],
        turns: &[DiarTurn],
    ) -> HashMap<i32, Vec<f32>> {
        let mut by_spk: HashMap<i32, Vec<&DiarTurn>> = HashMap::new();
        for t in turns {
            by_spk.entry(t.speaker).or_default().push(t);
        }

        let mut centroids = HashMap::new();
        for (spk_id, mut list) in by_spk {
            // Берём самые длинные чистые сегменты до суммарных 30 секунд
            list.sort_by(|a, b| {
                (b.end - b.start)
                    .partial_cmp(&(a.end - a.start))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });

            let mut acc: Vec<f32> = Vec::new();
            let mut weight_sum = 0.0f32;
            let mut used_s = 0.0f64;

            for t in list {
                let dur = t.end - t.start;
                if dur < 0.8 {
                    continue;
                }
                let i0 = ((t.start * TARGET_SAMPLE_RATE as f64).floor() as usize).min(pcm.len());
                let i1 = ((t.end * TARGET_SAMPLE_RATE as f64).ceil() as usize).min(pcm.len());
                if i1 <= i0 + 8000 {
                    continue;
                }
                if let Some(emb) = self.extract_embedding(&pcm[i0..i1]) {
                    if acc.is_empty() {
                        acc = vec![0.0; emb.len()];
                    }
                    let w = dur.min(10.0) as f32;
                    for (a, &v) in acc.iter_mut().zip(&emb) {
                        *a += v * w;
                    }
                    weight_sum += w;
                    used_s += dur;
                    if used_s >= 30.0 {
                        break;
                    }
                }
            }

            if weight_sum > 0.0 && !acc.is_empty() {
                l2_normalize(&mut acc);
                centroids.insert(spk_id, acc);
            }
        }
        centroids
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

/// Извлечь нормализованный 256-dim WeSpeaker-вектор из произвольного 16 кГц фрагмента («Мой голос»).
pub fn extract_voice_embedding(models_dir: &Path, pcm_16k: &[f32]) -> Result<Vec<f32>, DiarError> {
    let mut batch = extract_voice_embeddings_batch(models_dir, &[(0, pcm_16k)])?;
    batch.pop().map(|(_, v)| v).ok_or(DiarError::RunFailed)
}

/// Пакетно извлечь 256-dim WeSpeaker-векторы для набора фрагментов за одну загрузку ONNX-модели.
pub fn extract_voice_embeddings_batch(
    models_dir: &Path,
    chunks: &[(usize, &[f32])],
) -> Result<Vec<(usize, Vec<f32>)>, DiarError> {
    let emb_path = model_path(models_dir, MODEL_WESPEAKER_R34)?;
    let ext_cfg = SpeakerEmbeddingExtractorConfig {
        model: Some(emb_path.to_string_lossy().into_owned()),
        num_threads: perf_cores(),
        debug: false,
        provider: Some("cpu".to_string()),
    };
    let extractor = SpeakerEmbeddingExtractor::create(&ext_cfg)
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

/// Привязать распознанный сегмент `sys` к спикеру по максимальному перекрытию интервалов.
pub fn assign_speaker_to_segment(seg: &RawSegment, diar: &DiarizationResult) -> String {
    assign_speaker_for_span(seg.start, seg.end, diar)
}

/// Привязать произвольный временной интервал `[start, end]` к спикеру по диаризации.
pub fn assign_speaker_for_span(start: f64, end: f64, diar: &DiarizationResult) -> String {
    if diar.turns.is_empty() {
        return "Собеседник".to_string();
    }
    let mut best_spk: Option<i32> = None;
    let mut best_ov = 0.0f64;

    for t in &diar.turns {
        let ov = t.end.min(end) - t.start.max(start);
        if ov > best_ov {
            best_ov = ov;
            best_spk = Some(t.speaker);
        }
    }

    // Если нет прямого перекрытия — ищем ближайший интервал в пределах 3 с
    if best_spk.is_none() {
        let mid = (start + end) * 0.5;
        let mut best_dist = 3.0f64;
        for t in &diar.turns {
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
    }

    best_spk
        .and_then(|id| diar.label_to_display.get(&id).cloned())
        .unwrap_or_else(|| "Собеседник".to_string())
}

/// Разделить набор L2-нормализованных эмбеддингов на 2 кластера (farthest-first 2-means).
pub fn split_embeddings_two_means(items: &[(usize, Vec<f32>)]) -> HashMap<usize, u8> {
    let mut labels = HashMap::new();
    if items.len() < 2 {
        for (idx, _) in items {
            labels.insert(*idx, 0);
        }
        return labels;
    }

    // Выбираем два наиболее несхожих вектора как начальные центроиды
    let mut best_pair = (0usize, 1usize);
    let mut min_sim = f32::INFINITY;
    for i in 0..items.len() {
        for j in (i + 1)..items.len() {
            let sim = cosine_sim(&items[i].1, &items[j].1);
            if sim < min_sim {
                min_sim = sim;
                best_pair = (i, j);
            }
        }
    }

    let mut c0 = items[best_pair.0].1.clone();
    let mut c1 = items[best_pair.1].1.clone();
    let dim = c0.len();

    let mut assign = vec![0u8; items.len()];
    for _ in 0..10 {
        let mut changed = false;
        for (i, (_, emb)) in items.iter().enumerate() {
            let s0 = cosine_sim(emb, &c0);
            let s1 = cosine_sim(emb, &c1);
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
        let mut cnt0 = 0usize;
        let mut cnt1 = 0usize;
        for (i, (_, emb)) in items.iter().enumerate() {
            if assign[i] == 0 {
                for (a, &v) in n0.iter_mut().zip(emb) {
                    *a += v;
                }
                cnt0 += 1;
            } else {
                for (a, &v) in n1.iter_mut().zip(emb) {
                    *a += v;
                }
                cnt1 += 1;
            }
        }
        if cnt0 > 0 {
            l2_normalize(&mut n0);
            c0 = n0;
        }
        if cnt1 > 0 {
            l2_normalize(&mut n1);
            c1 = n1;
        }
    }

    for ((idx, _), grp) in items.iter().zip(assign) {
        labels.insert(*idx, grp);
    }
    labels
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
        let mut best_major = None;
        let mut best_sim = MICRO_MERGE_COSINE;
        for &m in &majors {
            if let Some(m_emb) = centroids.get(&m) {
                let sim = cosine_sim(emb, m_emb);
                if sim > best_sim {
                    best_sim = sim;
                    best_major = Some(m);
                }
            }
        }
        if let Some(target) = best_major {
            map.insert(spk_id, target);
        }
    }
    map
}

fn load_voice_db(voices_dir: &Path) -> Vec<(String, Vec<Vec<f32>>)> {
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
            .map(|mut s| {
                l2_normalize(&mut s.embedding);
                s.embedding
            })
            .collect();
        if !vecs.is_empty() {
            out.push((name, vecs));
        }
    }
    out
}

fn match_voice(
    centroid: &[f32],
    db: &[(String, Vec<Vec<f32>>)],
    threshold: f32,
) -> Option<(String, f32)> {
    let mut best_name: Option<&str> = None;
    let mut best_score = -1.0f32;
    let mut second_score = -1.0f32;

    for (name, samples) in db {
        let score = samples
            .iter()
            .filter(|v| v.len() == centroid.len())
            .map(|v| cosine_sim(centroid, v))
            .fold(-1.0f32, f32::max);
        if score > best_score {
            second_score = best_score;
            best_score = score;
            best_name = Some(name.as_str());
        } else if score > second_score {
            second_score = score;
        }
    }

    if best_score >= threshold && (best_score - second_score) >= VOICE_MARGIN {
        best_name.map(|n| (n.to_string(), best_score))
    } else {
        None
    }
}

fn l2_normalize(v: &mut [f32]) {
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

    #[test]
    fn voice_matching_respects_threshold_and_margin() {
        let mut a = vec![1.0, 0.0, 0.0];
        let mut b = vec![0.0, 1.0, 0.0];
        l2_normalize(&mut a);
        l2_normalize(&mut b);
        let db = vec![("Илья".into(), vec![a.clone()]), ("Валерий".into(), vec![b])];

        let mut query = vec![0.95, 0.1, 0.0];
        l2_normalize(&mut query);
        let hit = match_voice(&query, &db, 0.72);
        assert_eq!(hit.map(|(n, _)| n).as_deref(), Some("Илья"));
    }
}
