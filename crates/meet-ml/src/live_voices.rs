//! Онлайн-узнавание голосов и живое подавление эха микрофона для `LiveHud`.
//!
//! Алгоритм откалиброван по 0.6.8 (`live_voices.py` + `mic_split.py`):
//! - Перед извлечением WeSpeaker-эмбеддинга обрезаем ведущую/хвостовую тишину из буфера VAD
//!   и проверяем длительность реальной активной речи (`ACTIVE_SPEECH_MIN_S = 1.2 с`), чтобы
//!   односложные фразы вроде «А.», «По», «Вот» с хвостом тишины не плодили фантомных спикеров
//!   и не портили центроид.
//! - Новый кластер создаётся ТОЛЬКО при длинной активной речи (`>= 2.0 с`) И низком сходстве
//!   со всеми существующими кластерами (`best_sim < 0.42`). Маленький отрыв между похожими
//!   кластерами (`margin < 0.04`) НЕ создаёт клон, а относит реплику к ближайшему кластеру.
//! - Разошедшиеся кластеры одного голоса автоматически сливаются при `cos >= 0.57` (или при
//!   совпадении закреплённого имени из базы) с ретроактивным переименованием в ленте HUD.
//! - Сравнение с базой голосов использует все образцы человека (плюс чистый центроид),
//!   беря `max(cos)` как в 0.6.8.

use crate::audio::TARGET_SAMPLE_RATE;
use crate::diarize::{
    compute_clean_centroid, cosine_sim, default_embedding_provider, l2_normalize, load_owner_voice,
};
use crate::models::{model_path, perf_cores, MODEL_WESPEAKER_R34};
use meet_core::VoiceFile;
use sherpa_onnx::{SpeakerEmbeddingExtractor, SpeakerEmbeddingExtractorConfig};
use std::fs;
use std::path::Path;
use unicode_normalization::UnicodeNormalization;

const FRAME_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize) / 50; // 20 мс = 320 сэмплов
const ACTIVE_SPEECH_MIN_S: f64 = 1.2;
const NEW_CLUSTER_MIN_SPEECH_S: f64 = 2.0;
const EMBED_MIN_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize * 6) / 5; // 1.2 с обрезанной речи
const EMBED_MAX_SAMPLES: usize = TARGET_SAMPLE_RATE as usize * 4; // 4.0 с чистой речи
const LIVE_ASSIGN_COSINE: f32 = 0.50;
const LIVE_NEW_CLUSTER_COSINE: f32 = 0.42;
const LIVE_MERGE_COSINE: f32 = 0.57;
const LIVE_MARGIN: f32 = 0.04;
const MAX_LIVE_CLUSTERS: usize = 12;

#[derive(Debug, Clone)]
struct LiveCluster {
    label: String,
    centroid: Vec<f32>,
    speech_s: f64,
    pinned_name: Option<String>,
    candidate_name: Option<String>,
    candidate_hits: u32,
}

impl LiveCluster {
    fn display_name(&self) -> &str {
        self.pinned_name.as_deref().unwrap_or(&self.label)
    }
}

pub struct LiveVoiceTracker {
    extractor: Option<SpeakerEmbeddingExtractor>,
    /// База голосов: `(имя, [чистый_центроид, образец_1, образец_2, ...])` — все L2-нормированы.
    known_voices: Vec<(String, Vec<Vec<f32>>)>,
    owner_emb: Option<Vec<f32>>,
    clusters: Vec<LiveCluster>,
    next_cluster_num: usize,
    last_cluster: Option<usize>,
    live_threshold: f32,
}

impl LiveVoiceTracker {
    /// Загрузить WeSpeaker ONNX + базу голосов `voices/*.json` + эталон владельца `_owner/owner.json`.
    /// Если модель ещё не скачана, возвращает `None` — живая расшифровка продолжится без имён.
    pub fn load(models_dir: &Path, voices_dir: &Path, voice_threshold: f32) -> Option<Self> {
        let emb_path = model_path(models_dir, MODEL_WESPEAKER_R34).ok()?;
        let preferred = default_embedding_provider();
        let create_with = |prov: &str| {
            let cfg = SpeakerEmbeddingExtractorConfig {
                model: Some(emb_path.to_string_lossy().into_owned()),
                num_threads: perf_cores().min(4),
                debug: false,
                provider: Some(prov.to_string()),
            };
            SpeakerEmbeddingExtractor::create(&cfg)
        };
        let extractor = if preferred != "cpu" {
            create_with(preferred).or_else(|| create_with("cpu"))
        } else {
            create_with("cpu")
        }?;
        let known_voices = load_voice_samples_db(voices_dir);
        let owner_emb = load_owner_voice(voices_dir, None).map(|(_, emb)| emb);
        Some(Self {
            extractor: Some(extractor),
            known_voices,
            owner_emb,
            clusters: Vec::new(),
            next_cluster_num: 1,
            last_cluster: None,
            live_threshold: compute_live_threshold(voice_threshold),
        })
    }

    #[cfg(test)]
    fn new_for_test(known_voices: Vec<(String, Vec<f32>)>, voice_threshold: f32) -> Self {
        let multi = known_voices
            .into_iter()
            .map(|(name, mut emb)| {
                l2_normalize(&mut emb);
                (name, vec![emb])
            })
            .collect();
        Self {
            extractor: None,
            known_voices: multi,
            owner_emb: None,
            clusters: Vec::new(),
            next_cluster_num: 1,
            last_cluster: None,
            live_threshold: compute_live_threshold(voice_threshold),
        }
    }

    /// Извлечь эмбеддинг только из активной (обрезанной от тишины) речи и вернуть `(emb, active_speech_s)`.
    fn compute_chunk_embedding(&self, pcm_16k: &[f32]) -> Option<(Vec<f32>, f64)> {
        let (trimmed, active_s) = trim_speech_and_measure(pcm_16k)?;
        if active_s < ACTIVE_SPEECH_MIN_S || trimmed.len() < EMBED_MIN_SAMPLES {
            return None;
        }
        let extractor = self.extractor.as_ref()?;
        let slice = if trimmed.len() > EMBED_MAX_SAMPLES {
            let start = (trimmed.len() - EMBED_MAX_SAMPLES) / 2;
            &trimmed[start..start + EMBED_MAX_SAMPLES]
        } else {
            trimmed
        };
        let stream = extractor.create_stream()?;
        stream.accept_waveform(TARGET_SAMPLE_RATE as i32, slice);
        stream.input_finished();
        if !extractor.is_ready(&stream) {
            return None;
        }
        let mut emb = extractor.compute(&stream)?;
        l2_normalize(&mut emb);
        Some((emb, active_s))
    }

    /// Определить спикера на дорожке микрофона (`mic`):
    /// - если эталон «Мой голос» (`_owner/owner.json`) не записан — возвращает `owner_name`;
    /// - если записан и сходство с владельцем `>= 0.50` — это владелец (`owner_name`);
    /// - если сходство `< 0.50` — говорит человек рядом в комнате: сверяем с базой голосов
    ///   или подписываем «В комнате» (не приписываем чужие слова владельцу!).
    pub fn identify_mic_chunk(&self, pcm_16k: &[f32], owner_name: &str) -> String {
        let Some(ref owner_ref) = self.owner_emb else {
            return owner_name.to_string();
        };
        let Some((emb, _)) = self.compute_chunk_embedding(pcm_16k) else {
            return owner_name.to_string();
        };
        self.identify_mic_embedding(&emb, owner_ref, owner_name)
    }

    pub fn identify_mic_embedding(
        &self,
        emb: &[f32],
        owner_ref: &[f32],
        owner_name: &str,
    ) -> String {
        let owner_sim = cosine_sim(emb, owner_ref);
        if owner_sim >= 0.50 {
            return owner_name.to_string();
        }
        let mut best: Option<(&str, f32)> = None;
        for (name, ref_embs) in &self.known_voices {
            if name == owner_name {
                continue;
            }
            let sim = max_voice_sim(emb, ref_embs);
            if best.is_none_or(|(_, b)| sim > b) {
                best = Some((name.as_str(), sim));
            }
        }
        if let Some((name, sim)) = best {
            if sim >= self.live_threshold && sim > owner_sim + 0.08 {
                return name.to_string();
            }
        }
        "В комнате".to_string()
    }

    /// Определить живого спикера по фрагменту 16 кГц PCM дорожки `sys`.
    /// Возвращает `(текущее_имя, список_переименований_(старое, новое))` для обновления ленты HUD.
    pub fn identify_sys_chunk(&mut self, pcm_16k: &[f32]) -> (String, Vec<(String, String)>) {
        let Some((emb, active_s)) = self.compute_chunk_embedding(pcm_16k) else {
            return (self.fallback_label(), Vec::new());
        };
        self.identify_sys_embedding(&emb, active_s)
    }

    /// Сопоставить уже извлечённый L2-нормированный эмбеддинг с онлайн-кластерами и базой голосов.
    pub fn identify_sys_embedding(
        &mut self,
        emb: &[f32],
        speech_s: f64,
    ) -> (String, Vec<(String, String)>) {
        if emb.is_empty() {
            return (self.fallback_label(), Vec::new());
        }

        let mut relabels: Vec<(String, String)> = Vec::new();

        // 1. Ищем ближайший онлайн-кластер
        let mut best_idx: Option<usize> = None;
        let mut best_sim = f32::NEG_INFINITY;
        let mut second_sim = f32::NEG_INFINITY;
        for (i, cl) in self.clusters.iter().enumerate() {
            let sim = cosine_sim(emb, &cl.centroid);
            if sim > best_sim {
                second_sim = best_sim;
                best_sim = sim;
                best_idx = Some(i);
            } else if sim > second_sim {
                second_sim = sim;
            }
        }

        // Важно: маленький отрыв между двумя существующими кластерами (`!margin_ok`)
        // НЕ создаёт третьего клона! Новый кластер заводится только при действительно
        // отличном голосе (`best_sim < LIVE_NEW_CLUSTER_COSINE`) и длинной активной речи (`>= 2.0 с`).
        let mut chosen_idx = if let Some(idx) = best_idx {
            let margin_ok = second_sim.is_infinite() || (best_sim - second_sim) >= LIVE_MARGIN;
            if best_sim >= LIVE_ASSIGN_COSINE {
                if margin_ok {
                    update_cluster_centroid(&mut self.clusters[idx], emb, speech_s);
                } else {
                    // Похожий голос, но между двумя кластерами — докидываем вес слегка, не плодя клон
                    update_cluster_centroid(&mut self.clusters[idx], emb, speech_s * 0.25);
                }
                idx
            } else if best_sim >= LIVE_NEW_CLUSTER_COSINE {
                // Пограничная зона (0.42..0.50): относим к ближайшему кластеру, не пачкая центроид
                idx
            } else if speech_s >= NEW_CLUSTER_MIN_SPEECH_S && self.clusters.len() < MAX_LIVE_CLUSTERS
            {
                self.push_cluster(emb, speech_s, &mut relabels)
            } else {
                // Слишком короткая фраза для заведения нового спикера — наследуем последнего/ближайшего
                self.last_cluster
                    .filter(|&i| i < self.clusters.len())
                    .unwrap_or(idx)
            }
        } else {
            self.push_cluster(emb, speech_s, &mut relabels)
        };

        // 2. Пытаемся опознать кластер по базе голосов (если имя ещё не закреплено)
        if self.clusters[chosen_idx].pinned_name.is_none() && !self.known_voices.is_empty() {
            let centroid = self.clusters[chosen_idx].centroid.clone();
            let mut db_best: Option<(String, f32)> = None;
            let mut db_second = f32::NEG_INFINITY;
            for (name, ref_embs) in &self.known_voices {
                let sim = max_voice_sim(&centroid, ref_embs);
                if db_best.as_ref().is_none_or(|(_, b)| sim > *b) {
                    if let Some((_, prev)) = db_best {
                        db_second = prev;
                    }
                    db_best = Some((name.clone(), sim));
                } else if sim > db_second {
                    db_second = sim;
                }
            }

            if let Some((cand_name, sim)) = db_best {
                let margin_ok = db_second.is_infinite() || (sim - db_second) >= LIVE_MARGIN;
                if sim >= self.live_threshold && margin_ok {
                    let cl = &mut self.clusters[chosen_idx];
                    if cl.candidate_name.as_deref() == Some(cand_name.as_str()) {
                        cl.candidate_hits += 1;
                    } else {
                        cl.candidate_name = Some(cand_name.clone());
                        cl.candidate_hits = 1;
                    }
                    let strong_threshold = (self.live_threshold + 0.07).min(0.75);
                    let strong_match = sim >= strong_threshold && cl.speech_s >= 2.0;
                    if (cl.candidate_hits >= 2 && cl.speech_s >= 2.5) || strong_match {
                        // Если другой кластер уже носит это имя — сливаем их вместе (один человек!)
                        if let Some(holder_idx) = self
                            .clusters
                            .iter()
                            .enumerate()
                            .find(|(i, c)| {
                                *i != chosen_idx && c.pinned_name.as_deref() == Some(cand_name.as_str())
                            })
                            .map(|(i, _)| i)
                        {
                            chosen_idx =
                                self.merge_cluster_into(holder_idx, chosen_idx, &mut relabels);
                        } else {
                            let old_display = self.clusters[chosen_idx].display_name().to_string();
                            self.clusters[chosen_idx].pinned_name = Some(cand_name.clone());
                            if old_display != cand_name {
                                relabels.push((old_display, cand_name));
                            }
                        }
                    }
                }
            }
        }

        // 3. Сливаем разошедшиеся кластеры одного голоса (порог SYS_MERGE = 0.57 из 0.6.8)
        chosen_idx = self.merge_similar_clusters(chosen_idx, &mut relabels);

        self.last_cluster = Some(chosen_idx);
        let display = self.clusters[chosen_idx].display_name().to_string();
        (display, relabels)
    }

    fn push_cluster(
        &mut self,
        emb: &[f32],
        speech_s: f64,
        relabels: &mut Vec<(String, String)>,
    ) -> usize {
        // Пока в звонке один безымянный собеседник, подпись — «Собеседник» (как в 0.6.8).
        // Когда появляется второй — переименовываем первого в «Собеседник 1», а нового в «Собеседник 2».
        let label = if self.clusters.is_empty() && self.next_cluster_num == 1 {
            self.next_cluster_num = 2;
            "Собеседник".to_string()
        } else {
            if let Some(first) = self.clusters.iter_mut().find(|c| c.label == "Собеседник") {
                first.label = "Собеседник 1".to_string();
                if first.pinned_name.is_none() {
                    relabels.push(("Собеседник".to_string(), "Собеседник 1".to_string()));
                }
            }
            let num = self.next_cluster_num;
            self.next_cluster_num += 1;
            format!("Собеседник {num}")
        };
        self.clusters.push(LiveCluster {
            label,
            centroid: emb.to_vec(),
            speech_s,
            pinned_name: None,
            candidate_name: None,
            candidate_hits: 0,
        });
        self.clusters.len() - 1
    }

    fn merge_similar_clusters(
        &mut self,
        mut tracked_idx: usize,
        relabels: &mut Vec<(String, String)>,
    ) -> usize {
        loop {
            let mut pair: Option<(usize, usize)> = None;
            let mut best = LIVE_MERGE_COSINE;
            for i in 0..self.clusters.len() {
                for j in (i + 1)..self.clusters.len() {
                    // Не сливаем два кластера с разными закреплёнными именами
                    if let (Some(a), Some(b)) = (
                        self.clusters[i].pinned_name.as_deref(),
                        self.clusters[j].pinned_name.as_deref(),
                    ) {
                        if a != b {
                            continue;
                        }
                    }
                    let sim = cosine_sim(&self.clusters[i].centroid, &self.clusters[j].centroid);
                    if sim >= best {
                        best = sim;
                        pair = Some((i, j));
                    }
                }
            }
            let Some((i, j)) = pair else {
                break;
            };
            // Сохраняем кластер с закреплённым именем либо более длинный (или более ранний)
            let (keep, drop_idx) = if self.clusters[j].pinned_name.is_some()
                && self.clusters[i].pinned_name.is_none()
            {
                (j, i)
            } else if self.clusters[i].pinned_name.is_some()
                && self.clusters[j].pinned_name.is_none()
            {
                (i, j)
            } else if self.clusters[j].speech_s > self.clusters[i].speech_s * 1.5 {
                (j, i)
            } else {
                (i, j)
            };
            let new_keep = self.merge_cluster_into(keep, drop_idx, relabels);
            if tracked_idx == drop_idx || tracked_idx == keep {
                tracked_idx = new_keep;
            } else if tracked_idx > drop_idx {
                tracked_idx -= 1;
            }
        }
        tracked_idx
    }

    fn merge_cluster_into(
        &mut self,
        keep_idx: usize,
        drop_idx: usize,
        relabels: &mut Vec<(String, String)>,
    ) -> usize {
        let old_display = self.clusters[drop_idx].display_name().to_string();
        let drop_centroid = self.clusters[drop_idx].centroid.clone();
        let drop_speech = self.clusters[drop_idx].speech_s;
        let drop_pinned = self.clusters[drop_idx].pinned_name.clone();

        {
            let keep = &mut self.clusters[keep_idx];
            update_cluster_centroid(keep, &drop_centroid, drop_speech);
            if keep.pinned_name.is_none() && drop_pinned.is_some() {
                let prev_keep = keep.display_name().to_string();
                keep.pinned_name = drop_pinned.clone();
                if let Some(ref new_name) = drop_pinned {
                    if prev_keep != *new_name {
                        relabels.push((prev_keep, new_name.clone()));
                    }
                }
            }
        }

        let keep_display = self.clusters[keep_idx].display_name().to_string();
        if old_display != keep_display {
            relabels.push((old_display, keep_display));
        }

        self.clusters.remove(drop_idx);
        let final_keep = if keep_idx > drop_idx {
            keep_idx - 1
        } else {
            keep_idx
        };
        if let Some(last) = self.last_cluster {
            self.last_cluster = Some(if last == drop_idx {
                final_keep
            } else if last > drop_idx {
                last - 1
            } else {
                last
            });
        }
        final_keep
    }

    fn fallback_label(&self) -> String {
        if let Some(idx) = self.last_cluster.and_then(|i| self.clusters.get(i)) {
            idx.display_name().to_string()
        } else {
            "Собеседник".to_string()
        }
    }
}

fn compute_live_threshold(voice_threshold: f32) -> f32 {
    (voice_threshold - 0.12).clamp(0.54, 0.68)
}

fn update_cluster_centroid(cl: &mut LiveCluster, emb: &[f32], add_s: f64) {
    let old_w = cl.speech_s.max(0.5) as f32;
    let new_w = add_s.max(0.25) as f32;
    for (c, &e) in cl.centroid.iter_mut().zip(emb.iter()) {
        *c = *c * old_w + e * new_w;
    }
    l2_normalize(&mut cl.centroid);
    cl.speech_s += add_s;
}

fn max_voice_sim(emb: &[f32], refs: &[Vec<f32>]) -> f32 {
    refs.iter()
        .map(|r| cosine_sim(emb, r))
        .fold(f32::NEG_INFINITY, f32::max)
}

/// Загрузить из `voices/*.json` все L2-нормированные образцы человека + его чистый центроид
/// (как `_score_of` в 0.6.8: `max` по образцам точнее при разных микрофонах и коротких live-клипах).
fn load_voice_samples_db(voices_dir: &Path) -> Vec<(String, Vec<Vec<f32>>)> {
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
        let mut refs: Vec<Vec<f32>> = vf
            .samples
            .into_iter()
            .filter(|s| !s.embedding.is_empty())
            .map(|mut s| {
                l2_normalize(&mut s.embedding);
                s.embedding
            })
            .collect();
        if refs.is_empty() {
            continue;
        }
        if refs.len() >= 2 {
            if let Some(centroid) = compute_clean_centroid(&refs) {
                refs.insert(0, centroid);
            }
        }
        out.push((name, refs));
    }
    out
}

/// Обрезать ведущую и хвостовую тишину буфера VAD и посчитать длительность реальной активной речи.
/// Возвращает `(срез_без_краевой_тишины, active_speech_s)`.
pub fn trim_speech_and_measure(pcm_16k: &[f32]) -> Option<(&[f32], f64)> {
    if pcm_16k.len() < FRAME_SAMPLES {
        return None;
    }
    let frames = pcm_16k.as_chunks::<FRAME_SAMPLES>().0;
    if frames.is_empty() {
        return None;
    }
    let mut rms_list = Vec::with_capacity(frames.len());
    let mut peak_rms = 0.0f32;
    for fr in frames {
        let sum_sq: f32 = fr.iter().map(|&x| x * x).sum();
        let rms = (sum_sq / FRAME_SAMPLES as f32).sqrt();
        if rms > peak_rms {
            peak_rms = rms;
        }
        rms_list.push(rms);
    }
    // Если весь чанк — тихий фоновый шум (< 0.005 RMS), речи в нём нет
    if peak_rms < 0.005 {
        return None;
    }
    // Адаптивный порог активного фрейма: учитывает и тихих собеседников, и громкие голоса
    let floor = (peak_rms * 0.12).clamp(0.004, 0.015);
    let mut first_active: Option<usize> = None;
    let mut last_active: usize = 0;
    let mut active_frames: usize = 0;
    for (i, &rms) in rms_list.iter().enumerate() {
        if rms >= floor {
            if first_active.is_none() {
                first_active = Some(i);
            }
            last_active = i;
            active_frames += 1;
        }
    }
    let first = first_active?;
    let active_s = (active_frames * FRAME_SAMPLES) as f64 / TARGET_SAMPLE_RATE as f64;
    // Оставляем небольшой мягкий запас ±3 фрейма (60 мс) по краям речи
    let start_idx = first.saturating_sub(3) * FRAME_SAMPLES;
    let end_idx = ((last_active + 4) * FRAME_SAMPLES).min(pcm_16k.len());
    Some((&pcm_16k[start_idx..end_idx], active_s))
}

fn norm_words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .replace('ё', "е")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

/// Проверить, является ли живая реплика микрофона эхом недавних реплик собеседников (`sys`).
pub fn is_live_mic_echo(
    mic_text: &str,
    mic_start: f64,
    recent_sys: &[(f64, f64, String)],
) -> bool {
    let mic_words = norm_words(mic_text);
    if mic_words.is_empty() {
        return false;
    }
    let mut sys_pool: Vec<String> = Vec::new();
    for (s_start, s_end, s_text) in recent_sys {
        if *s_end >= mic_start - 4.0 && *s_start <= mic_start + 2.5 {
            sys_pool.extend(norm_words(s_text));
        }
    }
    if sys_pool.is_empty() {
        return false;
    }
    if mic_words.len() == 1 {
        let w = &mic_words[0];
        return w.chars().count() >= 5 && sys_pool.iter().any(|sw| sw == w);
    }
    let matched = mic_words
        .iter()
        .filter(|mw| sys_pool.iter().any(|sw| sw == *mw))
        .count();
    (matched as f64 / mic_words.len() as f64) >= 0.60
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(mut v: Vec<f32>) -> Vec<f32> {
        l2_normalize(&mut v);
        v
    }

    #[test]
    fn identifies_known_voice_and_emits_retroactive_relabel() {
        let ilya = unit(vec![1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        let nikita = unit(vec![0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);

        let mut tracker =
            LiveVoiceTracker::new_for_test(vec![("Илья".into(), ilya), ("Никита".into(), nikita)], 0.72);

        // Первая фраза с умеренным сходством (~0.64 >= live_threshold 0.60, но < strong 0.67):
        // пока «Собеседник» (один безымянный голос)
        let mut clip1 = vec![0.0f32; 8];
        clip1[0] = 0.64;
        clip1[2] = (1.0 - 0.64f32 * 0.64).sqrt();
        let (lbl1, rel1) = tracker.identify_sys_embedding(&clip1, 2.0);
        assert_eq!(lbl1, "Собеседник");
        assert!(rel1.is_empty());

        // Вторая фраза того же голоса -> 2-е подтверждение подряд, закрепляется «Илья» с relabel!
        let (lbl2, rel2) = tracker.identify_sys_embedding(&clip1, 2.0);
        assert_eq!(lbl2, "Илья");
        assert_eq!(rel2, vec![("Собеседник".into(), "Илья".into())]);

        // Сильное совпадение нового голоса (cos = 1.0, speech = 2.5 с) -> узнаётся сразу
        let clip_nik = unit(vec![0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        let (lbl3, rel3) = tracker.identify_sys_embedding(&clip_nik, 2.5);
        assert_eq!(lbl3, "Никита");
        assert!(rel3.iter().any(|(_, to)| to == "Никита"));
    }

    #[test]
    fn single_drifting_speaker_never_explodes_into_clones_and_recognizes_at_high_threshold() {
        // Сценарий со скриншота: один человек из базы говорит подряд 8 реплик с естественным
        // разбросом коротких клипов (cos 0.50–0.75) при voice_threshold = 0.80 (live = 0.68).
        let ilya = unit(vec![1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        let mut tracker = LiveVoiceTracker::new_for_test(vec![("Илья".into(), ilya)], 0.80);

        let clips = [
            (unit(vec![0.70, 0.50, 0.50, 0.0, 0.0, 0.0, 0.0, 0.0]), 2.5),
            (unit(vec![0.72, -0.45, 0.52, 0.0, 0.0, 0.0, 0.0, 0.0]), 2.2),
            (unit(vec![0.68, 0.40, -0.60, 0.0, 0.0, 0.0, 0.0, 0.0]), 2.8),
            (unit(vec![0.75, 0.10, 0.10, 0.65, 0.0, 0.0, 0.0, 0.0]), 3.0),
            (unit(vec![0.74, -0.10, -0.10, -0.65, 0.0, 0.0, 0.0, 0.0]), 2.4),
        ];

        let mut last_label = String::new();
        for (clip, dur) in &clips {
            let (lbl, _) = tracker.identify_sys_embedding(clip, *dur);
            last_label = lbl;
        }
        assert_eq!(
            tracker.clusters.len(),
            1,
            "Один человек с естественным дрейфом НЕ должен дробиться на несколько кластеров"
        );
        assert_eq!(
            last_label, "Илья",
            "Накопленный центроид должен уверенно узнать человека из базы даже при voice_threshold=0.80"
        );
    }

    #[test]
    fn trim_speech_rejects_short_syllable_padded_with_vad_silence() {
        // 2.0 с буфер из Silero VAD, где только 0.25 с речи ("По") и 1.75 с тишины
        let mut pcm = vec![0.0005f32; TARGET_SAMPLE_RATE as usize * 2];
        let speech_start = TARGET_SAMPLE_RATE as usize / 2;
        let speech_len = TARGET_SAMPLE_RATE as usize / 4; // 0.25 с
        for s in &mut pcm[speech_start..speech_start + speech_len] {
            *s = 0.2;
        }
        let (_, active_s) = trim_speech_and_measure(&pcm).expect("speech present");
        assert!(
            active_s < ACTIVE_SPEECH_MIN_S,
            "0.25 с слог с хвостом тишины ({active_s:.2} с) не должен проходить порог WeSpeaker"
        );
    }

    #[test]
    fn identify_mic_separates_room_speaker_from_owner() {
        let owner = unit(vec![1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        let ilya = unit(vec![0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        let stranger = unit(vec![0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0]);

        let tracker = LiveVoiceTracker::new_for_test(vec![("Илья".into(), ilya.clone())], 0.72);
        // Голос владельца -> «Вы»
        assert_eq!(tracker.identify_mic_embedding(&owner, &owner, "Вы"), "Вы");
        // Голос известного коллеги в комнате -> «Илья»
        assert_eq!(tracker.identify_mic_embedding(&ilya, &owner, "Вы"), "Илья");
        // Незнакомый голос в комнате -> «В комнате», а не «Вы»
        assert_eq!(
            tracker.identify_mic_embedding(&stranger, &owner, "Вы"),
            "В комнате"
        );
    }

    #[test]
    fn detects_live_mic_echo_and_preserves_genuine_replies() {
        let recent_sys = vec![(
            10.0,
            15.0,
            "Давайте сегодня проверим релизный пайплайн на тестовом кластере".to_string(),
        )];
        assert!(is_live_mic_echo(
            "проверим релизный пайплайн на тестовом",
            14.2,
            &recent_sys
        ));
        assert!(!is_live_mic_echo(
            "Да, хорошо, я займусь этим после обеда",
            14.5,
            &recent_sys
        ));
        assert!(!is_live_mic_echo(
            "проверим релизный пайплайн на тестовом",
            28.0,
            &recent_sys
        ));
    }
}
