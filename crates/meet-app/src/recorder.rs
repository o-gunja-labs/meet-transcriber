//! Управление живой записью встреч, живой расшифровкой (из PCM ring-buffer),
//! живым чатом HUD и детектором звонков в настольном приложении Meet 1.0.

use crate::jobs::JobManager;
use meet_audio::{
    CallWatcherRunner, FinishedRecording, RecordingConfig, RecordingSession, RecordingSnapshot,
    WatcherAction, WatcherConfig, WatcherSnapshot, LIVE_SAMPLE_RATE,
};
use meet_core::{AppPaths, ChatEntry, Settings};
use meet_llm::{ask_live_assistant as llm_ask_live, clear_chat, load_chat, LlmConfig};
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
}

impl RecorderManager {
    pub fn new(
        paths: AppPaths,
        settings: Arc<RwLock<Settings>>,
        store: Arc<Store>,
        jobs: JobManager,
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
        });

        // Фоновый поток телеметрии уровней (~10 Гц, только пока идёт запись)
        let weak = Arc::downgrade(&mgr);
        thread::spawn(move || loop {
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
                    if let Err(e) = this.start_recording_inner(title, false, true, Some(app)) {
                        warn!(error = %e, "Автозапись не смогла стартовать");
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
                    let min_s = this.settings.read().unwrap().auto_record.min_call_seconds;
                    let elapsed = this.snapshot().elapsed_s;
                    let discard = elapsed < min_s;
                    info!(reason = %reason, elapsed_s = elapsed, discard, "Автозапись: звонок завершён");
                    let _ = this.stop_recording(discard);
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

    pub fn ask_live_assistant(&self, message: String) -> Result<ChatEntry, String> {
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

        let (user_entry, assistant_entry) = llm_ask_live(
            folder.as_deref(),
            &lines,
            &cfg,
            &profile,
            &autonomy,
            &kb_exclude,
            &message,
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

        let (cfg, models_dir, preset, language, owner_name) = {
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
                s.asr.preset.clone(),
                s.asr.language.clone(),
                s.asr.owner_name.clone(),
            )
        };

        let session = RecordingSession::start(cfg).map_err(|e| e.to_string())?;
        let pcm_tap = session.pcm_tap();
        let snap = session.snapshot();
        *guard = Some(session);
        drop(guard);

        // Очищаем живые реплики и чат прошлой сессии и запускаем фоновую живую расшифровку
        if let Ok(mut g) = self.live_segments.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.live_chat_mem.lock() {
            g.clear();
        }
        self.spawn_live_asr(pcm_tap, models_dir, preset, language, owner_name);

        self.emit_event("recording:state", &snap);
        self.emit_event("live:reset", &true);
        self.update_tray_tooltip(true);
        Ok(snap)
    }

    fn spawn_live_asr(
        &self,
        pcm_tap: Arc<meet_audio::PcmTap>,
        models_dir: PathBuf,
        preset: String,
        language: String,
        owner_name: String,
    ) {
        let stop = Arc::new(AtomicBool::new(false));
        if let Ok(mut slot) = self.live_stop.lock() {
            if let Some(prev) = slot.replace(Arc::clone(&stop)) {
                prev.store(true, Ordering::SeqCst);
            }
        }
        let segments_slot = Arc::clone(&self.live_segments);
        let app_slot = Arc::clone(&self.app);
        let hotwords_path = self.paths.data_dir.join("hotwords.txt");

        thread::spawn(move || {
            let Ok(mut engine) = AsrEngine::load(&models_dir, &preset, &language) else {
                info!("Живая расшифровка пропущена: базовые модели ONNX ещё не скачаны");
                return;
            };
            let hotwords = std::fs::read_to_string(&hotwords_path)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());

            let mut sys_cursor = 0u64;
            let mut mic_cursor = 0u64;

            while !stop.load(Ordering::Relaxed) {
                for _ in 0..40 {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    thread::sleep(Duration::from_millis(100));
                }

                let (sys_chunk, next_sys) = pcm_tap.sys.read_since(sys_cursor);
                let sys_offset = sys_cursor as f64 / LIVE_SAMPLE_RATE as f64;
                sys_cursor = next_sys;

                let (mic_chunk, next_mic) = pcm_tap.mic.read_since(mic_cursor);
                let mic_offset = mic_cursor as f64 / LIVE_SAMPLE_RATE as f64;
                mic_cursor = next_mic;

                let mut fresh = Vec::new();
                for raw in engine.transcribe_live_chunk(
                    &sys_chunk,
                    sys_offset,
                    "sys",
                    hotwords.as_deref(),
                ) {
                    fresh.push(LiveSegment {
                        id: Uuid::new_v4().simple().to_string(),
                        start: raw.start,
                        end: raw.end,
                        speaker: "Собеседники".into(),
                        text: raw.text,
                        track: "sys".into(),
                    });
                }
                for raw in engine.transcribe_live_chunk(
                    &mic_chunk,
                    mic_offset,
                    "mic",
                    hotwords.as_deref(),
                ) {
                    fresh.push(LiveSegment {
                        id: Uuid::new_v4().simple().to_string(),
                        start: raw.start,
                        end: raw.end,
                        speaker: owner_name.clone(),
                        text: raw.text,
                        track: "mic".into(),
                    });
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

    pub fn stop_recording(&self, discard: bool) -> Result<FinishedRecording, String> {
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
        self.update_tray_tooltip(false);

        if !finished.discarded {
            if let Err(e) = self.store.reindex_id(&finished.id) {
                warn!(id = %finished.id, error = %e, "Не удалось проиндексировать новую запись");
            }
            self.emit_event("library:updated", &finished.id);

            let settings = self.settings.read().unwrap().clone();
            if settings.asr.auto_transcribe {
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

    fn update_tray_tooltip(&self, recording: bool) {
        if let Ok(g) = self.app.lock() {
            if let Some(ref app) = *g {
                if let Some(tray) = app.tray_by_id("main-tray") {
                    let tip = if recording {
                        "Meet — идёт запись"
                    } else {
                        "Meet"
                    };
                    let _ = tray.set_tooltip(Some(tip));
                }
            }
        }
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
