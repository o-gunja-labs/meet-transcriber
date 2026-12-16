//! Онлайн-узнавание голосов и живое подавление эха микрофона для `LiveHud`.
//!
//! Алгоритм откалиброван по 0.6.8 (`live_voices.py`):
//! - Короткий речевой клип (1.5–3.0 с) против центроида целой встречи даёт косинус ниже
//!   офлайнового порога (`live_threshold = (voice_threshold - 0.10).clamp(0.54, 0.72)`).
//! - Онлайн-кластеры накапливают взвешенный по длительности центроид и закрепляют имя
//!   после 2 подтверждений подряд (или сразу при сильном совпадении `>= live_threshold + 0.08`),
//!   возвращая переименование задним числом `(old_label, new_name)` для ленты HUD.

use crate::audio::TARGET_SAMPLE_RATE;
use crate::diarize::{
    cosine_sim, default_embedding_provider, l2_normalize, load_owner_voice, load_voice_db,
};
use crate::models::{model_path, perf_cores, MODEL_WESPEAKER_R34};
use sherpa_onnx::{SpeakerEmbeddingExtractor, SpeakerEmbeddingExtractorConfig};
use std::path::Path;

const EMBED_MIN_SAMPLES: usize = (TARGET_SAMPLE_RATE as usize * 3) / 2; // 1.5 с
const EMBED_MAX_SAMPLES: usize = TARGET_SAMPLE_RATE as usize * 3; // 3.0 с (середина окна)
const LIVE_ASSIGN_COSINE: f32 = 0.60;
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

pub struct LiveVoiceTracker {
    extractor: Option<SpeakerEmbeddingExtractor>,
    known_voices: Vec<(String, Vec<f32>)>,
    owner_emb: Option<Vec<f32>>,
    clusters: Vec<LiveCluster>,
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
        let known_voices = load_voice_db(voices_dir);
        let owner_emb = load_owner_voice(voices_dir, None).map(|(_, emb)| emb);
        Some(Self {
            extractor: Some(extractor),
            known_voices,
            owner_emb,
            clusters: Vec::new(),
            last_cluster: None,
            live_threshold: (voice_threshold - 0.10).clamp(0.54, 0.72),
        })
    }

    #[cfg(test)]
    fn new_for_test(known_voices: Vec<(String, Vec<f32>)>, voice_threshold: f32) -> Self {
        Self {
            extractor: None,
            known_voices,
            owner_emb: None,
            clusters: Vec::new(),
            last_cluster: None,
            live_threshold: (voice_threshold - 0.10).clamp(0.54, 0.72),
        }
    }

    fn compute_chunk_embedding(&self, pcm_16k: &[f32]) -> Option<Vec<f32>> {
        if pcm_16k.len() < EMBED_MIN_SAMPLES {
            return None;
        }
        let extractor = self.extractor.as_ref()?;
        let slice = if pcm_16k.len() > EMBED_MAX_SAMPLES {
            let start = (pcm_16k.len() - EMBED_MAX_SAMPLES) / 2;
            &pcm_16k[start..start + EMBED_MAX_SAMPLES]
        } else {
            pcm_16k
        };
        let stream = extractor.create_stream()?;
        stream.accept_waveform(TARGET_SAMPLE_RATE as i32, slice);
        stream.input_finished();
        if !extractor.is_ready(&stream) {
            return None;
        }
        let mut emb = extractor.compute(&stream)?;
        l2_normalize(&mut emb);
        Some(emb)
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
        let Some(emb) = self.compute_chunk_embedding(pcm_16k) else {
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
        for (name, ref_emb) in &self.known_voices {
            if name == owner_name {
                continue;
            }
            let sim = cosine_sim(emb, ref_emb);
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
    /// Возвращает `(текущее_имя, Option<(старая_метка, новое_имя)>)` для переименования задним числом.
    pub fn identify_sys_chunk(&mut self, pcm_16k: &[f32]) -> (String, Option<(String, String)>) {
        let dur_s = pcm_16k.len() as f64 / TARGET_SAMPLE_RATE as f64;
        let Some(emb) = self.compute_chunk_embedding(pcm_16k) else {
            return (self.fallback_label(), None);
        };
        self.identify_sys_embedding(&emb, dur_s)
    }

    /// Сопоставить уже извлечённый L2-нормированный эмбеддинг с онлайн-кластерами и базой голосов.
    pub fn identify_sys_embedding(
        &mut self,
        emb: &[f32],
        dur_s: f64,
    ) -> (String, Option<(String, String)>) {
        if emb.is_empty() {
            return (self.fallback_label(), None);
        }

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

        let chosen_idx = if let Some(idx) = best_idx {
            let margin_ok = second_sim.is_infinite() || (best_sim - second_sim) >= LIVE_MARGIN;
            if best_sim >= LIVE_ASSIGN_COSINE && margin_ok {
                let cl = &mut self.clusters[idx];
                let old_w = cl.speech_s.max(0.5) as f32;
                let new_w = dur_s.max(0.5) as f32;
                for (c, &e) in cl.centroid.iter_mut().zip(emb.iter()) {
                    *c = *c * old_w + e * new_w;
                }
                l2_normalize(&mut cl.centroid);
                cl.speech_s += dur_s;
                idx
            } else if dur_s >= 1.5 && self.clusters.len() < MAX_LIVE_CLUSTERS {
                self.push_cluster(emb, dur_s)
            } else {
                idx
            }
        } else {
            self.push_cluster(emb, dur_s)
        };

        self.last_cluster = Some(chosen_idx);

        // 2. Пытаемся опознать кластер по базе голосов (если имя ещё не закреплено)
        let mut relabel: Option<(String, String)> = None;
        if self.clusters[chosen_idx].pinned_name.is_none() && !self.known_voices.is_empty() {
            let taken: Vec<String> = self
                .clusters
                .iter()
                .filter_map(|c| c.pinned_name.clone())
                .collect();
            let centroid = &self.clusters[chosen_idx].centroid;
            let mut db_best: Option<(&str, f32)> = None;
            let mut db_second = f32::NEG_INFINITY;
            for (name, ref_emb) in &self.known_voices {
                if taken.iter().any(|t| t == name) {
                    continue;
                }
                let sim = cosine_sim(centroid, ref_emb);
                if db_best.is_none_or(|(_, b)| sim > b) {
                    if let Some((_, prev)) = db_best {
                        db_second = prev;
                    }
                    db_best = Some((name.as_str(), sim));
                } else if sim > db_second {
                    db_second = sim;
                }
            }

            if let Some((cand_name, sim)) = db_best {
                let margin_ok = db_second.is_infinite() || (sim - db_second) >= LIVE_MARGIN;
                if sim >= self.live_threshold && margin_ok {
                    let cl = &mut self.clusters[chosen_idx];
                    if cl.candidate_name.as_deref() == Some(cand_name) {
                        cl.candidate_hits += 1;
                    } else {
                        cl.candidate_name = Some(cand_name.to_string());
                        cl.candidate_hits = 1;
                    }
                    let strong_match = sim >= self.live_threshold + 0.08;
                    if (cl.candidate_hits >= 2 && cl.speech_s >= 2.5) || strong_match {
                        let old_label = cl.label.clone();
                        cl.pinned_name = Some(cand_name.to_string());
                        if old_label != cand_name {
                            relabel = Some((old_label, cand_name.to_string()));
                        }
                    }
                }
            }
        }

        let display = self.clusters[chosen_idx]
            .pinned_name
            .clone()
            .unwrap_or_else(|| self.clusters[chosen_idx].label.clone());
        (display, relabel)
    }

    fn push_cluster(&mut self, emb: &[f32], dur_s: f64) -> usize {
        let num = self.clusters.len() + 1;
        let label = format!("Собеседник {num}");
        self.clusters.push(LiveCluster {
            label,
            centroid: emb.to_vec(),
            speech_s: dur_s,
            pinned_name: None,
            candidate_name: None,
            candidate_hits: 0,
        });
        self.clusters.len() - 1
    }

    fn fallback_label(&self) -> String {
        if let Some(idx) = self.last_cluster.and_then(|i| self.clusters.get(i)) {
            idx.pinned_name
                .clone()
                .unwrap_or_else(|| idx.label.clone())
        } else {
            "Собеседник 1".to_string()
        }
    }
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

    #[test]
    fn identifies_known_voice_and_emits_retroactive_relabel() {
        let mut ilya = vec![0.0f32; 8];
        ilya[0] = 1.0;
        let mut nikita = vec![0.0f32; 8];
        nikita[1] = 1.0;

        let mut tracker =
            LiveVoiceTracker::new_for_test(vec![("Илья".into(), ilya.clone()), ("Никита".into(), nikita)], 0.72);

        // Первая фраза с умеренным сходством (~0.66) -> копит первое подтверждение, пока «Собеседник 1»
        let mut clip1 = vec![0.0f32; 8];
        clip1[0] = 0.66;
        clip1[2] = (1.0 - 0.66f32 * 0.66).sqrt();
        let (lbl1, rel1) = tracker.identify_sys_embedding(&clip1, 2.0);
        assert_eq!(lbl1, "Собеседник 1");
        assert!(rel1.is_none());

        // Вторая фраза того же голоса -> 2-е подтверждение подряд, закрепляется «Илья» с relabel!
        let (lbl2, rel2) = tracker.identify_sys_embedding(&clip1, 2.0);
        assert_eq!(lbl2, "Илья");
        assert_eq!(rel2, Some(("Собеседник 1".into(), "Илья".into())));

        // Сильное совпадение нового голоса (cos = 1.0) -> узнаётся сразу
        let mut clip_nik = vec![0.0f32; 8];
        clip_nik[1] = 1.0;
        let (lbl3, rel3) = tracker.identify_sys_embedding(&clip_nik, 2.0);
        assert_eq!(lbl3, "Никита");
        assert_eq!(rel3, Some(("Собеседник 2".into(), "Никита".into())));
    }

    #[test]
    fn identify_mic_separates_room_speaker_from_owner() {
        let mut owner = vec![0.0f32; 8];
        owner[0] = 1.0;
        let mut ilya = vec![0.0f32; 8];
        ilya[1] = 1.0;
        let mut stranger = vec![0.0f32; 8];
        stranger[2] = 1.0;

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
        assert!(!is_live_mic_echo("Да, хорошо, я займусь этим после обеда", 14.5, &recent_sys));
        assert!(!is_live_mic_echo(
            "проверим релизный пайплайн на тестовом",
            28.0,
            &recent_sys
        ));
    }
}
