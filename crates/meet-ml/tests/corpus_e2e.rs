//! Реальный E2E-бенчмарк качества и скорости по всем записям пользователя (строго READ-ONLY).
//!
//! Запуск:
//!   cargo test --release -p meet-ml --test corpus_e2e -- --ignored --nocapture

use meet_ml::asr::LiveVadStream;
use meet_ml::audio::{decode_to_mono_16k, TARGET_SAMPLE_RATE};
use meet_ml::live_voices::LiveVoiceTracker;
use meet_ml::{MlEngine, TranscribeOptions};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn default_models_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .expect("HOME env");
    home.join("Library/Application Support/meet/models")
}

fn default_recordings_dir() -> PathBuf {
    PathBuf::from("/Users/ndrsvh/MeetSync/recordings")
}

fn default_voices_dir() -> PathBuf {
    PathBuf::from("/Users/ndrsvh/MeetSync/voices")
}

fn list_recording_dirs(root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && (p.join("sys.opus").is_file() || p.join("mic.opus").is_file()))
        .collect();
    dirs.sort();
    dirs
}

#[test]
#[ignore = "Требует локальные модели и read-only корпус записей в /Users/ndrsvh/MeetSync"]
fn corpus_live_voice_tracker_all_recordings() {
    let models_dir = default_models_dir();
    let rec_root = default_recordings_dir();
    let voices_dir = default_voices_dir();
    let dirs = list_recording_dirs(&rec_root);
    assert!(!dirs.is_empty(), "Не найдены записи в {}", rec_root.display());

    println!("\n=== LIVE VAD + LIVE VOICE TRACKER ПО ВСЕМ ЗАПИСЯМ (n={}) ===", dirs.len());
    let mut total_audio_s = 0.0f64;
    let mut total_proc_s = 0.0f64;
    let mut total_recognized = 0usize;
    let mut max_unknown_clones = 0usize;

    for dir in &dirs {
        let name = dir.file_name().unwrap().to_string_lossy();
        let sys_path = dir.join("sys.opus");
        if !sys_path.is_file() {
            continue;
        }
        let Ok(pcm) = decode_to_mono_16k(&sys_path) else {
            println!("  {name}: ошибка декодирования sys.opus");
            continue;
        };
        let dur_s = pcm.len() as f64 / TARGET_SAMPLE_RATE as f64;
        if dur_s < 5.0 {
            continue;
        }
        // Тестируем первые 180 секунд каждой записи (достаточно, чтобы поймать все смены голосов и дрейф)
        let cap_samples = (TARGET_SAMPLE_RATE as usize * 180).min(pcm.len());
        let slice = &pcm[..cap_samples];
        let tested_s = slice.len() as f64 / TARGET_SAMPLE_RATE as f64;

        let t0 = Instant::now();
        let mut vad = LiveVadStream::new(&models_dir).expect("LiveVadStream");
        let mut tracker =
            LiveVoiceTracker::load(&models_dir, &voices_dir, 0.80).expect("LiveVoiceTracker");

        let mut utt_count = 0usize;
        let mut labels_seen: HashSet<String> = HashSet::new();
        let mut relabels_all: Vec<(String, String)> = Vec::new();

        // Подаём аудио порциями по 2400 сэмплов (150 мс — точно как в recorder.rs)
        let mut offset = 0usize;
        while offset < slice.len() {
            let end = (offset + 2400).min(slice.len());
            vad.push(&slice[offset..end], offset as u64);
            while let Some((utt, _start_s)) = vad.pop_utterance() {
                utt_count += 1;
                let (lbl, rels) = tracker.identify_sys_chunk(&utt);
                for (old, new_lbl) in &rels {
                    if labels_seen.remove(old) {
                        labels_seen.insert(new_lbl.clone());
                    }
                    relabels_all.push((old.clone(), new_lbl.clone()));
                }
                labels_seen.insert(lbl);
            }
            offset = end;
        }

        let elapsed = t0.elapsed().as_secs_f64();
        total_audio_s += tested_s;
        total_proc_s += elapsed;

        let mut sorted: Vec<String> = labels_seen.into_iter().collect();
        sorted.sort();
        let recognized: Vec<&String> = sorted
            .iter()
            .filter(|l| !l.starts_with("Собеседник"))
            .collect();
        let unknown_count = sorted.len() - recognized.len();
        total_recognized += recognized.len();
        if unknown_count > max_unknown_clones {
            max_unknown_clones = unknown_count;
        }
        println!(
            "  {name} ({tested_s:5.1}s): utts={utt_count:3}, proc={elapsed:.2}s ({:.1}x RT), speakers={:?}, relabels={}",
            tested_s / elapsed.max(0.001),
            sorted,
            relabels_all.len()
        );
    }

    println!(
        "=== ИТОГО LIVE: audio={total_audio_s:.1}s, proc={total_proc_s:.2}s ({:.1}x RT), recognized_names={total_recognized}, max_unknown_clusters={max_unknown_clones} ===\n",
        total_audio_s / total_proc_s.max(0.001)
    );
    assert!(
        max_unknown_clones <= 6,
        "Слишком много безымянных кластеров в одной записи: {max_unknown_clones}"
    );
}

#[test]
#[ignore = "Требует локальные модели и read-only корпус записей в /Users/ndrsvh/MeetSync"]
fn corpus_offline_pipeline_benchmark() {
    let models_dir = default_models_dir();
    let rec_root = default_recordings_dir();
    let voices_dir = default_voices_dir();
    let dirs = list_recording_dirs(&rec_root);
    assert!(!dirs.is_empty(), "Не найдены записи в {}", rec_root.display());

    // Прогоняем полный офлайновый пайплайн по всем записям (до 600 с аудио в копии tempdir, read-only источник!)
    let mut engine = MlEngine::new(&models_dir);
    let opts = TranscribeOptions {
        preset: "gigaam-v4".to_string(),
        language: "ru".to_string(),
        owner_name: "Вы".to_string(),
        voice_threshold: 0.72,
        mic_dedupe: true,
        mic_speakers: true,
        hotwords: Some("ClickHouse, OpenSearch, Smart Monitor, GitLab, Jira, S3, K8s".into()),
        skip_diarization: false,
        num_speakers: None,
        ..Default::default()
    };

    println!("\n=== OFFLINE PIPELINE BENCHMARK (read-only копии в tempdir) ===");
    let mut tested = 0usize;
    let mut sum_audio = 0.0f64;
    let mut sum_total = 0.0f64;

    for dir in &dirs {
        let name = dir.file_name().unwrap().to_string_lossy();
        let sys_src = dir.join("sys.opus");
        let mic_src = dir.join("mic.opus");
        let sys_bytes = sys_src.metadata().map(|m| m.len()).unwrap_or(0);
        let mic_bytes = mic_src.metadata().map(|m| m.len()).unwrap_or(0);
        // Берём записи размером от 30 КБ до 8 МБ (быстрый полный прогон без часовых гигантов, либо первые 6)
        if sys_bytes + mic_bytes < 30_000 || sys_bytes + mic_bytes > 12_000_000 {
            continue;
        }
        let tmp = tempfile::tempdir().unwrap();
        let rec_tmp = tmp.path().join(name.as_ref());
        std::fs::create_dir_all(&rec_tmp).unwrap();
        if sys_src.is_file() {
            std::fs::copy(&sys_src, rec_tmp.join("sys.opus")).unwrap();
        }
        if mic_src.is_file() {
            std::fs::copy(&mic_src, rec_tmp.join("mic.opus")).unwrap();
        }

        let stats = engine
            .transcribe_recording(&rec_tmp, &voices_dir, &opts, |_| {})
            .expect("transcribe_recording");
        assert!(rec_tmp.join("transcript.json").is_file());
        assert!(rec_tmp.join("words.json").is_file());

        let rtf = stats.audio_duration_s / stats.total_s.max(0.001);
        println!(
            "  {name}: audio={:6.1}s | load={:.2}s dec={:.2}s asr={:.2}s diar={:.2}s total={:.2}s ({:.1}x RT) | segs={} echo={} speakers={:?}",
            stats.audio_duration_s,
            stats.load_s,
            stats.decode_s,
            stats.asr_s,
            stats.diar_s,
            stats.total_s,
            rtf,
            stats.segments_count,
            stats.echo_dropped,
            stats.speakers
        );
        sum_audio += stats.audio_duration_s;
        sum_total += stats.total_s;
        tested += 1;
        if tested >= 6 {
            break;
        }
    }

    println!(
        "=== ИТОГО OFFLINE ({tested} записей): audio={sum_audio:.1}s, total={sum_total:.2}s ({:.1}x RT) ===\n",
        sum_audio / sum_total.max(0.001)
    );
    assert!(tested > 0, "Не нашлось подходящих записей для бенчмарка");
}
