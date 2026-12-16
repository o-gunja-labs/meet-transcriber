//! Управление живой записью встреч, живой расшифровкой (из PCM ring-buffer),
//! живым чатом HUD и детектором звонков в настольном приложении Meet 1.0.

use crate::commands::{wait_for_consent, ConsentMap};
use crate::jobs::JobManager;
use meet_audio::{
    CallWatcherRunner, FinishedRecording, RecordingConfig, RecordingSession, RecordingSnapshot,
    WatcherAction, WatcherConfig, WatcherSnapshot, LIVE_SAMPLE_RATE,
};
use meet_core::{AppPaths, ChatEntry, Settings};
use meet_llm::{
    append_chat_entry, ask_live_assistant_interactive as llm_ask_live_interactive, clear_chat,
    load_chat, AssistantStreamEvent, LlmConfig,
};
use meet_ml::asr::AsrEngine;
use meet_store::Store;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tracing::{info, warn};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveSegment {
    pub id: String,
    pub start: f64,
    pub end: f64,
    pub speaker: String,
    pub text: String,
    pub track: String,
}

pub struct RecorderManager {
    paths: AppPaths,
    settings: Arc<RwLock<Settings>>,
    store: Arc<Store>,
    jobs: JobManager,
    app: Arc<Mutex<Option<AppHandle>>>,
    session: Arc<Mutex<Option<RecordingSession>>>,
    watcher: Arc<Mutex<Option<CallWatcherRunner>>>,
    live_segments: Arc<Mutex<Vec<LiveSegment>>>,
    live_stop: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    live_chat_mem: Arc<Mutex<Vec<ChatEntry>>>,
    pending_consents: ConsentMap,
}

impl RecorderManager {
    pub fn new(
        paths: AppPaths,
        settings: Arc<RwLock<Settings>>,
        store: Arc<Store>,
        jobs: JobManager,
        pending_consents: ConsentMap,
    ) -> Arc<Self> {
        let mgr = Arc::new(Self {
            paths,
            settings,
            store,
            jobs,
            app: Arc::new(Mutex::new(None)),
            session: Arc::new(Mutex::new(None)),
            watcher: Arc::new(Mutex::new(None)),
            live_segments: Arc::new(Mutex::new(Vec::new())),
            live_stop: Arc::new(Mutex::new(None)),
            live_chat_mem: Arc::new(Mutex::new(Vec::new())),
            pending_consents,
        });

        // Фоновый поток телеметрии уровней (~10 Гц, только пока идёт запись) + таймер в Menu Bar macOS
        let weak = Arc::downgrade(&mgr);
        thread::spawn(move || {
            let mut last_tray_sec: u64 = u64::MAX;
            loop {
                thread::sleep(Duration::from_millis(100));
                let Some(this) = weak.upgrade() else {
                    break;
                };
                let snap = {
                    let Ok(g) = this.session.lock() else {
                        continue;
                    };
                    g.as_ref().map(RecordingSession::snapshot)
                };
                if let Some(snap) = snap {
                    this.emit_event("recording:levels", &snap);
                    let sec = snap.elapsed_s.max(0.0) as u64;
                    if sec != last_tray_sec {
                        last_tray_sec = sec;
                        this.update_tray_elapsed(Some(sec));
                    }
                } else if last_tray_sec != u64::MAX {
                    last_tray_sec = u64::MAX;
                    this.update_tray_elapsed(None);
                }
            }
        });

        mgr
    }

    pub fn attach_app(self: &Arc<Self>, app: AppHandle) {
        if let Ok(mut g) = self.app.lock() {
            *g = Some(app);
        }
        self.start_watcher();
    }

    fn start_watcher(self: &Arc<Self>) {
        let cfg = watcher_config_from(&self.settings.read().unwrap());
        let weak = Arc::downgrade(self);
        let runner = CallWatcherRunner::start(cfg, move |action, ws| {
            let Some(this) = weak.upgrade() else {
                return;
            };
            this.emit_event("watcher:state", &ws);
            match action {
                WatcherAction::Start { app, title } => {
                    if this.is_recording() {
                        return;
                    }
                    info!(app = %app, "Автозапись: обнаружен звонок");
                    let app_label = app.clone();
                    if let Err(e) = this.start_recording_inner(title, false, true, Some(app)) {
                        warn!(error = %e, "Автозапись не смогла стартовать");
                    } else {
                        this.send_notification(
                            "Автозапись звонка",
                            &format!("Meet записывает звонок ({app_label})"),
                        );
                    }
                }
                WatcherAction::Stop { reason } => {
                    let should_stop = this
                        .session
                        .lock()
                        .ok()
                        .and_then(|g| g.as_ref().map(|s| s.snapshot().auto_started))
                        .unwrap_or(false);
                    if !should_stop {
                        return;
                    }
                    let (min_s, grace_s) = {
                        let s = this.settings.read().unwrap();
                        (
                            s.auto_record.min_call_seconds,
                            (s.auto_record.grace_minutes * 60.0).max(0.0),
                        )
                    };
                    let elapsed = this.snapshot().elapsed_s;
                    // Вычитаем грейс-период из полной длительности, а короткий звонок не удаляем
                    // с диска, а лишь не отправляем в авторасшифровку (как в 0.6.8).
                    let effective_s = (elapsed - grace_s).max(0.0);
                    let skip_auto_transcribe = effective_s < min_s;
                    info!(
                        reason = %reason,
                        elapsed_s = elapsed,
                        effective_s = effective_s,
                        skip_auto_transcribe,
                        "Автозапись: звонок завершён"
                    );
                    let _ = this.stop_recording_inner(false, skip_auto_transcribe);
                }
                WatcherAction::None => {}
            }
        });
        if let Ok(mut g) = self.watcher.lock() {
            *g = Some(runner);
        }
    }

    pub fn reload_watcher_config(&self) {
        let cfg = watcher_config_from(&self.settings.read().unwrap());
        if let Ok(g) = self.watcher.lock() {
            if let Some(ref w) = *g {
                w.update_config(cfg);
            }
        }
        let ws = self.watcher_snapshot();
        self.emit_event("watcher:state", &ws);
        self.sync_tray();
    }

    pub fn is_recording(&self) -> bool {
        self.session.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    pub fn snapshot(&self) -> RecordingSnapshot {
        self.session
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(RecordingSession::snapshot))
            .unwrap_or_default()
    }

    pub fn watcher_snapshot(&self) -> WatcherSnapshot {
        self.watcher
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(CallWatcherRunner::snapshot))
            .unwrap_or_default()
    }

    pub fn live_segments(&self) -> Vec<LiveSegment> {
        self.live_segments
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn live_chat(&self) -> Vec<ChatEntry> {
        let folder = self.active_folder();
        if let Some(ref dir) = folder {
            let disk = load_chat(dir);
            if !disk.is_empty() {
                return disk;
            }
        }
        self.live_chat_mem
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn clear_live_chat(&self) -> Result<(), String> {
        if let Some(dir) = self.active_folder() {
            clear_chat(&dir).map_err(|e| e.to_string())?;
        }
        if let Ok(mut g) = self.live_chat_mem.lock() {
            g.clear();
        }
        self.emit_event("live:chat_updated", &true);
        Ok(())
    }

    pub fn ask_live_assistant(
        &self,
        message: String,
        attachments: Vec<String>,
    ) -> Result<ChatEntry, String> {
        let folder = self.active_folder();
        let lines: Vec<String> = self
            .live_segments()
            .into_iter()
            .map(|s| {
                let mins = (s.start / 60.0).floor() as u64;
                let secs = (s.start % 60.0).floor() as u64;
                format!("[{mins:02}:{secs:02}] {}: {}", s.speaker, s.text)
            })
            .collect();

        let (cfg, profile, autonomy, kb_exclude) = {
            let s = self.settings.read().unwrap();
            (
                LlmConfig::from(&s.llm),
                s.assist.profile.clone(),
                s.assist.autonomy.clone(),
                s.assist.kb_exclude.clone(),
            )
        };

        let mem_history = if folder.is_none() {
            self.live_chat_mem
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let att_paths: Vec<PathBuf> = attachments
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect();

        let (user_entry, assistant_entry) = llm_ask_live_interactive(
            folder.as_deref(),
            &mem_history,
            &lines,
            &cfg,
            &profile,
            &autonomy,
            &kb_exclude,
            &message,
            &att_paths,
            |ev| match ev {
                AssistantStreamEvent::TextDelta { delta } => {
                    self.emit_event(
                        "live:chat_chunk",
                        &serde_json::json!({ "delta": delta }),
                    );
                }
                AssistantStreamEvent::ToolUse { id, name, summary } => {
                    self.emit_event(
                        "live:tool",
                        &serde_json::json!({
                            "phase": "use",
                            "id": id,
                            "name": name,
                            "summary": summary,
                        }),
                    );
                }
                AssistantStreamEvent::ToolResult { id, ok, preview } => {
                    self.emit_event(
                        "live:tool",
                        &serde_json::json!({
                            "phase": "result",
                            "id": id,
                            "ok": ok,
                            "preview": preview,
                        }),
                    );
                }
            },
            |prompt| {
                let app_opt = self.app.lock().ok().and_then(|g| g.clone());
                if let Some(app) = app_opt {
                    wait_for_consent(
                        &app,
                        "live:consent_request",
                        None,
                        &self.pending_consents,
                        prompt,
                    )
                } else {
                    false
                }
            },
        )
        .map_err(|e| e.to_string())?;

        if folder.is_none() {
            if let Ok(mut mem) = self.live_chat_mem.lock() {
                mem.push(user_entry);
                mem.push(assistant_entry.clone());
            }
        }
        self.emit_event("live:chat_updated", &true);
        Ok(assistant_entry)
    }

    fn active_folder(&self) -> Option<PathBuf> {
        self.session.lock().ok().and_then(|g| {
            g.as_ref().and_then(|s| {
                if s.snapshot().temporary {
                    None
                } else {
                    Some(s.folder().to_path_buf())
                }
            })
        })
    }

    pub fn start_recording(
        &self,
        title: Option<String>,
        temporary: bool,
    ) -> Result<RecordingSnapshot, String> {
        self.start_recording_inner(title, temporary, false, None)
    }

    fn start_recording_inner(
        &self,
        title: Option<String>,
        temporary: bool,
        auto_started: bool,
        call_app: Option<String>,
    ) -> Result<RecordingSnapshot, String> {
        let mut guard = self
            .session
            .lock()
            .map_err(|_| "Mutex poisoned".to_string())?;
        if guard.is_some() {
            return Err("Запись уже идёт".into());
        }

        let (cfg, models_dir, voices_dir, preset, language, owner_name, voice_threshold, mic_dedupe) = {
            let s = self.settings.read().unwrap();
            (
                RecordingConfig {
                    recordings_dir: s.recordings_dir(&self.paths),
                    mic_device: s.recording.mic_device.clone(),
                    sys_device: s.recording.sys_device.clone(),
                    mac_capture: s.recording.mac_capture.clone(),
                    skip_bluetooth_mic: s.recording.skip_bluetooth_mic,
                    opus_bitrate_kbps: s.recording.opus_bitrate_kbps,
                    title,
                    temporary,
                    auto_started,
                    call_app,
                },
                s.models_dir(&self.paths),
                s.voices_dir(&self.paths),
                s.asr.preset.clone(),
                s.asr.language.clone(),
                s.asr.owner_name.clone(),
                s.asr.voice_threshold,
                s.asr.mic_dedupe,
            )
        };

        let session = RecordingSession::start(cfg).map_err(|e| e.to_string())?;
        let pcm_tap = session.pcm_tap();
        let snap = session.snapshot();
        let session_folder = (!temporary).then(|| session.folder().to_path_buf());
        *guard = Some(session);
        drop(guard);

        // Очищаем живые реплики прошлой сессии; пре-митинг сообщения из памяти переносим
        // в `assistant/chat.jsonl` новой записи (если она не временная), чтобы чат не терялся.
        if let Ok(mut g) = self.live_segments.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.live_chat_mem.lock() {
            if let Some(ref dir) = session_folder {
                for entry in g.iter() {
                    let _ = append_chat_entry(dir, entry);
                }
            }
            g.clear();
        }
        self.spawn_live_asr(
            pcm_tap,
            models_dir,
            voices_dir,
            preset,
            language,
            owner_name,
            voice_threshold,
            mic_dedupe,
        );

        self.emit_event("recording:state", &snap);
        self.emit_event("live:reset", &true);
        self.sync_tray();
        Ok(snap)
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_live_asr(
        &self,
        pcm_tap: Arc<meet_audio::PcmTap>,
        models_dir: PathBuf,
        voices_dir: PathBuf,
        preset: String,
        language: String,
        owner_name: String,
        voice_threshold: f32,
        mic_dedupe: bool,
    ) {
        let stop = Arc::new(AtomicBool::new(false));
        if let Ok(mut slot) = self.live_stop.lock() {
            if let Some(prev) = slot.replace(Arc::clone(&stop)) {
                prev.store(true, Ordering::SeqCst);
            }
        }
        let segments_slot = Arc::clone(&self.live_segments);
        let app_slot = Arc::clone(&self.app);
        let hotwords_raw = crate::system::read_hotwords(&self.paths);
        let replacements = crate::system::read_replacements(&self.paths);

        thread::spawn(move || {
            // Для живой расшифровки во время звонка выбираем быструю модель (GigaAM / Parakeet):
            // если в настройках выбран тяжёлый Whisper, пробуем `gigaam-v4-ctc` / `gigaam-v4`,
            // чтобы не перегружать CPU во время видеозвонка.
            let live_preset = if preset.starts_with("whisper-") {
                if meet_ml::models::model_path(&models_dir, meet_ml::models::MODEL_GIGAAM_V4_CTC)
                    .is_ok()
                {
                    meet_ml::models::MODEL_GIGAAM_V4_CTC.to_string()
                } else {
                    meet_ml::models::MODEL_GIGAAM_V4.to_string()
                }
            } else {
                preset.clone()
            };
            let Ok(mut engine) = AsrEngine::load_live(&models_dir, &live_preset, &language)
                .or_else(|_| {
                    AsrEngine::load_live(&models_dir, meet_ml::models::MODEL_GIGAAM_V4, &language)
                })
            else {
                info!("Живая расшифровка пропущена: базовые модели ONNX ещё не скачаны");
                return;
            };

            let mut voice_tracker =
                meet_ml::live_voices::LiveVoiceTracker::load(&models_dir, &voices_dir, voice_threshold);
            let mut recent_sys: Vec<(f64, f64, String)> = Vec::new();
            let translit_rules = if hotwords_raw.trim().is_empty() {
                Vec::new()
            } else {
                meet_ml::translit::build_translit_rules(&hotwords_raw)
            };

            let mut sys_src = LiveTrackSource::new(&models_dir);
            let mut mic_src = LiveTrackSource::new(&models_dir);

            while !stop.load(Ordering::Relaxed) {
                // Опрашиваем кольцевой буфер каждые 150 мс: потоковый Silero VAD выдаёт
                // чистую реплику сразу по окончании паузы (~0.42 с, итоговый отклик 1–2.5 с).
                for _ in 0..3 {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(50));
                }

                sys_src.pull(&pcm_tap.sys);
                mic_src.pull(&pcm_tap.mic);

                let mut fresh = Vec::new();
                let mut relabels: Vec<(String, String)> = Vec::new();

                // В живом HUD всегда используем быстрый greedy_search (hotwords = None)
                while let Some((sys_chunk, sys_offset, from_vad)) = sys_src.take_ready_chunk() {
                    let mut raws = if from_vad {
                        engine.transcribe_live_utterance(&sys_chunk, sys_offset, "sys")
                    } else {
                        engine.transcribe_live_chunk(&sys_chunk, sys_offset, "sys", None)
                    };
                    if raws.is_empty() {
                        continue;
                    }
                    if !translit_rules.is_empty() {
                        meet_ml::translit::apply_rules_to_raw_segments(&mut raws, &translit_rules);
                    }
                    let speaker = if let Some(ref mut vt) = voice_tracker {
                        let (name, rel) = vt.identify_sys_chunk(&sys_chunk);
                        if let Some(pair) = rel {
                            relabels.push(pair);
                        }
                        name
                    } else {
                        "Собеседник".into()
                    };
                    for raw in raws {
                        let mut text = raw.text;
                        if !replacements.is_empty() {
                            text = crate::system::apply_replacements_to_text(&text, &replacements);
                        }
                        recent_sys.push((raw.start, raw.end, text.clone()));
                        if recent_sys.len() > 24 {
                            recent_sys.remove(0);
                        }
                        fresh.push(LiveSegment {
                            id: Uuid::new_v4().simple().to_string(),
                            start: raw.start,
                            end: raw.end,
                            speaker: speaker.clone(),
                            text,
                            track: "sys".into(),
                        });
                    }
                }
                while let Some((mic_chunk, mic_offset, from_vad)) = mic_src.take_ready_chunk() {
                    // В режиме Silero VAD отсекаем только ультратихий шум/наводку (< 0.004);
                    // в fallback-режиме (окно с тишиной) — прежний порог 0.008.
                    let rms_floor = if from_vad { 0.004 } else { 0.008 };
                    if frame_rms(&mic_chunk) < rms_floor {
                        continue;
                    }
                    let mut raws = if from_vad {
                        engine.transcribe_live_utterance(&mic_chunk, mic_offset, "mic")
                    } else {
                        engine.transcribe_live_chunk(&mic_chunk, mic_offset, "mic", None)
                    };
                    if raws.is_empty() {
                        continue;
                    }
                    if !translit_rules.is_empty() {
                        meet_ml::translit::apply_rules_to_raw_segments(&mut raws, &translit_rules);
                    }
                    let mic_speaker = if let Some(ref vt) = voice_tracker {
                        vt.identify_mic_chunk(&mic_chunk, &owner_name)
                    } else {
                        owner_name.clone()
                    };
                    for raw in raws {
                        let mut text = raw.text;
                        if !replacements.is_empty() {
                            text = crate::system::apply_replacements_to_text(&text, &replacements);
                        }
                        if mic_dedupe
                            && meet_ml::live_voices::is_live_mic_echo(&text, raw.start, &recent_sys)
                        {
                            continue;
                        }
                        fresh.push(LiveSegment {
                            id: Uuid::new_v4().simple().to_string(),
                            start: raw.start,
                            end: raw.end,
                            speaker: mic_speaker.clone(),
                            text,
                            track: "mic".into(),
                        });
                    }
                }

                // Применяем переименования задним числом (если онлайн-кластер опознан по базе голосов)
                if !relabels.is_empty() {
                    if let Ok(mut list) = segments_slot.lock() {
                        for (old_lbl, new_name) in &relabels {
                            for seg in list.iter_mut() {
                                if seg.speaker == *old_lbl {
                                    seg.speaker = new_name.clone();
                                }
                            }
                        }
                    }
                    if let Ok(g) = app_slot.lock() {
                        if let Some(ref app) = *g {
                            for (old_lbl, new_name) in &relabels {
                                let _ = app.emit(
                                    "live:relabel",
                                    serde_json::json!({ "from": old_lbl, "to": new_name }),
                                );
                            }
                        }
                    }
                }

                if fresh.is_empty() {
                    continue;
                }
                fresh.sort_by(|a, b| {
                    a.start
                        .partial_cmp(&b.start)
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                if let Ok(mut list) = segments_slot.lock() {
                    list.extend(fresh.iter().cloned());
                }
                if let Ok(g) = app_slot.lock() {
                    if let Some(ref app) = *g {
                        for seg in &fresh {
                            let _ = app.emit("live:segment", seg);
                        }
                    }
                }
            }
        });
    }

    pub fn set_title(&self, title: Option<String>) -> RecordingSnapshot {
        if let Ok(g) = self.session.lock() {
            if let Some(ref s) = *g {
                s.set_title(title);
            }
        }
        let snap = self.snapshot();
        self.emit_event("recording:state", &snap);
        snap
    }

    /// Перевести идущую временную встречу в обычную запись (сохранится после остановки).
    pub fn keep_temporary_recording(&self) -> Result<RecordingSnapshot, String> {
        let folder = {
            let guard = self
                .session
                .lock()
                .map_err(|_| "Mutex poisoned".to_string())?;
            let Some(ref session) = *guard else {
                return Err("Сейчас запись не ведётся".into());
            };
            session.keep_as_regular();
            session.folder().to_path_buf()
        };
        if let Ok(mut mem) = self.live_chat_mem.lock() {
            for entry in mem.iter() {
                let _ = append_chat_entry(&folder, entry);
            }
            mem.clear();
        }
        let snap = self.snapshot();
        self.emit_event("recording:state", &snap);
        self.emit_event("live:chat_updated", &true);
        self.sync_tray();
        Ok(snap)
    }

    pub fn stop_recording(&self, discard: bool) -> Result<FinishedRecording, String> {
        self.stop_recording_inner(discard, false)
    }

    fn stop_recording_inner(
        &self,
        discard: bool,
        skip_auto_transcribe: bool,
    ) -> Result<FinishedRecording, String> {
        if let Ok(mut slot) = self.live_stop.lock() {
            if let Some(flag) = slot.take() {
                flag.store(true, Ordering::SeqCst);
            }
        }
        let session = {
            let mut guard = self
                .session
                .lock()
                .map_err(|_| "Mutex poisoned".to_string())?;
            guard
                .take()
                .ok_or_else(|| "Сейчас запись не ведётся".to_string())?
        };

        let finished = session.stop(discard).map_err(|e| e.to_string())?;
        self.emit_event("recording:state", &RecordingSnapshot::default());
        self.sync_tray();

        if !finished.discarded {
            if let Err(e) = self.store.reindex_id(&finished.id) {
                warn!(id = %finished.id, error = %e, "Не удалось проиндексировать новую запись");
            }
            self.emit_event("library:updated", &finished.id);

            let settings = self.settings.read().unwrap().clone();
            if !skip_auto_transcribe {
                let folder_for_hook = self
                    .store
                    .recording_dir(&finished.id)
                    .unwrap_or_else(|_| finished.folder.clone());
                let title_for_hook = self
                    .store
                    .get_recording_detail(&finished.id)
                    .ok()
                    .and_then(|d| d.meta.title);
                let _ = crate::hooks::fire_hook(
                    &self.paths,
                    &settings,
                    crate::hooks::HookEvent::PostRecord,
                    &folder_for_hook,
                    &finished.id,
                    title_for_hook.as_deref(),
                    false,
                );
            }
            if settings.asr.auto_transcribe && !skip_auto_transcribe {
                if let Ok(dir) = self.store.recording_dir(&finished.id) {
                    let _ = self.jobs.enqueue_transcribe(
                        finished.id.clone(),
                        dir,
                        &self.paths,
                        &settings,
                    );
                }
            }
        }

        Ok(finished)
    }

    fn emit_event<T: serde::Serialize>(&self, name: &str, payload: &T) {
        if let Ok(g) = self.app.lock() {
            if let Some(ref app) = *g {
                let _ = app.emit(name, payload);
            }
        }
    }

    fn send_notification(&self, title: &str, body: &str) {
        let app = self.app.lock().ok().and_then(|g| g.clone());
        let Some(app) = app else {
            return;
        };
        let title = title.to_string();
        let body = body.to_string();
        thread::spawn(move || {
            use tauri_plugin_notification::NotificationExt;
            let _ = app.notification().builder().title(title).body(body).show();
        });
    }

    fn update_tray_elapsed(&self, elapsed_s: Option<u64>) {
        #[cfg(target_os = "macos")]
        {
            let app = self.app.lock().ok().and_then(|g| g.clone());
            let Some(app) = app else {
                return;
            };
            let label = elapsed_s.map(|sec| {
                let mins = sec / 60;
                let rem = sec % 60;
                format!("{mins:02}:{rem:02}")
            });
            thread::spawn(move || {
                if let Some(tray) = app.tray_by_id("main-tray") {
                    let _ = tray.set_title(label.as_deref());
                }
            });
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = elapsed_s;
        }
    }

    pub fn sync_tray(&self) {
        let app = self.app.lock().ok().and_then(|g| g.clone());
        let Some(app) = app else {
            return;
        };
        let snap = self.snapshot();
        let recording = snap.active;
        let temporary = snap.temporary;
        let auto_record = self
            .settings
            .read()
            .map(|s| s.auto_record.enabled)
            .unwrap_or(true);
        let tip = if recording && temporary {
            "Meet — идёт временная запись"
        } else if recording {
            "Meet — идёт запись"
        } else {
            "Meet — запись не идёт"
        };
        // Выполняем на фоновом потоке, чтобы вызовы `tray.set_tooltip` / `set_icon` / `set_menu`
        // (в Tauri 2 они синхронно ждут main thread) никогда не приводили к deadlock.
        thread::spawn(move || {
            if let Some(tray) = app.tray_by_id("main-tray") {
                let _ = tray.set_tooltip(Some(tip));
                let icon_bytes: &[u8] = if recording {
                    include_bytes!("../icons/tray-recording-64.png")
                } else {
                    include_bytes!("../icons/tray-idle-64.png")
                };
                if let Ok(img) = tauri::image::Image::from_bytes(icon_bytes) {
                    let _ = tray.set_icon(Some(img));
                }
                if let Ok(menu) = crate::build_tray_menu(&app, recording, temporary, auto_record) {
                    let _ = tray.set_menu(Some(menu));
                }
                #[cfg(target_os = "macos")]
                if !recording {
                    let _ = tray.set_title(None::<&str>);
                }
            }
        });
    }
}

fn watcher_config_from(s: &Settings) -> WatcherConfig {
    WatcherConfig {
        enabled: s.auto_record.enabled,
        grace_s: (s.auto_record.grace_minutes * 60.0).max(10.0),
        processes: s.auto_record.processes.clone(),
        browser_require_site: s.auto_record.browser_require_site,
        call_sites: s.auto_record.call_sites.clone(),
        ..WatcherConfig::default()
    }
}

// ── Адаптивное окно живой расшифровки (по естественным паузам речи) ──────────

const LIVE_MIN_WINDOW_SAMPLES: usize = (LIVE_SAMPLE_RATE as usize * 7) / 2; // 3.5 с
const LIVE_TARGET_WINDOW_SAMPLES: usize = (LIVE_SAMPLE_RATE as usize * 9) / 2; // 4.5 с
const LIVE_MAX_WINDOW_SAMPLES: usize = LIVE_SAMPLE_RATE as usize * 7; // 7.0 с
const LIVE_SEARCH_TAIL_SAMPLES: usize = (LIVE_SAMPLE_RATE as usize * 3) / 2; // 1.5 с
const LIVE_VALLEY_FRAME_SAMPLES: usize = (LIVE_SAMPLE_RATE as usize * 120) / 1000; // 120 мс
const LIVE_VALLEY_STEP_SAMPLES: usize = (LIVE_SAMPLE_RATE as usize * 30) / 1000; // 30 мс
const LIVE_VALLEY_RATIO: f32 = 0.35;

enum LiveTrackSource {
    Vad {
        stream: meet_ml::asr::LiveVadStream,
        ring_cursor: u64,
    },
    Fallback(LiveTrackBuffer),
}

impl LiveTrackSource {
    fn new(models_dir: &std::path::Path) -> Self {
        match meet_ml::asr::LiveVadStream::new(models_dir) {
            Ok(stream) => Self::Vad {
                stream,
                ring_cursor: 0,
            },
            Err(_) => Self::Fallback(LiveTrackBuffer::new()),
        }
    }

    fn pull(&mut self, ring: &meet_audio::PcmRing) {
        match self {
            Self::Vad {
                stream,
                ring_cursor,
            } => {
                let (chunk, next_cursor) = ring.read_since(*ring_cursor);
                if !chunk.is_empty() {
                    let chunk_start = next_cursor.saturating_sub(chunk.len() as u64);
                    stream.push(&chunk, chunk_start);
                }
                *ring_cursor = next_cursor;
            }
            Self::Fallback(buf) => buf.pull(ring),
        }
    }

    fn take_ready_chunk(&mut self) -> Option<(Vec<f32>, f64, bool)> {
        match self {
            Self::Vad { stream, .. } => stream
                .pop_utterance()
                .map(|(pcm, start_s)| (pcm, start_s, true)),
            Self::Fallback(buf) => buf
                .take_ready_chunk()
                .map(|(pcm, start_s)| (pcm, start_s, false)),
        }
    }
}

struct LiveTrackBuffer {
    ring_cursor: u64,
    buf: Vec<f32>,
    buf_start_sample: u64,
}

impl LiveTrackBuffer {
    fn new() -> Self {
        Self {
            ring_cursor: 0,
            buf: Vec::with_capacity(LIVE_MAX_WINDOW_SAMPLES + LIVE_SAMPLE_RATE as usize),
            buf_start_sample: 0,
        }
    }

    fn pull(&mut self, ring: &meet_audio::PcmRing) {
        let (chunk, next_cursor) = ring.read_since(self.ring_cursor);
        if !chunk.is_empty() {
            let chunk_start = next_cursor.saturating_sub(chunk.len() as u64);
            if self.buf.is_empty() {
                self.buf_start_sample = chunk_start;
            } else if chunk_start > self.buf_start_sample + self.buf.len() as u64 {
                // Кольцевой буфер успел перезаписать старые данные пока ASR был занят
                self.buf.clear();
                self.buf_start_sample = chunk_start;
            }
            self.buf.extend_from_slice(&chunk);
        }
        self.ring_cursor = next_cursor;
    }

    fn take_ready_chunk(&mut self) -> Option<(Vec<f32>, f64)> {
        let cut = find_adaptive_cut(&self.buf)?;
        let offset_s = self.buf_start_sample as f64 / LIVE_SAMPLE_RATE as f64;
        let out: Vec<f32> = self.buf.drain(..cut).collect();
        self.buf_start_sample += cut as u64;
        Some((out, offset_s))
    }
}

fn frame_rms(slice: &[f32]) -> f32 {
    if slice.is_empty() {
        return 0.0;
    }
    let sum_sq: f32 = slice.iter().map(|&x| x * x).sum();
    (sum_sq / slice.len() as f32).sqrt()
}

/// Найти оптимальную точку разреза буфера (в сэмплах 16 кГц):
/// - Ждём минимум до целевого окна `4.5 с`;
/// - Сканируем хвостовые `1.5 с` (но не раньше `3.5 с`) в поисках самого тихого 120-мс провала;
/// - Если `valley_rms < 0.35 * median_rms`, режем точно по центру этой паузы;
/// - Если речь идёт без пауз, расширяем окно до `7.0 с` и режем по самому тихому участку хвоста.
fn find_adaptive_cut(samples: &[f32]) -> Option<usize> {
    let window = samples.len().min(LIVE_MAX_WINDOW_SAMPLES);
    if window < LIVE_TARGET_WINDOW_SAMPLES {
        return None;
    }
    let slice = &samples[..window];

    // Медианный RMS по 120-мс фреймам накопленного окна (не больше 7.0 с)
    let mut frame_energies: Vec<f32> = slice
        .as_chunks::<LIVE_VALLEY_FRAME_SAMPLES>()
        .0
        .iter()
        .map(|frame| frame_rms(frame))
        .collect();
    if frame_energies.is_empty() {
        return None;
    }
    frame_energies.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median_rms = frame_energies[frame_energies.len() / 2];

    // Сканируем хвостовые 1.5 с с шагом 30 мс, удерживая точку разреза >= 3.5 с
    let half_frame = LIVE_VALLEY_FRAME_SAMPLES / 2;
    let min_cut = LIVE_MIN_WINDOW_SAMPLES.max(window.saturating_sub(LIVE_SEARCH_TAIL_SAMPLES));
    let start_pos = min_cut.saturating_sub(half_frame);
    let max_pos = window.saturating_sub(LIVE_VALLEY_FRAME_SAMPLES);

    let mut best: Option<(f32, usize)> = None;
    let mut pos = start_pos;
    while pos <= max_pos {
        let mid = pos + half_frame;
        if mid >= LIVE_MIN_WINDOW_SAMPLES {
            let rms = frame_rms(&slice[pos..pos + LIVE_VALLEY_FRAME_SAMPLES]);
            if best.is_none_or(|(best_rms, _)| rms < best_rms) {
                best = Some((rms, mid));
            }
        }
        pos += LIVE_VALLEY_STEP_SAMPLES;
    }

    // Если в буфере полная тишина — режем сразу по цели/концу, не копя до 7 с
    if median_rms < 1e-4 {
        return Some(best.map(|(_, cut)| cut).unwrap_or(window));
    }

    if let Some((valley_rms, cut)) = best {
        if valley_rms < LIVE_VALLEY_RATIO * median_rms {
            return Some(cut);
        }
    }

    if window >= LIVE_MAX_WINDOW_SAMPLES {
        return Some(
            best.map(|(_, cut)| cut)
                .unwrap_or(LIVE_MAX_WINDOW_SAMPLES),
        );
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_cut_prefers_natural_pause_and_waits_when_continuous() {
        // 1. Буфер 4.5 с с естественной паузой на отметке 3.9 с -> должен отрезать около 3.9 с
        let mut with_pause = vec![0.3f32; LIVE_TARGET_WINDOW_SAMPLES];
        let pause_center = (LIVE_SAMPLE_RATE as f64 * 3.9) as usize;
        for s in &mut with_pause[pause_center - 1600..pause_center + 1600] {
            *s = 0.01;
        }
        let cut = find_adaptive_cut(&with_pause).expect("expected cut on natural pause");
        assert!(
            cut >= LIVE_MIN_WINDOW_SAMPLES
                && (cut as isize - pause_center as isize).abs() < 1600,
            "cut {cut} should align near pause center {pause_center}"
        );

        // 2. Непрерывная речь 4.5 с без пауз -> ждём (None) до 7.0 с
        let continuous = vec![0.3f32; LIVE_TARGET_WINDOW_SAMPLES];
        assert!(find_adaptive_cut(&continuous).is_none());

        // 3. Непрерывная речь 7.0 с -> принудительно режем по самой тихой точке хвоста
        let max_continuous = vec![0.3f32; LIVE_MAX_WINDOW_SAMPLES];
        let cut_max = find_adaptive_cut(&max_continuous).expect("expected cut at max window");
        assert!((LIVE_MIN_WINDOW_SAMPLES..=LIVE_MAX_WINDOW_SAMPLES).contains(&cut_max));
    }
}
