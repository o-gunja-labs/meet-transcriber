//! CLI-утилита `meet`: индексация, поиск, управление моделями ONNX,
//! расшифровка и изолированный воркер `meet ml-worker --stdio`.

use anyhow::Result;
use meet_audio::{check_permissions, list_devices, RecordingConfig, RecordingSession};
use meet_core::{AppPaths, LibraryQuery, Settings};
use meet_llm::{
    ask_assistant, detect_providers, generate_analysis, generate_summary, generate_title,
    improve_transcript, LlmConfig,
};
use meet_ml::models::{MODEL_GIGAAM_V4, MODEL_PYANNOTE_SEG, MODEL_SILERO_VAD, MODEL_WESPEAKER_R34};
use meet_ml::{MlEngine, TranscribeOptions};
use meet_store::Store;
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let paths = AppPaths::discover();
    let settings = Settings::load(&paths);
    let models_dir = settings.models_dir(&paths);

    match args.get(1).map(String::as_str) {
        Some("index") | None => {
            let store = Store::open(&paths, &settings)?;
            let stats = store.sync()?;
            println!("{}", serde_json::to_string_pretty(&stats)?);
        }
        Some("search") => {
            let q = args.get(2).cloned().unwrap_or_default();
            let store = Store::open(&paths, &settings)?;
            store.sync()?;
            let hits = store.list_recordings(&LibraryQuery {
                q: Some(q),
                limit: Some(20),
                ..Default::default()
            })?;
            println!("{}", serde_json::to_string_pretty(&hits)?);
        }
        Some("voices") => {
            let store = Store::open(&paths, &settings)?;
            let voices = store.list_voices()?;
            println!("{}", serde_json::to_string_pretty(&voices)?);
        }
        Some("models") => {
            let engine = MlEngine::new(&models_dir);
            println!("{}", serde_json::to_string_pretty(&engine.list_models())?);
        }
        Some("download") => {
            let target = args.get(2).map(String::as_str).unwrap_or("default");
            let engine = MlEngine::new(&models_dir);
            let ids: Vec<&str> = if target == "default" {
                vec![
                    MODEL_SILERO_VAD,
                    MODEL_GIGAAM_V4,
                    MODEL_PYANNOTE_SEG,
                    MODEL_WESPEAKER_R34,
                ]
            } else {
                vec![target]
            };
            for id in ids {
                eprintln!("Скачиваю {id}…");
                engine.download_model(id, |p| {
                    let pct = (p.downloaded_bytes * 100)
                        .checked_div(p.total_bytes)
                        .unwrap_or(0);
                    eprint!("\r  {}: {} ({}%)", p.model_id, p.stage, pct);
                    let _ = io::stderr().flush();
                })?;
                eprintln!();
            }
            println!("Готово: {}", models_dir.display());
        }
        Some("transcribe") => {
            let folder = PathBuf::from(
                args.get(2)
                    .ok_or_else(|| anyhow::anyhow!("Укажите путь к папке записи"))?,
            );
            let mut engine = MlEngine::new(&models_dir);
            engine.configure_accelerator(&settings.asr.accelerator);
            if let Some(prov) = args
                .windows(2)
                .find(|w| w[0] == "--provider")
                .map(|w| w[1].as_str())
            {
                engine.set_asr_provider(prov);
                engine.set_diarize_provider(prov);
            }
            if let Some(prov) = args
                .windows(2)
                .find(|w| w[0] == "--asr-provider")
                .map(|w| w[1].as_str())
            {
                engine.set_asr_provider(prov);
            }
            let seg_prov = args
                .windows(2)
                .find(|w| w[0] == "--seg-provider")
                .map(|w| w[1].to_string());
            let emb_prov = args
                .windows(2)
                .find(|w| w[0] == "--emb-provider")
                .map(|w| w[1].to_string());
            if seg_prov.is_some() || emb_prov.is_some() {
                engine.set_diarize_providers(
                    seg_prov.unwrap_or_else(|| engine.diarize_provider().to_string()),
                    emb_prov.unwrap_or_else(|| engine.diarize_provider().to_string()),
                );
            }
            let hotwords = if args.iter().any(|a| a == "--hotwords") {
                std::fs::read_to_string(paths.data_dir.join("hotwords.txt"))
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            } else {
                None
            };
            let opts = TranscribeOptions {
                preset: settings.asr.preset.clone(),
                language: settings.asr.language.clone(),
                owner_name: settings.asr.owner_name.clone(),
                voice_threshold: settings.asr.voice_threshold,
                mic_dedupe: settings.asr.mic_dedupe,
                hotwords,
                skip_diarization: args.iter().any(|a| a == "--no-diarize"),
            };
            let voices_dir = settings.voices_dir(&paths);
            let stats = engine.transcribe_recording(&folder, &voices_dir, &opts, |p| {
                eprintln!("[{:3}%] ({}) {}", p.percent, p.stage, p.message);
            })?;
            println!("{}", serde_json::to_string_pretty(&stats)?);
        }
        Some("devices") => {
            let info = serde_json::json!({
                "devices": list_devices(),
                "permissions": check_permissions(),
            });
            println!("{}", serde_json::to_string_pretty(&info)?);
        }
        Some("record") => {
            let seconds: Option<u64> = args
                .windows(2)
                .find(|w| w[0] == "--seconds")
                .and_then(|w| w[1].parse().ok());
            let title: Option<String> = args
                .windows(2)
                .find(|w| w[0] == "--title")
                .map(|w| w[1].clone());
            let temporary = args.iter().any(|a| a == "--temporary");
            let cfg = RecordingConfig {
                recordings_dir: settings.recordings_dir(&paths),
                mic_device: settings.recording.mic_device.clone(),
                sys_device: settings.recording.sys_device.clone(),
                mac_capture: settings.recording.mac_capture.clone(),
                skip_bluetooth_mic: settings.recording.skip_bluetooth_mic,
                opus_bitrate_kbps: settings.recording.opus_bitrate_kbps,
                title,
                temporary,
                auto_started: false,
                call_app: None,
            };
            let session = RecordingSession::start(cfg)?;
            eprintln!("Запись началась: {} (Enter — остановить)", session.id());
            if let Some(secs) = seconds {
                std::thread::sleep(std::time::Duration::from_secs(secs));
            } else {
                let mut line = String::new();
                let _ = io::stdin().read_line(&mut line);
            }
            let finished = session.stop(false)?;
            println!("{}", serde_json::to_string_pretty(&finished)?);
        }
        Some("providers") => {
            let cfg = LlmConfig::from(&settings.llm);
            println!("{}", serde_json::to_string_pretty(&detect_providers(&cfg))?);
        }
        Some("summary") => {
            let folder = PathBuf::from(
                args.get(2)
                    .ok_or_else(|| anyhow::anyhow!("Укажите путь к папке записи"))?,
            );
            let cfg = LlmConfig::from(&settings.llm);
            let md = generate_summary(&folder, &cfg)?;
            println!("{md}");
        }
        Some("analyze") => {
            let folder = PathBuf::from(
                args.get(2)
                    .ok_or_else(|| anyhow::anyhow!("Укажите путь к папке записи"))?,
            );
            let cfg = LlmConfig::from(&settings.llm);
            let analysis = generate_analysis(&folder, &cfg)?;
            println!("{}", serde_json::to_string_pretty(&analysis)?);
        }
        Some("title") => {
            let folder = PathBuf::from(
                args.get(2)
                    .ok_or_else(|| anyhow::anyhow!("Укажите путь к папке записи"))?,
            );
            let cfg = LlmConfig::from(&settings.llm);
            let title = generate_title(&folder, &cfg)?;
            println!("{title}");
        }
        Some("improve") => {
            let folder = PathBuf::from(
                args.get(2)
                    .ok_or_else(|| anyhow::anyhow!("Укажите путь к папке записи"))?,
            );
            let cfg = LlmConfig::from(&settings.llm);
            let edited = improve_transcript(&folder, &cfg, None)?;
            println!("{}", serde_json::json!({ "edited_segments": edited }));
        }
        Some("ask") => {
            let folder = PathBuf::from(
                args.get(2)
                    .ok_or_else(|| anyhow::anyhow!("Укажите путь к папке записи"))?,
            );
            let question = args.get(3..).map(|s| s.join(" ")).unwrap_or_default();
            if question.trim().is_empty() {
                anyhow::bail!("Укажите вопрос после пути к папке записи");
            }
            let cfg = LlmConfig::from(&settings.llm);
            let (_u, reply) = ask_assistant(
                &folder,
                &cfg,
                &settings.assist.profile,
                &settings.assist.autonomy,
                &settings.assist.kb_exclude,
                &question,
                None,
            )?;
            println!("{}", reply.text.unwrap_or_default());
        }
        Some("status") => {
            let store = Store::open(&paths, &settings)?;
            let stats = store.sync()?;
            let llm_cfg = LlmConfig::from(&settings.llm);
            let out = serde_json::json!({
                "version": env!("CARGO_PKG_VERSION"),
                "stats": stats,
                "permissions": check_permissions(),
                "providers": detect_providers(&llm_cfg),
            });
            println!("{}", serde_json::to_string_pretty(&out)?);
        }
        Some("kb-export") => {
            let target = args
                .get(2)
                .ok_or_else(|| anyhow::anyhow!("Укажите id записи"))?;
            let force = args.iter().any(|a| a == "--force");
            let store = Store::open(&paths, &settings)?;
            store.sync()?;
            let res = store.export_to_kb(target, &settings.export, force)?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Some("ml-worker") => {
            run_ml_worker(&models_dir, &settings.asr.accelerator)?;
        }
        Some(cmd) => {
            eprintln!(
                "Неизвестная команда: {cmd}. Доступны: status, index, search, voices, models, download, transcribe, devices, record, providers, summary, analyze, title, improve, ask, kb-export, ml-worker"
            );
            std::process::exit(2);
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum WorkerRequest {
    Transcribe {
        recording_dir: String,
        voices_dir: String,
        options: TranscribeOptions,
    },
    Shutdown,
}

#[derive(Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum WorkerEvent {
    Progress(meet_ml::ProgressUpdate),
    Done(meet_ml::TranscribeStats),
    Error { message: String },
}

fn run_ml_worker(models_dir: &PathBuf, accelerator: &str) -> Result<()> {
    let mut engine = MlEngine::new(models_dir);
    engine.configure_accelerator(accelerator);
    let stdin = io::stdin();
    let mut stdout = io::stdout();

    for line in stdin.lock().lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: WorkerRequest = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(e) => {
                emit(&mut stdout, &WorkerEvent::Error { message: e.to_string() })?;
                continue;
            }
        };
        match req {
            WorkerRequest::Shutdown => break,
            WorkerRequest::Transcribe {
                recording_dir,
                voices_dir,
                options,
            } => {
                let res = engine.transcribe_recording(
                    &PathBuf::from(recording_dir),
                    &PathBuf::from(voices_dir),
                    &options,
                    |p| {
                        let _ = emit(&mut stdout, &WorkerEvent::Progress(p));
                    },
                );
                match res {
                    Ok(stats) => emit(&mut stdout, &WorkerEvent::Done(stats))?,
                    Err(e) => emit(&mut stdout, &WorkerEvent::Error { message: e.to_string() })?,
                }
            }
        }
    }
    Ok(())
}

fn emit(stdout: &mut io::Stdout, ev: &WorkerEvent) -> io::Result<()> {
    let s = serde_json::to_string(ev).unwrap_or_default();
    writeln!(stdout, "{s}")?;
    stdout.flush()
}
