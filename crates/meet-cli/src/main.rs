//! CLI-утилита `meet`: полный паритет с 0.6.8 + нативный движок Meet 1.0.
//!
//! Команды:
//!   transcribe, import, export, enroll, fix, voices, summary, analyze, title,
//!   improve, ask, assist, kb-export (notes), record, status, live-stop,
//!   index, search, models, download, devices, providers, ml-worker.

use anyhow::{bail, Context, Result};
use meet_audio::{check_permissions, list_devices, RecordingConfig, RecordingSession};
use meet_core::paths::write_atomic;
use meet_core::{AppPaths, LibraryQuery, Settings, Transcript};
use meet_llm::{
    apply_improve_edits, ask_assistant, detect_providers, generate_analysis, generate_summary,
    generate_title, load_lexicon_for_llm, preview_improve_transcript, LlmConfig,
};
use meet_ml::models::{
    MODEL_GIGAAM_V4, MODEL_GTCRN_DENOISER, MODEL_PYANNOTE_SEG, MODEL_SILERO_VAD,
    MODEL_WESPEAKER_R34,
};
use meet_ml::{MlEngine, TranscribeOptions};
use meet_store::Store;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn print_help() {
    println!(
        "Meet CLI v{}\n\n\
         Использование: meet <команда> [аргументы]\n\n\
         Расшифровка и библиотека:\n\
         \x20 transcribe <папка|файл> [--preset <id>] [--speakers N] [--hotwords \"a, b\"] [--no-hotwords] [--no-diarize] [--no-mic-speakers] [--provider cpu|coreml|cuda] [--json]\n\
         \x20 import <аудиофайл> [--no-transcribe] [--speakers N] [--hotwords \"...\"] [--json]\n\
         \x20 export <папка|id> [--format md|txt|srt] [--out <файл>] [--json]\n\
         \x20 enroll <папка|id> \"Спикер 1=Имя\" [...] [--no-remember] [--json]\n\
         \x20 fix <папка|id> <неверно> <верно> [--hotword] [--json]\n\
         \x20 kb-export | notes <папка|id> [--force] [--json]\n\
         \x20 index | search <запрос>\n\n\
         Голоса:\n\
         \x20 voices [list | rename <старое> <новое> | merge <кого> <в_кого> | delete <имя> | role <имя> <роль>]\n\n\
         ИИ-обработка и ассистент:\n\
         \x20 summary <папка|id> [--provider <p>] [--json]\n\
         \x20 analyze <папка|id> [--provider <p>] [--json]\n\
         \x20 title <папка|id> [--provider <p>] [--json]\n\
         \x20 improve <папка|id> [--apply] [--all] [--provider <p>] [--json]\n\
         \x20 ask | assist <папка|id> <вопрос...> [--provider <p>] [--json]\n\n\
         Запись и живой резидент:\n\
         \x20 record [--seconds N] [--title <название>] [--temporary]\n\
         \x20 status          — статус запущенного приложения (через daemon.json) и локальной библиотеки\n\
         \x20 live-stop       — остановить текущую запись / живую сессию в запущенном Meet\n\n\
         Модели и диагностика:\n\
         \x20 models | download [default|<model_id>] | devices | providers",
        env!("CARGO_PKG_VERSION")
    );
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

/// Регистронезависимая (и ё/е-независимая) замена фразы с сохранением границ слов.
fn replace_ci_word(text: &str, find: &str, replace: &str) -> String {
    let fold = |s: &str| s.to_lowercase().replace('ё', "е");
    let needle = fold(find);
    if needle.is_empty() {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let needle_chars: Vec<char> = needle.chars().collect();
    let nlen = needle_chars.len();
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let starts_word = needle_chars.first().is_some_and(|c| is_word(*c));
    let ends_word = needle_chars.last().is_some_and(|c| is_word(*c));
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let mut matched = false;
        if i + nlen <= chars.len() {
            let mut eq = true;
            for j in 0..nlen {
                let ch: char = chars[i + j].to_lowercase().next().unwrap_or(chars[i + j]);
                let ch = if ch == 'ё' { 'е' } else { ch };
                if ch != needle_chars[j] {
                    eq = false;
                    break;
                }
            }
            if eq {
                let left_ok = !starts_word || i == 0 || !is_word(chars[i - 1]);
                let right_ok = !ends_word || i + nlen == chars.len() || !is_word(chars[i + nlen]);
                if left_ok && right_ok {
                    out.push_str(replace);
                    i += nlen;
                    matched = true;
                }
            }
        }
        if !matched {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// Разрешить аргумент команды (ID записи или путь к папке) в `(id, PathBuf)`.
fn resolve_recording(store: &Store, raw: &str) -> Result<(String, PathBuf)> {
    let as_path = PathBuf::from(raw);
    if as_path.is_dir() {
        let id = as_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(raw)
            .to_string();
        return Ok((id, as_path));
    }
    let dir = store
        .recording_dir(raw)
        .with_context(|| format!("Запись не найдена: {raw}"))?;
    Ok((raw.to_string(), dir))
}

fn read_daemon_info(paths: &AppPaths) -> Option<(u16, String)> {
    let raw = std::fs::read_to_string(paths.daemon_json_path()).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let port = val.get("port")?.as_u64()? as u16;
    let token = val.get("token")?.as_str()?.trim().to_string();
    if token.is_empty() {
        None
    } else {
        Some((port, token))
    }
}

fn daemon_get(paths: &AppPaths, path: &str) -> Option<Value> {
    let (port, token) = read_daemon_info(paths)?;
    let url = format!("http://127.0.0.1:{port}{path}");
    let agent = ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .timeout_global(Some(Duration::from_secs(2)))
            .build(),
    );
    let mut resp = agent
        .get(&url)
        .header("Authorization", &format!("Bearer {token}"))
        .call()
        .ok()?;
    let raw = resp.body_mut().read_to_string().ok()?;
    serde_json::from_str::<Value>(&raw).ok()
}

fn daemon_post(paths: &AppPaths, path: &str, body: Value) -> Result<Value> {
    let (port, token) = read_daemon_info(paths)
        .ok_or_else(|| anyhow::anyhow!("Запущенный Meet не найден (нет daemon.json)"))?;
    let url = format!("http://127.0.0.1:{port}{path}");
    let agent = ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .timeout_global(Some(Duration::from_secs(15)))
            .build(),
    );
    let payload = serde_json::to_string(&body)?;
    let mut resp = agent
        .post(&url)
        .header("Authorization", &format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .send(&payload)
        .map_err(|e| anyhow::anyhow!("Ошибка запроса к Meet API ({url}): {e}"))?;
    let raw = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| anyhow::anyhow!("Ошибка чтения ответа Meet API: {e}"))?;
    serde_json::from_str::<Value>(&raw)
        .map_err(|e| anyhow::anyhow!("Некорректный JSON от Meet API: {e}"))
}

fn llm_config_with_override(settings: &Settings, args: &[String]) -> LlmConfig {
    let mut cfg = LlmConfig::from(&settings.llm);
    if let Some(p) = flag_value(args, "--provider") {
        cfg.provider = p;
    }
    if let Some(m) = flag_value(args, "--model") {
        cfg.model = Some(m);
    }
    cfg
}

fn load_hotwords_for_cli(paths: &AppPaths, args: &[String]) -> Option<String> {
    if has_flag(args, "--no-hotwords") {
        return None;
    }
    let mut parts = Vec::new();
    if let Ok(disk) = std::fs::read_to_string(paths.hotwords_path()) {
        if !disk.trim().is_empty() {
            parts.push(disk.trim().to_string());
        }
    }
    if let Some(extra) = flag_value(args, "--hotwords") {
        if !extra.starts_with("--") && !extra.trim().is_empty() {
            parts.push(extra.trim().to_string());
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "-h" || a == "--help" || a == "help") {
        print_help();
        return Ok(());
    }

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
            match args.get(2).map(String::as_str) {
                None | Some("list") | Some("--json") => {
                    let voices = store.list_voices()?;
                    println!("{}", serde_json::to_string_pretty(&voices)?);
                }
                Some("rename") => {
                    let old_n = args.get(3).ok_or_else(|| anyhow::anyhow!("Укажите старое имя"))?;
                    let new_n = args.get(4).ok_or_else(|| anyhow::anyhow!("Укажите новое имя"))?;
                    store.rename_voice(old_n, new_n)?;
                    println!("{}", json!({ "ok": true, "old": old_n, "new": new_n }));
                }
                Some("merge") => {
                    let from_n = args.get(3).ok_or_else(|| anyhow::anyhow!("Укажите исходный голос"))?;
                    let into_n = args.get(4).ok_or_else(|| anyhow::anyhow!("Укажите целевой голос"))?;
                    store.merge_voices(from_n, into_n)?;
                    println!("{}", json!({ "ok": true, "from": from_n, "into": into_n }));
                }
                Some("delete") => {
                    let name = args.get(3).ok_or_else(|| anyhow::anyhow!("Укажите имя голоса"))?;
                    store.delete_voice(name)?;
                    println!("{}", json!({ "ok": true, "deleted": name }));
                }
                Some("role") => {
                    let name = args.get(3).ok_or_else(|| anyhow::anyhow!("Укажите имя голоса"))?;
                    let role = args
                        .get(4..)
                        .map(|s| s.join(" "))
                        .filter(|s| !s.trim().is_empty());
                    store.set_voice_role(name, role.clone())?;
                    println!("{}", json!({ "ok": true, "name": name, "role": role }));
                }
                Some(sub) => bail!("Неизвестная подкоманда voices: {sub}"),
            }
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
                    MODEL_GTCRN_DENOISER,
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
        Some("import") => {
            let src = PathBuf::from(
                args.get(2)
                    .ok_or_else(|| anyhow::anyhow!("Укажите путь к аудио/видеофайлу"))?,
            );
            let store = Store::open(&paths, &settings)?;
            let summary = store.import_audio_file(&src)?;
            let rec_dir = store.recording_dir(&summary.id)?;
            if !has_flag(&args, "--no-transcribe") {
                run_transcribe_folder(&paths, &settings, &models_dir, &rec_dir, &args)?;
                let _ = store.reindex_id(&summary.id);
            }
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "id": summary.id,
                    "folder": rec_dir,
                    "transcribed": !has_flag(&args, "--no-transcribe"),
                }))?
            );
        }
        Some("transcribe") => {
            let raw_target = args
                .get(2)
                .ok_or_else(|| anyhow::anyhow!("Укажите путь к папке записи или аудиофайлу"))?;
            let target_path = PathBuf::from(raw_target);
            let store = Store::open(&paths, &settings)?;

            let (folder, single_file_md): (PathBuf, Option<PathBuf>) = if target_path.is_file() {
                // Одиночный аудиофайл (как в 0.6.8): импортируем в библиотеку и также кладём `<stem>.md` рядом
                let summary = store.import_audio_file(&target_path)?;
                let dir = store.recording_dir(&summary.id)?;
                let md_beside = target_path.with_extension("md");
                (dir, Some(md_beside))
            } else {
                let (_id, dir) = resolve_recording(&store, raw_target)?;
                (dir, None)
            };

            let stats = run_transcribe_folder(&paths, &settings, &models_dir, &folder, &args)?;
            if let Some(id) = folder.file_name().and_then(|n| n.to_str()) {
                let _ = store.reindex_id(id);
            }
            if let Some(md_target) = single_file_md {
                let date_prefix = folder
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|s| s.get(0..10))
                    .unwrap_or("meeting");
                let generated_md = folder.join(format!("{date_prefix}_transcript.md"));
                if generated_md.is_file() {
                    let _ = std::fs::copy(&generated_md, &md_target);
                }
            }
            println!("{}", serde_json::to_string_pretty(&stats)?);
        }
        Some("export") => {
            let raw_target = args
                .get(2)
                .ok_or_else(|| anyhow::anyhow!("Укажите папку или ID записи"))?;
            let fmt = flag_value(&args, "--format").unwrap_or_else(|| "md".to_string());
            let out_path = flag_value(&args, "--out");
            let store = Store::open(&paths, &settings)?;
            store.sync()?;
            let (id, _) = resolve_recording(&store, raw_target)?;
            let rendered = store.export_transcript_format(&id, &fmt)?;
            if let Some(out) = out_path {
                write_atomic(Path::new(&out), rendered.as_bytes())?;
                if has_flag(&args, "--json") {
                    println!("{}", json!({ "ok": true, "path": out, "format": fmt }));
                } else {
                    println!("Сохранено: {out}");
                }
            } else if has_flag(&args, "--json") {
                println!("{}", json!({ "id": id, "format": fmt, "content": rendered }));
            } else {
                print!("{rendered}");
            }
        }
        Some("enroll") => {
            let raw_target = args
                .get(2)
                .ok_or_else(|| anyhow::anyhow!("Укажите папку или ID записи"))?;
            let remember = !has_flag(&args, "--no-remember");
            let store = Store::open(&paths, &settings)?;
            store.sync()?;
            let (id, _) = resolve_recording(&store, raw_target)?;
            let mut renamed_total = 0usize;
            let mut pairs = Vec::new();
            for arg in args.iter().skip(3) {
                if arg.starts_with("--") {
                    continue;
                }
                if let Some((old_name, new_name)) = arg.split_once('=') {
                    let n = store.rename_recording_speaker(
                        &id,
                        old_name.trim(),
                        new_name.trim(),
                        remember,
                    )?;
                    renamed_total += n;
                    pairs.push(json!({ "from": old_name.trim(), "to": new_name.trim(), "segments": n }));
                }
            }
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "id": id,
                    "renamed_segments": renamed_total,
                    "remember": remember,
                    "applied": pairs,
                }))?
            );
        }
        Some("fix") => {
            let raw_target = args
                .get(2)
                .ok_or_else(|| anyhow::anyhow!("Укажите папку или ID записи"))?;
            let wrong = args
                .get(3)
                .ok_or_else(|| anyhow::anyhow!("Укажите ошибочное слово/фразу"))?;
            let right = args
                .get(4)
                .ok_or_else(|| anyhow::anyhow!("Укажите правильное написание"))?;
            let store = Store::open(&paths, &settings)?;
            store.sync()?;
            let (id, folder) = resolve_recording(&store, raw_target)?;
            let tr_path = folder.join("transcript.json");
            let raw = std::fs::read_to_string(&tr_path)?;
            let mut tr: Transcript = serde_json::from_str(&raw)?;
            write_atomic(&folder.join("transcript.json.bak"), raw.as_bytes())?;

            let mut changed_indices = Vec::new();
            for (idx, seg) in tr.segments.iter_mut().enumerate() {
                let replaced = replace_ci_word(&seg.text, wrong.as_str(), right.as_str());
                if replaced != seg.text {
                    seg.text = replaced;
                    changed_indices.push(idx);
                }
            }
            let changed = changed_indices.len();
            if changed > 0 {
                let bytes = serde_json::to_vec_pretty(&tr)?;
                write_atomic(&tr_path, &bytes)?;
                meet_store::speakers::invalidate_words_for_indices(&folder, &changed_indices);
                meet_store::speakers::sync_transcript_markdown(&folder, &tr.segments);
                let _ = store.reindex_id(&id);
            }
            if has_flag(&args, "--hotword") {
                let hw_path = paths.hotwords_path();
                let mut existing = std::fs::read_to_string(&hw_path).unwrap_or_default();
                if !existing.lines().any(|l| l.trim() == right.trim()) {
                    if !existing.is_empty() && !existing.ends_with('\n') {
                        existing.push('\n');
                    }
                    existing.push_str(right.trim());
                    existing.push('\n');
                    let _ = write_atomic(&hw_path, existing.as_bytes());
                }
            }
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "ok": true,
                    "id": id,
                    "replaced_segments": changed,
                    "wrong": wrong,
                    "right": right,
                }))?
            );
        }
        Some("devices") => {
            let info = json!({
                "devices": list_devices(),
                "permissions": check_permissions(),
            });
            println!("{}", serde_json::to_string_pretty(&info)?);
        }
        Some("record") => {
            let seconds: Option<u64> = flag_value(&args, "--seconds").and_then(|v| v.parse().ok());
            let title = flag_value(&args, "--title");
            let out_dir = flag_value(&args, "--out")
                .map(PathBuf::from)
                .unwrap_or_else(|| settings.recordings_dir(&paths));
            let temporary = has_flag(&args, "--temporary");
            let cfg = RecordingConfig {
                recordings_dir: out_dir,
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
                std::thread::sleep(Duration::from_secs(secs));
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
            let raw_target = args
                .get(2)
                .ok_or_else(|| anyhow::anyhow!("Укажите папку или ID записи"))?;
            let store = Store::open(&paths, &settings)?;
            store.sync()?;
            let (id, folder) = resolve_recording(&store, raw_target)?;
            let cfg = llm_config_with_override(&settings, &args);
            let md = generate_summary(&folder, &cfg)?;
            let _ = store.reindex_id(&id);
            if has_flag(&args, "--json") {
                println!("{}", serde_json::to_string_pretty(&json!({ "id": id, "summary": md }))?);
            } else {
                println!("{md}");
            }
        }
        Some("analyze") => {
            let raw_target = args
                .get(2)
                .ok_or_else(|| anyhow::anyhow!("Укажите папку или ID записи"))?;
            let store = Store::open(&paths, &settings)?;
            store.sync()?;
            let (id, folder) = resolve_recording(&store, raw_target)?;
            let cfg = llm_config_with_override(&settings, &args);
            let analysis = generate_analysis(&folder, &cfg)?;
            let _ = store.reindex_id(&id);
            println!("{}", serde_json::to_string_pretty(&analysis)?);
        }
        Some("title") => {
            let raw_target = args
                .get(2)
                .ok_or_else(|| anyhow::anyhow!("Укажите папку или ID записи"))?;
            let store = Store::open(&paths, &settings)?;
            store.sync()?;
            let (id, folder) = resolve_recording(&store, raw_target)?;
            let cfg = llm_config_with_override(&settings, &args);
            let title = generate_title(&folder, &cfg)?;
            let _ = store.reindex_id(&id);
            if has_flag(&args, "--json") {
                println!("{}", json!({ "id": id, "title": title }));
            } else {
                println!("{title}");
            }
        }
        Some("improve") => {
            let raw_target = args
                .get(2)
                .ok_or_else(|| anyhow::anyhow!("Укажите папку или ID записи"))?;
            let store = Store::open(&paths, &settings)?;
            store.sync()?;
            let (id, folder) = resolve_recording(&store, raw_target)?;
            let cfg = llm_config_with_override(&settings, &args);
            let glossary = load_lexicon_for_llm(&paths.data_dir);
            let scope = if has_flag(&args, "--all") { "all" } else { "terms" };
            let apply = has_flag(&args, "--apply") && !has_flag(&args, "--dry-run");
            let edits = preview_improve_transcript(&folder, &cfg, glossary.as_deref(), scope)?;
            if apply {
                let pairs: Vec<(usize, String)> =
                    edits.iter().map(|e| (e.index, e.new_text.clone())).collect();
                let indices: Vec<usize> = pairs.iter().map(|(idx, _)| *idx).collect();
                let edited = apply_improve_edits(&folder, &pairs)?;
                if edited > 0 {
                    meet_store::speakers::invalidate_words_for_indices(&folder, &indices);
                    if let Ok(raw) = std::fs::read_to_string(folder.join("transcript.json")) {
                        if let Ok(tr) = serde_json::from_str::<Transcript>(&raw) {
                            meet_store::speakers::sync_transcript_markdown(&folder, &tr.segments);
                        }
                    }
                    let _ = store.reindex_id(&id);
                }
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "ok": true,
                        "id": id,
                        "applied": true,
                        "scope": scope,
                        "edited_segments": edited,
                    }))?
                );
            } else {
                println!("{}", serde_json::to_string_pretty(&edits)?);
            }
        }
        Some("ask") | Some("assist") => {
            let raw_target = args
                .get(2)
                .ok_or_else(|| anyhow::anyhow!("Укажите папку или ID записи"))?;
            let store = Store::open(&paths, &settings)?;
            store.sync()?;
            let (id, folder) = resolve_recording(&store, raw_target)?;
            // Собираем слова вопроса, пропуская флаги вроде `--provider claude` и `--json`
            let mut q_words = Vec::new();
            let mut skip_next = false;
            for tok in args.iter().skip(3) {
                if skip_next {
                    skip_next = false;
                    continue;
                }
                if tok == "--provider" || tok == "--model" {
                    skip_next = true;
                    continue;
                }
                if tok == "--json" {
                    continue;
                }
                q_words.push(tok.as_str());
            }
            let question = q_words.join(" ");
            if question.trim().is_empty() {
                bail!("Укажите вопрос после пути/ID записи");
            }
            let cfg = llm_config_with_override(&settings, &args);
            let (_u, reply) = ask_assistant(
                &folder,
                &cfg,
                &settings.assist.profile,
                &settings.assist.autonomy,
                &settings.assist.kb_exclude,
                &question,
                None,
            )?;
            if has_flag(&args, "--json") {
                println!("{}", serde_json::to_string_pretty(&json!({ "id": id, "reply": reply }))?);
            } else {
                println!("{}", reply.text.unwrap_or_default());
            }
        }
        Some("live-stop") => {
            let resp = daemon_post(&paths, "/live/stop", json!({}))?;
            println!("{}", serde_json::to_string_pretty(&resp)?);
        }
        Some("status") => {
            let daemon = daemon_get(&paths, "/state");
            let store = Store::open(&paths, &settings)?;
            let stats = store.sync()?;
            let llm_cfg = LlmConfig::from(&settings.llm);
            let out = json!({
                "version": env!("CARGO_PKG_VERSION"),
                "daemon_running": daemon.is_some(),
                "daemon": daemon,
                "stats": stats,
                "permissions": check_permissions(),
                "providers": detect_providers(&llm_cfg),
            });
            println!("{}", serde_json::to_string_pretty(&out)?);
        }
        Some("kb-export") | Some("notes") => {
            let raw_target = args
                .get(2)
                .ok_or_else(|| anyhow::anyhow!("Укажите папку или ID записи"))?;
            let force = has_flag(&args, "--force");
            let store = Store::open(&paths, &settings)?;
            store.sync()?;
            let (id, _) = resolve_recording(&store, raw_target)?;
            let res = store.export_to_kb(&id, &settings.export, force)?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        Some("ml-worker") => {
            run_ml_worker(&models_dir, &settings.asr.accelerator)?;
        }
        Some(cmd) => {
            eprintln!("Неизвестная команда: {cmd}. Запустите `meet --help` для списка команд.");
            std::process::exit(2);
        }
    }
    Ok(())
}

fn run_transcribe_folder(
    paths: &AppPaths,
    settings: &Settings,
    models_dir: &Path,
    folder: &Path,
    args: &[String],
) -> Result<meet_ml::TranscribeStats> {
    let mut engine = MlEngine::new(models_dir);
    engine.configure_accelerator(&settings.asr.accelerator);
    if let Some(prov) = flag_value(args, "--provider") {
        engine.set_asr_provider(&prov);
        engine.set_diarize_provider(&prov);
    }
    if let Some(prov) = flag_value(args, "--asr-provider") {
        engine.set_asr_provider(prov);
    }
    let seg_prov = flag_value(args, "--seg-provider");
    let emb_prov = flag_value(args, "--emb-provider");
    if seg_prov.is_some() || emb_prov.is_some() {
        engine.set_diarize_providers(
            seg_prov.unwrap_or_else(|| engine.diarize_provider().to_string()),
            emb_prov.unwrap_or_else(|| engine.diarize_provider().to_string()),
        );
    }
    let hotwords = load_hotwords_for_cli(paths, args);
    let num_speakers = flag_value(args, "--speakers").and_then(|v| v.parse::<i32>().ok());
    let opts = TranscribeOptions {
        preset: flag_value(args, "--preset").unwrap_or_else(|| settings.asr.preset.clone()),
        language: settings.asr.language.clone(),
        owner_name: settings.asr.owner_name.clone(),
        voice_threshold: settings.asr.voice_threshold,
        mic_dedupe: settings.asr.mic_dedupe,
        mic_speakers: settings.asr.mic_speakers && !has_flag(args, "--no-mic-speakers"),
        hotwords,
        skip_diarization: has_flag(args, "--no-diarize"),
        num_speakers,
        denoise_mode: flag_value(args, "--denoise").unwrap_or_else(|| settings.asr.denoise.clone()),
        decoding_mode: flag_value(args, "--mode")
            .unwrap_or_else(|| settings.asr.decoding_mode.clone()),
        speaker_aware_chunking: settings.asr.speaker_aware_chunking
            && !has_flag(args, "--no-speaker-chunking"),
    };
    let voices_dir = settings.voices_dir(paths);
    let stats = engine.transcribe_recording(folder, &voices_dir, &opts, |p| {
        eprintln!("[{:3}%] ({}) {}", p.percent, p.stage, p.message);
    })?;
    apply_saved_replacements_cli(paths, folder);
    Ok(stats)
}

fn apply_saved_replacements_cli(paths: &AppPaths, folder: &Path) {
    let rules_path = paths.data_dir.join("replacements.json");
    let Ok(raw_rules) = std::fs::read_to_string(&rules_path) else {
        return;
    };
    let Ok(rules) = serde_json::from_str::<Vec<Value>>(&raw_rules) else {
        return;
    };
    let pairs: Vec<(String, String)> = rules
        .into_iter()
        .filter_map(|v| {
            let f = v.get("find")?.as_str()?.trim().to_string();
            let r = v.get("replace")?.as_str()?.trim().to_string();
            (!f.is_empty() && f != r).then_some((f, r))
        })
        .collect();
    if pairs.is_empty() {
        return;
    }
    let tr_path = folder.join("transcript.json");
    let Ok(raw_tr) = std::fs::read_to_string(&tr_path) else {
        return;
    };
    let Ok(mut tr) = serde_json::from_str::<Transcript>(&raw_tr) else {
        return;
    };
    let mut changed = 0usize;
    for seg in &mut tr.segments {
        for (find, replace) in &pairs {
            if seg.text.contains(find.as_str()) {
                seg.text = seg.text.replace(find.as_str(), replace.as_str());
                changed += 1;
            }
        }
    }
    if changed > 0 {
        if let Ok(bytes) = serde_json::to_vec_pretty(&tr) {
            let _ = write_atomic(&tr_path, &bytes);
            meet_store::speakers::sync_transcript_markdown(folder, &tr.segments);
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum WorkerRequest {
    Transcribe {
        recording_dir: String,
        voices_dir: String,
        options: Box<TranscribeOptions>,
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

fn run_ml_worker(models_dir: &Path, accelerator: &str) -> Result<()> {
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

fn emit<W: Write>(out: &mut W, ev: &WorkerEvent) -> Result<()> {
    serde_json::to_writer(&mut *out, ev)?;
    out.write_all(b"\n")?;
    out.flush()?;
    Ok(())
}
