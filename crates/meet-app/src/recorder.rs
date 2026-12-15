//! Управление живой записью встреч и детектором звонков в настольном приложении Meet 1.0.

use crate::jobs::JobManager;
use meet_audio::{
    CallWatcherRunner, FinishedRecording, RecordingConfig, RecordingSession, RecordingSnapshot,
    WatcherAction, WatcherConfig, WatcherSnapshot,
};
use meet_core::{AppPaths, Settings};
use meet_store::Store;
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use tracing::{info, warn};

pub struct RecorderManager {
    paths: AppPaths,
    settings: Arc<RwLock<Settings>>,
    store: Arc<Store>,
    jobs: JobManager,
    app: Arc<Mutex<Option<AppHandle>>>,
    session: Arc<Mutex<Option<RecordingSession>>>,
    watcher: Arc<Mutex<Option<CallWatcherRunner>>>,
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
        });

        // Запускаем фоновый поток телеметрии уровней (~10 Гц, только пока идёт запись)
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
        self.session
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false)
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
        let mut guard = self.session.lock().map_err(|_| "Mutex poisoned".to_string())?;
        if guard.is_some() {
            return Err("Запись уже идёт".into());
        }

        let cfg = {
            let s = self.settings.read().unwrap();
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
            }
        };

        let session = RecordingSession::start(cfg).map_err(|e| e.to_string())?;
        let snap = session.snapshot();
        *guard = Some(session);
        drop(guard);

        self.emit_event("recording:state", &snap);
        self.update_tray_tooltip(true);
        Ok(snap)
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
        let session = {
            let mut guard = self.session.lock().map_err(|_| "Mutex poisoned".to_string())?;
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
