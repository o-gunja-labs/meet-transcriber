//! Разделение нескольких говорящих в одном микрофоне (`mic_speakers` / «в комнате»).
//!
//! Порт и улучшение `mic_split.py` из 0.6.8:
//! - Режет речь `mic` на окна 1.2–3.0 с по словам ASR (разрыв по паузе > 0.3 с).
//! - Извлекает L2-нормированные 256-dim эмбеддинги WeSpeaker через уже загруженный `Diarizer`.
//! - Быстрый путь: если есть «Мой голос» (`_owner/owner.json`) и ≥ 95% окон совпадают с владельцем
//!   (`cos >= 0.45`), сразу возвращает `owner_name` без кластеризации.
//! - При 2+ голосах выполняет взвешенную AHC-кластеризацию (порог остановки `0.35`),
//!   определяет владельца, сверяет остальных с кластерами `sys` (`>= 0.65`) и базой голосов,
//!   а незнакомых подписывает `SPEAKER_M0`, `SPEAKER_M1`… («Спикер N»).
//! - В отличие от 0.6.8, работает и без записанного «Моего голоса»: если AHC находит ≥ 2
//!   чётко разделимых голоса (`cos < 0.50`, каждый ≥ 2.5 с), они всё равно разделяются!

use crate::asr::RawSegment;
use crate::audio::TARGET_SAMPLE_RATE;
use crate::diarize::{
    cosine_sim, l2_normalize, load_owner_voice, load_voice_db, Diarizer, SpeakerCluster,
};
use crate::post::AttributedSegment;
use meet_core::{Segment, WordTiming};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;

const WIN_GAP_S: f64 = 0.30;
const WIN_MAX_S: f64 = 3.0;
const EMBED_MIN_S: f64 = 0.80;
const FAST_MIN_VOICED_S: f64 = 4.0;
const FAST_SHARE: f64 = 0.95;
const T_WIN_FAST: f32 = 0.45;
const AHC_STOP: f32 = 0.35;
const T_OWN: f32 = 0.72;
const T_OWN_SOFT: f32 = 0.58;
const T_OWN_MARGIN: f32 = 0.08;
const T_OTHER: f32 = 0.62;
const MIN_ROOM_S: f64 = 2.5;
const NO_OWNER_SEPARATION_COS: f32 = 0.50;
const SYS_LINK_COS: f32 = 0.65;
const INHERIT_MAX_GAP_S: f64 = 2.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MicSplitReport {
    pub status: String,
    pub fast: bool,
    pub has_owner_profile: bool,
    pub speakers_found: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub room_speakers: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct MicSplitOutput {
    pub segments: Vec<AttributedSegment>,
    pub extra_clusters: Vec<SpeakerCluster>,
    pub report: MicSplitReport,
}

#[derive(Debug, Clone)]
struct MicWindow {
    start: f64,
    end: f64,
    embedding: Option<Vec<f32>>,
    assigned_speaker: Option<String>,
    uncertain: bool,
}

const FAST_PROBE_MAX_WINDOWS: usize = 24;
const FAST_PROBE_MIN_SAMPLES: usize = 12;
const FAST_PROBE_OWNER_COS: f32 = 0.50;

/// Разделить реплики микрофона между владельцем и коллегами в комнате.
#[allow(clippy::too_many_arguments)]
pub fn split_mic_segments(
    mic_segs: Vec<RawSegment>,
    mic_pcm: &[f32],
    diarizer: &Diarizer,
    voices_dir: &Path,
    owner_name: &str,
    voice_threshold: f32,
    sys_clusters: &[SpeakerCluster],
    num_speakers_hint: Option<i32>,
) -> MicSplitOutput {
    if mic_segs.is_empty() || mic_pcm.is_empty() {
        return passthrough_owner(mic_segs, owner_name, false, "empty");
    }

    let owner_voice = load_owner_voice(voices_dir, Some(owner_name));
    let voice_db = load_voice_db(voices_dir);

    let mut windows = build_windows(&mic_segs);
    let min_samples = TARGET_SAMPLE_RATE as usize / 2;
    let eligible: Vec<usize> = windows
        .iter()
        .enumerate()
        .filter_map(|(idx, win)| {
            if (win.end - win.start) < EMBED_MIN_S {
                return None;
            }
            let i0 = ((win.start * TARGET_SAMPLE_RATE as f64).floor() as usize).min(mic_pcm.len());
            let i1 = ((win.end * TARGET_SAMPLE_RATE as f64).ceil() as usize).min(mic_pcm.len());
            (i1 > i0 + min_samples).then_some(idx)
        })
        .collect();

    // Стратифицированный быстрый зонд: на длинных встречах (> 24 окон) с сохранённым
    // «Моим голосом» сначала проверяем 24 равномерно распределённых окна по всей встрече.
    // Если все уверенно совпадают с владельцем (cos >= 0.50), пропускаем ~90% остальных окон.
    if num_speakers_hint.is_none() && eligible.len() > FAST_PROBE_MAX_WINDOWS {
        if let Some((ref owner_lbl, ref owner_emb)) = owner_voice {
            let n = eligible.len();
            let mut probe_count = 0usize;
            let mut probe_voiced_s = 0.0f64;
            let mut all_owner = true;
            for k in 0..FAST_PROBE_MAX_WINDOWS {
                let pos = (k * (n - 1)) / (FAST_PROBE_MAX_WINDOWS - 1);
                let idx = eligible[pos];
                let win = &mut windows[idx];
                if win.embedding.is_some() {
                    continue;
                }
                let i0 =
                    ((win.start * TARGET_SAMPLE_RATE as f64).floor() as usize).min(mic_pcm.len());
                let i1 =
                    ((win.end * TARGET_SAMPLE_RATE as f64).ceil() as usize).min(mic_pcm.len());
                if let Some(emb) = diarizer.extract_embedding(&mic_pcm[i0..i1]) {
                    let sim = cosine_sim(&emb, owner_emb);
                    probe_count += 1;
                    probe_voiced_s += win.end - win.start;
                    win.embedding = Some(emb);
                    if sim < FAST_PROBE_OWNER_COS {
                        all_owner = false;
                        break;
                    }
                }
            }
            if all_owner
                && probe_count >= FAST_PROBE_MIN_SAMPLES
                && probe_voiced_s >= FAST_MIN_VOICED_S
            {
                return passthrough_owner(mic_segs, owner_lbl, true, "fast_owner_probe");
            }
        }
    }

    // Досчитываем эмбеддинги для оставшихся окон (уже посчитанные при зонде переиспользуются;
    // на CPU считаем параллельно в std::thread::scope, ускоряя очные встречи в 3–4×).
    let remaining: Vec<(usize, usize, usize)> = eligible
        .into_iter()
        .filter_map(|idx| {
            let win = &windows[idx];
            if win.embedding.is_some() {
                return None;
            }
            let i0 = ((win.start * TARGET_SAMPLE_RATE as f64).floor() as usize).min(mic_pcm.len());
            let i1 = ((win.end * TARGET_SAMPLE_RATE as f64).ceil() as usize).min(mic_pcm.len());
            Some((idx, i0, i1))
        })
        .collect();
    if !remaining.is_empty() {
        let workers = if diarizer.uses_gpu() {
            1
        } else {
            (crate::models::perf_cores() as usize)
                .clamp(1, 4)
                .min(remaining.len())
        };
        if workers > 1 && remaining.len() >= 3 {
            let next_pos = std::sync::atomic::AtomicUsize::new(0);
            let slots: Vec<std::sync::Mutex<Option<Vec<f32>>>> = (0..remaining.len())
                .map(|_| std::sync::Mutex::new(None))
                .collect();
            std::thread::scope(|s| {
                for _ in 0..workers {
                    let next_ref = &next_pos;
                    let rem_ref = &remaining;
                    let slots_ref = &slots;
                    s.spawn(move || loop {
                        let p = next_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if p >= rem_ref.len() {
                            break;
                        }
                        let (_, i0, i1) = rem_ref[p];
                        *slots_ref[p].lock().unwrap() = diarizer.extract_embedding(&mic_pcm[i0..i1]);
                    });
                }
            });
            for ((idx, _, _), slot) in remaining.into_iter().zip(slots) {
                windows[idx].embedding = slot.into_inner().unwrap();
            }
        } else {
            for (idx, i0, i1) in remaining {
                windows[idx].embedding = diarizer.extract_embedding(&mic_pcm[i0..i1]);
            }
        }
    }

    let (win_assignments, extra_clusters, report) = cluster_and_label_windows(
        &windows,
        owner_name,
        owner_voice.as_ref().map(|(n, e)| (n.as_str(), e.as_slice())),
        &voice_db,
        voice_threshold,
        sys_clusters,
        num_speakers_hint,
    );

    if report.fast || report.speakers_found <= 1 {
        let speaker = win_assignments
            .iter()
            .find_map(|(spk, _)| spk.as_deref())
            .unwrap_or(owner_name)
            .to_string();
        let segments: Vec<AttributedSegment> = mic_segs
            .into_iter()
            .map(|m| AttributedSegment {
                seg: Segment {
                    start: m.start,
                    end: m.end,
                    speaker: speaker.clone(),
                    text: m.text,
                    uncertain: m.avg_confidence < 0.55,
                    overlap: false,
                    track: Some("mic".into()),
                    extra: Default::default(),
                },
                words: m.words,
            })
            .collect();
        return MicSplitOutput {
            segments,
            extra_clusters,
            report,
        };
    }

    for (win, (spk, unc)) in windows.iter_mut().zip(win_assignments) {
        win.assigned_speaker = spk;
        win.uncertain = unc;
    }

    let mut out_segments = Vec::with_capacity(mic_segs.len());
    for seg in mic_segs {
        out_segments.extend(attribute_mic_segment(seg, &windows, owner_name));
    }

    MicSplitOutput {
        segments: out_segments,
        extra_clusters,
        report,
    }
}

fn passthrough_owner(
    mic_segs: Vec<RawSegment>,
    owner_name: &str,
    has_owner_profile: bool,
    status: &str,
) -> MicSplitOutput {
    let segments: Vec<AttributedSegment> = mic_segs
        .into_iter()
        .map(|m| AttributedSegment {
            seg: Segment {
                start: m.start,
                end: m.end,
                speaker: owner_name.to_string(),
                text: m.text,
                uncertain: m.avg_confidence < 0.55,
                overlap: false,
                track: Some("mic".into()),
                extra: Default::default(),
            },
            words: m.words,
        })
        .collect();
    let speakers_found = usize::from(!segments.is_empty());
    MicSplitOutput {
        segments,
        extra_clusters: Vec::new(),
        report: MicSplitReport {
            status: status.to_string(),
            fast: true,
            has_owner_profile,
            speakers_found,
            room_speakers: Vec::new(),
        },
    }
}

fn build_windows(mic_segs: &[RawSegment]) -> Vec<MicWindow> {
    let mut windows = Vec::new();
    for seg in mic_segs {
        if seg.words.is_empty() {
            let mut cur = seg.start;
            while cur < seg.end {
                let next = (cur + WIN_MAX_S).min(seg.end);
                windows.push(MicWindow {
                    start: cur,
                    end: next,
                    embedding: None,
                    assigned_speaker: None,
                    uncertain: false,
                });
                cur = next;
            }
            continue;
        }
        let mut cur_start = seg.words[0].start;
        let mut cur_end = seg.words[0].end;
        for w in seg.words.iter().skip(1) {
            let gap = (w.start - cur_end).max(0.0);
            let next_len = (w.end - cur_start).max(0.0);
            if gap > WIN_GAP_S || next_len > WIN_MAX_S {
                windows.push(MicWindow {
                    start: cur_start,
                    end: cur_end.max(cur_start + 0.05),
                    embedding: None,
                    assigned_speaker: None,
                    uncertain: false,
                });
                cur_start = w.start;
                cur_end = w.end;
            } else {
                cur_end = cur_end.max(w.end);
            }
        }
        windows.push(MicWindow {
            start: cur_start,
            end: cur_end.max(cur_start + 0.05),
            embedding: None,
            assigned_speaker: None,
            uncertain: false,
        });
    }
    windows
}

type WindowLabelResult = (
    Vec<(Option<String>, bool)>,
    Vec<SpeakerCluster>,
    MicSplitReport,
);

fn cluster_and_label_windows(
    windows: &[MicWindow],
    owner_name: &str,
    owner_voice: Option<(&str, &[f32])>,
    voice_db: &[(String, Vec<f32>)],
    voice_threshold: f32,
    sys_clusters: &[SpeakerCluster],
    num_speakers_hint: Option<i32>,
) -> WindowLabelResult {
    let voiced_indices: Vec<usize> = windows
        .iter()
        .enumerate()
        .filter_map(|(i, w)| w.embedding.as_ref().map(|_| i))
        .collect();

    let total_voiced_s: f64 = voiced_indices
        .iter()
        .map(|&i| (windows[i].end - windows[i].start).max(0.0))
        .sum();

    if voiced_indices.len() < 2 || total_voiced_s < MIN_ROOM_S {
        let ans = vec![(Some(owner_name.to_string()), false); windows.len()];
        return (
            ans,
            Vec::new(),
            MicSplitReport {
                status: "too_short".into(),
                fast: true,
                has_owner_profile: owner_voice.is_some(),
                speakers_found: 1,
                room_speakers: Vec::new(),
            },
        );
    }

    // 1. Быстрый путь: если есть профиль владельца и ≥95% длительности окон с ним совпадает
    if let Some((_, owner_emb)) = owner_voice {
        if total_voiced_s >= FAST_MIN_VOICED_S {
            let own_s: f64 = voiced_indices
                .iter()
                .filter(|&&i| {
                    windows[i]
                        .embedding
                        .as_deref()
                        .is_some_and(|e| cosine_sim(e, owner_emb) >= T_WIN_FAST)
                })
                .map(|&i| (windows[i].end - windows[i].start).max(0.0))
                .sum();
            if own_s / total_voiced_s >= FAST_SHARE {
                let ans = vec![(Some(owner_name.to_string()), false); windows.len()];
                return (
                    ans,
                    Vec::new(),
                    MicSplitReport {
                        status: "ok".into(),
                        fast: true,
                        has_owner_profile: true,
                        speakers_found: 1,
                        room_speakers: Vec::new(),
                    },
                );
            }
        }
    }

    // 2. Взвешенная average-linkage AHC-кластеризация эмбеддингов окон
    let items: Vec<(usize, Vec<f32>, f64)> = voiced_indices
        .iter()
        .map(|&i| {
            (
                i,
                windows[i].embedding.clone().unwrap(),
                (windows[i].end - windows[i].start).max(0.5),
            )
        })
        .collect();

    let raw_clusters = ahc_cluster_windows(&items, AHC_STOP, num_speakers_hint);
    if raw_clusters.len() <= 1 {
        let ans = vec![(Some(owner_name.to_string()), false); windows.len()];
        return (
            ans,
            Vec::new(),
            MicSplitReport {
                status: "single_speaker".into(),
                fast: false,
                has_owner_profile: owner_voice.is_some(),
                speakers_found: 1,
                room_speakers: Vec::new(),
            },
        );
    }

    // Сортируем кластеры по времени первого появления (удобно для нумерации «Спикер N»)
    let mut clusters = raw_clusters;
    clusters.sort_by(|a, b| {
        let fa = a
            .members
            .iter()
            .map(|&i| windows[i].start)
            .fold(f64::INFINITY, f64::min);
        let fb = b
            .members
            .iter()
            .map(|&i| windows[i].start)
            .fold(f64::INFINITY, f64::min);
        fa.partial_cmp(&fb).unwrap_or(std::cmp::Ordering::Equal)
    });

    // Определяем уже занятые номера «Спикер N» из sys_clusters, чтобы не пересекаться
    let mut next_spk_num = next_free_speaker_number(sys_clusters);
    let mut used_names: HashSet<String> = HashSet::new();
    let mut cluster_names: Vec<(String, bool, bool)> = Vec::with_capacity(clusters.len());
    // (display_name, is_uncertain, is_room_extra)

    if let Some((owner_display, owner_emb)) = owner_voice {
        let scores: Vec<f32> = clusters
            .iter()
            .map(|c| cosine_sim(&c.centroid, owner_emb))
            .collect();
        let best_idx = scores
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(i, _)| i);
        let second_best = scores
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != best_idx)
            .map(|(_, &s)| s)
            .fold(-1.0f32, f32::max);

        for (ci, c) in clusters.iter().enumerate() {
            let sc = scores[ci];
            let is_owner = sc >= T_OWN
                || (Some(ci) == best_idx
                    && sc >= T_OWN_SOFT
                    && (sc - second_best) >= T_OWN_MARGIN);
            if is_owner {
                cluster_names.push((owner_display.to_string(), false, false));
                used_names.insert(owner_display.to_string());
            } else if sc < T_OTHER && c.duration_s >= MIN_ROOM_S {
                let name = resolve_room_cluster_name(
                    &c.centroid,
                    sys_clusters,
                    voice_db,
                    voice_threshold,
                    &mut used_names,
                    &mut next_spk_num,
                );
                cluster_names.push((name, false, true));
            } else {
                cluster_names.push((owner_display.to_string(), true, false));
            }
        }
    } else {
        // Нет образца «Мой голос»: разделяем, если есть ≥2 достаточно длинных и чётко разных кластера
        let major_indices: Vec<usize> = clusters
            .iter()
            .enumerate()
            .filter(|(_, c)| c.duration_s >= MIN_ROOM_S)
            .map(|(i, _)| i)
            .collect();

        let clearly_multiple = major_indices.len() >= 2 && {
            let mut min_pair_cos = 1.0f32;
            for a in 0..major_indices.len() {
                for b in (a + 1)..major_indices.len() {
                    let sim = cosine_sim(
                        &clusters[major_indices[a]].centroid,
                        &clusters[major_indices[b]].centroid,
                    );
                    min_pair_cos = min_pair_cos.min(sim);
                }
            }
            min_pair_cos < NO_OWNER_SEPARATION_COS
        };

        if !clearly_multiple {
            let ans = vec![(Some(owner_name.to_string()), false); windows.len()];
            return (
                ans,
                Vec::new(),
                MicSplitReport {
                    status: "no_profile".into(),
                    fast: false,
                    has_owner_profile: false,
                    speakers_found: 1,
                    room_speakers: Vec::new(),
                },
            );
        }

        // Есть ≥2 отчётливых голоса в комнате без профиля владельца:
        // сопоставляем с sys / базой голосов, остальных нумеруем «Спикер N»
        for c in &clusters {
            if c.duration_s < MIN_ROOM_S {
                // Короткий осколок притягиваем к ближайшему крупному кластеру
                let nearest_major = major_indices
                    .iter()
                    .copied()
                    .max_by(|&a, &b| {
                        cosine_sim(&c.centroid, &clusters[a].centroid)
                            .partial_cmp(&cosine_sim(&c.centroid, &clusters[b].centroid))
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .unwrap_or(0);
                cluster_names.push((format!("__MERGE_TO_{nearest_major}"), true, false));
                continue;
            }
            let name = resolve_room_cluster_name(
                &c.centroid,
                sys_clusters,
                voice_db,
                voice_threshold,
                &mut used_names,
                &mut next_spk_num,
            );
            cluster_names.push((name, false, true));
        }

        // Разворачиваем временные ссылки __MERGE_TO_k
        let snapshot: Vec<String> = cluster_names.iter().map(|(n, _, _)| n.clone()).collect();
        for item in &mut cluster_names {
            if let Some(rest) = item.0.strip_prefix("__MERGE_TO_") {
                if let Ok(target) = rest.parse::<usize>() {
                    if let Some(target_name) = snapshot.get(target) {
                        item.0 = target_name.clone();
                    }
                }
            }
        }
    }

    // Присваиваем метки окнам с голосом и сохраняем extra_clusters
    let mut win_out: Vec<(Option<String>, bool)> = vec![(None, false); windows.len()];
    let mut extra_clusters: Vec<SpeakerCluster> = Vec::new();
    let mut room_speakers: Vec<String> = Vec::new();
    let mut room_idx = 0usize;

    for (ci, c) in clusters.iter().enumerate() {
        let (ref name, unc, is_room) = cluster_names[ci];
        for &wi in &c.members {
            win_out[wi] = (Some(name.clone()), unc);
        }
        if is_room {
            if !room_speakers.contains(name) {
                room_speakers.push(name.clone());
            }
            // Не дублируем в extra_clusters, если уже совпали с sys_clusters по display
            if !sys_clusters.iter().any(|sc| sc.display == *name)
                && !extra_clusters.iter().any(|ec| ec.display == *name)
            {
                extra_clusters.push(SpeakerCluster {
                    label: format!("SPEAKER_M{room_idx}"),
                    display: name.clone(),
                    embedding: c.centroid.clone(),
                });
                room_idx += 1;
            }
        }
    }

    // Короткие окна наследуют спикера ближайшего озвученного окна в пределах INHERIT_MAX_GAP_S
    let assigned_windows: Vec<(f64, f64, String, bool)> = windows
        .iter()
        .enumerate()
        .filter_map(|(i, w)| {
            win_out[i]
                .0
                .as_ref()
                .map(|spk| (w.start, w.end, spk.clone(), win_out[i].1))
        })
        .collect();

    for (i, w) in windows.iter().enumerate() {
        if win_out[i].0.is_some() {
            continue;
        }
        let mid = (w.start + w.end) * 0.5;
        let nearest = assigned_windows
            .iter()
            .map(|(s, e, spk, unc)| {
                let dist = if mid < *s {
                    *s - mid
                } else if mid > *e {
                    mid - *e
                } else {
                    0.0
                };
                (dist, spk, *unc)
            })
            .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        if let Some((dist, spk, unc)) = nearest {
            if dist <= INHERIT_MAX_GAP_S {
                win_out[i] = (Some(spk.clone()), unc);
            } else {
                win_out[i] = (Some(owner_name.to_string()), false);
            }
        } else {
            win_out[i] = (Some(owner_name.to_string()), false);
        }
    }

    let unique_speakers: HashSet<&str> = win_out
        .iter()
        .filter_map(|(s, _)| s.as_deref())
        .collect();

    let report = MicSplitReport {
        status: if owner_voice.is_some() {
            "ok".into()
        } else {
            "ok_no_profile".into()
        },
        fast: false,
        has_owner_profile: owner_voice.is_some(),
        speakers_found: unique_speakers.len().max(1),
        room_speakers,
    };

    (win_out, extra_clusters, report)
}

#[derive(Debug, Clone)]
struct WindowCluster {
    members: Vec<usize>,
    centroid: Vec<f32>,
    duration_s: f64,
}

fn ahc_cluster_windows(
    items: &[(usize, Vec<f32>, f64)],
    stop_cosine: f32,
    target_k: Option<i32>,
) -> Vec<WindowCluster> {
    let mut clusters: Vec<WindowCluster> = items
        .iter()
        .map(|(idx, emb, dur)| WindowCluster {
            members: vec![*idx],
            centroid: emb.clone(),
            duration_s: *dur,
        })
        .collect();

    let min_k = target_k.filter(|&k| k > 0).map(|k| k as usize);

    while clusters.len() > 1 {
        if let Some(k) = min_k {
            if clusters.len() <= k {
                break;
            }
        }
        let mut best_pair: Option<(usize, usize, f32)> = None;
        for i in 0..clusters.len() {
            for j in (i + 1)..clusters.len() {
                let sim = cosine_sim(&clusters[i].centroid, &clusters[j].centroid);
                if best_pair.is_none_or(|(_, _, prev)| sim > prev) {
                    best_pair = Some((i, j, sim));
                }
            }
        }
        let Some((i, j, best_sim)) = best_pair else {
            break;
        };
        if min_k.is_none() && best_sim < stop_cosine {
            break;
        }
        let right = clusters.remove(j);
        let left = &mut clusters[i];
        let w_l = left.duration_s as f32;
        let w_r = right.duration_s as f32;
        let mut merged = vec![0.0f32; left.centroid.len()];
        for ((m, &a), &b) in merged
            .iter_mut()
            .zip(&left.centroid)
            .zip(&right.centroid)
        {
            *m = a * w_l + b * w_r;
        }
        l2_normalize(&mut merged);
        left.centroid = merged;
        left.duration_s += right.duration_s;
        left.members.extend(right.members);
    }

    clusters
}

fn resolve_room_cluster_name(
    centroid: &[f32],
    sys_clusters: &[SpeakerCluster],
    voice_db: &[(String, Vec<f32>)],
    voice_threshold: f32,
    used_names: &mut HashSet<String>,
    next_spk_num: &mut usize,
) -> String {
    // 1. Сверяемся с sys_clusters (сосед в комнате подключён к тому же звонку)
    let best_sys = sys_clusters
        .iter()
        .filter(|sc| !sc.embedding.is_empty() && !used_names.contains(&sc.display))
        .map(|sc| (sc.display.as_str(), cosine_sim(centroid, &sc.embedding)))
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    if let Some((name, sim)) = best_sys {
        if sim >= SYS_LINK_COS {
            used_names.insert(name.to_string());
            return name.to_string();
        }
    }

    // 2. Сверяемся с базой голосов
    let best_db = voice_db
        .iter()
        .filter(|(name, emb)| !emb.is_empty() && !used_names.contains(name))
        .map(|(name, emb)| (name.as_str(), cosine_sim(centroid, emb)))
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    if let Some((name, sim)) = best_db {
        if sim >= voice_threshold {
            used_names.insert(name.to_string());
            return name.to_string();
        }
    }

    // 3. Свободный «Спикер N»
    loop {
        let candidate = format!("Спикер {}", *next_spk_num);
        *next_spk_num += 1;
        if used_names.insert(candidate.clone()) {
            return candidate;
        }
    }
}

fn next_free_speaker_number(sys_clusters: &[SpeakerCluster]) -> usize {
    let mut max_n = 0usize;
    for sc in sys_clusters {
        if let Some(rest) = sc.display.strip_prefix("Спикер ") {
            if let Ok(n) = rest.trim().parse::<usize>() {
                max_n = max_n.max(n);
            }
        }
    }
    max_n + 1
}

fn pick_window_for_span(start: f64, end: f64, windows: &[MicWindow]) -> Option<(String, bool)> {
    let mut scores: HashMap<&str, (f64, bool)> = HashMap::new();
    for w in windows {
        let ov = (end.min(w.end) - start.max(w.start)).max(0.0);
        if ov > 0.0 {
            if let Some(ref spk) = w.assigned_speaker {
                let entry = scores.entry(spk.as_str()).or_insert((0.0, w.uncertain));
                entry.0 += ov;
                entry.1 = entry.1 && w.uncertain;
            }
        }
    }
    if let Some((spk, (_, unc))) = scores
        .into_iter()
        .max_by(|a, b| a.1 .0.partial_cmp(&b.1 .0).unwrap_or(std::cmp::Ordering::Equal))
    {
        return Some((spk.to_string(), unc));
    }

    let mid = (start + end) * 0.5;
    windows
        .iter()
        .filter_map(|w| {
            w.assigned_speaker.as_ref().map(|spk| {
                let dist = if mid < w.start {
                    w.start - mid
                } else if mid > w.end {
                    mid - w.end
                } else {
                    0.0
                };
                (dist, spk.clone(), w.uncertain)
            })
        })
        .min_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(_, spk, unc)| (spk, unc))
}

fn attribute_mic_segment(
    seg: RawSegment,
    windows: &[MicWindow],
    owner_name: &str,
) -> Vec<AttributedSegment> {
    if seg.words.is_empty() {
        let (speaker, unc) = pick_window_for_span(seg.start, seg.end, windows)
            .unwrap_or_else(|| (owner_name.to_string(), false));
        return vec![AttributedSegment {
            seg: Segment {
                start: seg.start,
                end: seg.end,
                speaker,
                text: seg.text,
                uncertain: unc || seg.avg_confidence < 0.55,
                overlap: false,
                track: Some("mic".into()),
                extra: Default::default(),
            },
            words: Vec::new(),
        }];
    }

    let mut groups: Vec<(String, bool, Vec<WordTiming>)> = Vec::new();
    for w in seg.words {
        let (spk, unc) = pick_window_for_span(w.start, w.end, windows)
            .unwrap_or_else(|| (owner_name.to_string(), false));
        if let Some(last) = groups.last_mut() {
            if last.0 == spk {
                last.1 = last.1 && unc;
                last.2.push(w);
                continue;
            }
        }
        groups.push((spk, unc, vec![w]));
    }

    groups
        .into_iter()
        .filter(|(_, _, ws)| !ws.is_empty())
        .map(|(speaker, unc, ws)| {
            let start = ws.first().unwrap().start;
            let end = ws.last().unwrap().end.max(start + 0.05);
            let text = ws
                .iter()
                .map(|w| w.text.trim())
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            AttributedSegment {
                seg: Segment {
                    start,
                    end,
                    speaker,
                    text,
                    uncertain: unc || seg.avg_confidence < 0.55,
                    overlap: false,
                    track: Some("mic".into()),
                    extra: Default::default(),
                },
                words: ws,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit_vec(dim: usize, hot: usize) -> Vec<f32> {
        let mut v = vec![0.0f32; dim];
        v[hot] = 1.0;
        v
    }

    #[test]
    fn clusters_two_room_speakers_with_owner_profile_and_voice_db() {
        let owner = unit_vec(8, 0);
        let colleague = unit_vec(8, 1);
        let windows = vec![
            MicWindow {
                start: 0.0,
                end: 2.0,
                embedding: Some(owner.clone()),
                assigned_speaker: None,
                uncertain: false,
            },
            MicWindow {
                start: 2.5,
                end: 4.5,
                embedding: Some(owner.clone()),
                assigned_speaker: None,
                uncertain: false,
            },
            MicWindow {
                start: 5.0,
                end: 7.0,
                embedding: Some(colleague.clone()),
                assigned_speaker: None,
                uncertain: false,
            },
            MicWindow {
                start: 7.5,
                end: 9.5,
                embedding: Some(colleague.clone()),
                assigned_speaker: None,
                uncertain: false,
            },
        ];
        let voice_db = vec![("Иван".to_string(), colleague.clone())];
        let (ans, extra, report) = cluster_and_label_windows(
            &windows,
            "Вы",
            Some(("Вы", owner.as_slice())),
            &voice_db,
            0.72,
            &[],
            None,
        );
        assert_eq!(report.speakers_found, 2);
        assert_eq!(ans[0].0.as_deref(), Some("Вы"));
        assert_eq!(ans[2].0.as_deref(), Some("Иван"));
        assert_eq!(extra.len(), 1);
        assert_eq!(extra[0].display, "Иван");
    }

    #[test]
    fn clusters_two_room_speakers_even_without_owner_profile() {
        let spk_a = unit_vec(8, 0);
        let spk_b = unit_vec(8, 1);
        let windows = vec![
            MicWindow {
                start: 0.0,
                end: 2.0,
                embedding: Some(spk_a.clone()),
                assigned_speaker: None,
                uncertain: false,
            },
            MicWindow {
                start: 2.2,
                end: 4.0,
                embedding: Some(spk_a.clone()),
                assigned_speaker: None,
                uncertain: false,
            },
            MicWindow {
                start: 5.0,
                end: 7.0,
                embedding: Some(spk_b.clone()),
                assigned_speaker: None,
                uncertain: false,
            },
            MicWindow {
                start: 7.2,
                end: 9.2,
                embedding: Some(spk_b.clone()),
                assigned_speaker: None,
                uncertain: false,
            },
        ];
        let (ans, extra, report) = cluster_and_label_windows(
            &windows,
            "Вы",
            None,
            &[],
            0.72,
            &[],
            None,
        );
        assert_eq!(report.speakers_found, 2);
        assert_eq!(report.status, "ok_no_profile");
        assert_eq!(ans[0].0.as_deref(), Some("Спикер 1"));
        assert_eq!(ans[2].0.as_deref(), Some("Спикер 2"));
        assert_eq!(extra.len(), 2);
    }

    #[test]
    fn fast_path_returns_single_owner_when_all_windows_match_owner() {
        let owner = unit_vec(8, 0);
        let windows = vec![
            MicWindow {
                start: 0.0,
                end: 2.5,
                embedding: Some(owner.clone()),
                assigned_speaker: None,
                uncertain: false,
            },
            MicWindow {
                start: 3.0,
                end: 5.5,
                embedding: Some(owner.clone()),
                assigned_speaker: None,
                uncertain: false,
            },
        ];
        let (ans, extra, report) = cluster_and_label_windows(
            &windows,
            "Андрей",
            Some(("Андрей", owner.as_slice())),
            &[],
            0.72,
            &[],
            None,
        );
        assert!(report.fast);
        assert_eq!(report.speakers_found, 1);
        assert_eq!(ans[0].0.as_deref(), Some("Андрей"));
        assert!(extra.is_empty());
    }
}
