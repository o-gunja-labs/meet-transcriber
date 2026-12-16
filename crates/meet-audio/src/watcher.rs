//! Нативный детектор звонков (Zoom, Teams, Dion, Телемост, браузеры) с грейс-периодом.
//! Чистая стейт-машина (`CallWatcher`) полностью отделена от системных источников сигналов.

#[cfg(target_os = "macos")]
use crate::audiotap::{self, MacMicUsersSnapshot};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
#[cfg(target_os = "macos")]
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const BROWSER_MIN_MIC_S: f64 = 15.0;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallSignal {
    pub app: String,
    pub mic_active: bool,
    pub render_active: bool,
    pub is_browser: bool,
    pub window_title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum WatcherAction {
    None,
    Start { app: String, title: Option<String> },
    Stop { reason: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatcherConfig {
    pub enabled: bool,
    pub grace_s: f64,
    pub processes: Vec<String>,
    pub browsers: Vec<String>,
    pub browser_require_site: bool,
    pub call_sites: Vec<String>,
}

impl Default for WatcherConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            grace_s: 600.0,
            processes: vec![
                "zoom.us".into(),
                "Zoom.exe".into(),
                "MSTeams".into(),
                "Microsoft Teams".into(),
                "ms-teams.exe".into(),
                "Yandex Telemost".into(),
                "Telemost".into(),
                "Dion".into(),
                "dion.exe".into(),
            ],
            browsers: vec![
                "Google Chrome".into(),
                "chrome.exe".into(),
                "Microsoft Edge".into(),
                "msedge.exe".into(),
                "Firefox".into(),
                "Yandex".into(),
                "Brave Browser".into(),
                "Arc".into(),
                "Safari".into(),
            ],
            browser_require_site: true,
            call_sites: vec![
                "Google Meet".into(),
                "Meet –".into(),
                "Телемост".into(),
                "Zoom".into(),
                "Dion".into(),
                "Jitsi".into(),
            ],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WatcherSnapshot {
    pub enabled: bool,
    pub in_call: bool,
    pub active_app: Option<String>,
    pub grace_remaining_s: Option<f64>,
    pub supported: bool,
}

/// Чистая детерминированная стейт-машина детектора звонков.
pub struct CallWatcher {
    cfg: WatcherConfig,
    in_call: bool,
    active_app: Option<String>,
    grace_since: Option<f64>,
    browser_mic_since: HashMap<String, f64>,
}

impl CallWatcher {
    pub fn new(cfg: WatcherConfig) -> Self {
        Self {
            cfg,
            in_call: false,
            active_app: None,
            grace_since: None,
            browser_mic_since: HashMap::new(),
        }
    }

    pub fn update_config(&mut self, cfg: WatcherConfig) {
        self.cfg = cfg;
        if !self.cfg.enabled {
            self.in_call = false;
            self.active_app = None;
            self.grace_since = None;
            self.browser_mic_since.clear();
        }
    }

    pub fn snapshot(&self, now_s: f64, supported: bool) -> WatcherSnapshot {
        let grace_remaining_s = self
            .grace_since
            .map(|since| (self.cfg.grace_s - (now_s - since)).max(0.0));
        WatcherSnapshot {
            enabled: self.cfg.enabled,
            in_call: self.in_call,
            active_app: self.active_app.clone(),
            grace_remaining_s,
            supported,
        }
    }

    /// Обработать снимок активных программ в момент `now_s`.
    pub fn step(&mut self, now_s: f64, signals: &[CallSignal]) -> WatcherAction {
        if !self.cfg.enabled {
            return WatcherAction::None;
        }

        // 1. Сначала ищем явный конференц-клиент (микрофон ИЛИ воспроизведение)
        let mut active_call: Option<(String, Option<String>)> = None;
        for sig in signals {
            if !sig.is_browser && (sig.mic_active || sig.render_active) {
                active_call = Some((sig.app.clone(), sig.window_title.clone()));
                break;
            }
        }

        // 2. Браузеры: начинать звонок может только микрофон >= 15 с подряд,
        // а удерживать уже начатый звонок — микрофон ИЛИ воспроизведение.
        let mut seen_browsers = Vec::new();
        if active_call.is_none() {
            for sig in signals.iter().filter(|s| s.is_browser) {
                seen_browsers.push(sig.app.clone());
                let is_current = self.in_call
                    && self
                        .active_app
                        .as_deref()
                        .is_some_and(|a| a.eq_ignore_ascii_case(&sig.app));
                if is_current && (sig.mic_active || sig.render_active) {
                    active_call = Some((sig.app.clone(), sig.window_title.clone()));
                    break;
                }
                if sig.mic_active {
                    let site_ok = !self.cfg.browser_require_site
                        || sig.window_title.as_deref().is_some_and(|t| {
                            let tl = t.to_lowercase();
                            self.cfg
                                .call_sites
                                .iter()
                                .any(|site| tl.contains(&site.to_lowercase()))
                        });
                    if site_ok {
                        let first = *self.browser_mic_since.entry(sig.app.clone()).or_insert(now_s);
                        if now_s - first >= BROWSER_MIN_MIC_S {
                            active_call = Some((sig.app.clone(), sig.window_title.clone()));
                            break;
                        }
                    } else {
                        self.browser_mic_since.remove(&sig.app);
                    }
                } else {
                    self.browser_mic_since.remove(&sig.app);
                }
            }
        }
        self.browser_mic_since
            .retain(|k, _| seen_browsers.iter().any(|s| s == k));

        match active_call {
            Some((app, title)) => {
                self.grace_since = None;
                if !self.in_call {
                    self.in_call = true;
                    self.active_app = Some(app.clone());
                    WatcherAction::Start { app, title }
                } else {
                    self.active_app = Some(app);
                    WatcherAction::None
                }
            }
            None => {
                if !self.in_call {
                    return WatcherAction::None;
                }
                let since = *self.grace_since.get_or_insert(now_s);
                if now_s - since >= self.cfg.grace_s {
                    let prev = self.active_app.take().unwrap_or_default();
                    self.in_call = false;
                    self.grace_since = None;
                    WatcherAction::Stop {
                        reason: format!("Звонок в {prev} завершился"),
                    }
                } else {
                    WatcherAction::None
                }
            }
        }
    }
}

/// Нормализация имён процессов (сравнение Windows `.exe` и macOS-имён).
pub fn matches_process_list(proc_name: &str, patterns: &[String]) -> bool {
    let p = proc_name.trim().to_lowercase();
    if p.is_empty() {
        return false;
    }
    patterns.iter().any(|pat| {
        let raw = pat.trim().to_lowercase();
        let stem = raw.strip_suffix(".exe").unwrap_or(&raw);
        !stem.is_empty()
            && (p == raw || p == stem || p.starts_with(&format!("{stem} ")))
    })
}

/// Фоновый наблюдатель, слушающий ОС (на macOS — `meet-audiotap --watch-mic-users`)
/// и вызывающий колбэк при `Start` / `Stop`.
pub struct CallWatcherRunner {
    stop: Arc<AtomicBool>,
    watcher: Arc<Mutex<CallWatcher>>,
    started: Instant,
    supported: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl CallWatcherRunner {
    pub fn start<F>(cfg: WatcherConfig, mut on_action: F) -> Self
    where
        F: FnMut(WatcherAction, WatcherSnapshot) + Send + 'static,
    {
        let stop = Arc::new(AtomicBool::new(false));
        let watcher = Arc::new(Mutex::new(CallWatcher::new(cfg)));
        let supported = Arc::new(AtomicBool::new(cfg!(any(
            target_os = "macos",
            target_os = "windows"
        ))));
        let started = Instant::now();

        let stop_bg = Arc::clone(&stop);
        let watcher_bg = Arc::clone(&watcher);
        let supp_bg = Arc::clone(&supported);

        let handle = thread::spawn(move || {
            #[cfg(target_os = "macos")]
            run_macos_watcher(stop_bg, watcher_bg, supp_bg, started, &mut on_action);

            #[cfg(not(target_os = "macos"))]
            {
                let _ = (watcher_bg, supp_bg, started);
                while !stop_bg.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_secs(2));
                }
                let _ = &mut on_action;
            }
        });

        Self {
            stop,
            watcher,
            started,
            supported,
            handle: Some(handle),
        }
    }

    pub fn update_config(&self, cfg: WatcherConfig) {
        if let Ok(mut w) = self.watcher.lock() {
            w.update_config(cfg);
        }
    }

    pub fn snapshot(&self) -> WatcherSnapshot {
        let now_s = self.started.elapsed().as_secs_f64();
        let supp = self.supported.load(Ordering::Relaxed);
        self.watcher
            .lock()
            .map(|w| w.snapshot(now_s, supp))
            .unwrap_or_default()
    }
}

impl Drop for CallWatcherRunner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[cfg(target_os = "macos")]
fn run_macos_watcher<F>(
    stop: Arc<AtomicBool>,
    watcher: Arc<Mutex<CallWatcher>>,
    supported: Arc<AtomicBool>,
    started: Instant,
    on_action: &mut F,
) where
    F: FnMut(WatcherAction, WatcherSnapshot),
{
    while !stop.load(Ordering::Relaxed) {
        let enabled = watcher.lock().map(|w| w.cfg.enabled).unwrap_or(false);
        if !enabled {
            thread::sleep(Duration::from_secs(1));
            continue;
        }
        let Ok(mut child) = audiotap::spawn_watch_mic_users() else {
            supported.store(false, Ordering::Relaxed);
            thread::sleep(Duration::from_secs(5));
            continue;
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            thread::sleep(Duration::from_secs(3));
            continue;
        };
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let Ok(line) = line else {
                break;
            };
            let Ok(snap) = serde_json::from_str::<MacMicUsersSnapshot>(line.trim()) else {
                continue;
            };
            supported.store(snap.supported, Ordering::Relaxed);
            if !snap.supported {
                break;
            }
            let now_s = started.elapsed().as_secs_f64();
            let (action, ws) = {
                let Ok(mut w) = watcher.lock() else {
                    continue;
                };
                let signals: Vec<CallSignal> = snap
                    .processes
                    .iter()
                    .filter_map(|p| {
                        let is_app = matches_process_list(&p.name, &w.cfg.processes);
                        let is_br = !is_app && matches_process_list(&p.name, &w.cfg.browsers);
                        if !is_app && !is_br {
                            return None;
                        }
                        Some(CallSignal {
                            app: p.name.clone(),
                            mic_active: p.running_input,
                            render_active: p.running_output,
                            is_browser: is_br,
                            window_title: None,
                        })
                    })
                    .collect();
                let act = w.step(now_s, &signals);
                let st = w.snapshot(now_s, true);
                (act, st)
            };
            if action != WatcherAction::None {
                on_action(action, ws);
            }
        }
        drop(child.stdin.take());
        let _ = child.kill();
        let _ = child.wait();
        if !stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_secs(2));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_immediately_for_call_app_and_respects_grace_period() {
        let mut w = CallWatcher::new(WatcherConfig {
            enabled: true,
            grace_s: 60.0,
            ..Default::default()
        });

        let zoom = CallSignal {
            app: "zoom.us".into(),
            mic_active: true,
            render_active: false,
            is_browser: false,
            window_title: None,
        };
        assert_eq!(
            w.step(10.0, std::slice::from_ref(&zoom)),
            WatcherAction::Start {
                app: "zoom.us".into(),
                title: None
            }
        );

        // Мьют микрофона, но собеседников слышно (render_active) — звонок продолжается
        let zoom_muted = CallSignal {
            mic_active: false,
            render_active: true,
            ..zoom.clone()
        };
        assert_eq!(w.step(20.0, &[zoom_muted]), WatcherAction::None);

        // Вышел из звонка — держим грейс 60 с
        assert_eq!(w.step(30.0, &[]), WatcherAction::None);
        assert_eq!(w.step(89.0, &[]), WatcherAction::None);
        assert!(matches!(w.step(90.0, &[]), WatcherAction::Stop { .. }));
    }

    #[test]
    fn browser_requires_15s_continuous_mic_and_site_match() {
        let mut w = CallWatcher::new(WatcherConfig {
            enabled: true,
            grace_s: 30.0,
            browser_require_site: true,
            ..Default::default()
        });

        let chrome_yt = CallSignal {
            app: "Google Chrome".into(),
            mic_active: true,
            render_active: true,
            is_browser: true,
            window_title: Some("YouTube — Music".into()),
        };
        assert_eq!(w.step(0.0, std::slice::from_ref(&chrome_yt)), WatcherAction::None);
        assert_eq!(w.step(20.0, &[chrome_yt]), WatcherAction::None);

        let chrome_meet = CallSignal {
            app: "Google Chrome".into(),
            mic_active: true,
            render_active: false,
            is_browser: true,
            window_title: Some("Google Meet — Планёрка".into()),
        };
        assert_eq!(w.step(100.0, std::slice::from_ref(&chrome_meet)), WatcherAction::None);
        assert_eq!(w.step(110.0, std::slice::from_ref(&chrome_meet)), WatcherAction::None);
        assert_eq!(
            w.step(115.0, &[chrome_meet]),
            WatcherAction::Start {
                app: "Google Chrome".into(),
                title: Some("Google Meet — Планёрка".into())
            }
        );
    }
}
