//! Нативный детектор звонков (Zoom, Teams, Dion, Телемост, браузеры) с грейс-периодом.
//! Чистая стейт-машина (`CallWatcher`) полностью отделена от системных источников сигналов.

#[cfg(target_os = "macos")]
use crate::audiotap::{self, MacAudioProcess, MacMicUsersSnapshot};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
#[cfg(target_os = "macos")]
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "macos")]
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const BROWSER_MIN_MIC_S: f64 = 15.0;
const MANUAL_STOP_IDLE_S: f64 = 5.0;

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
            browser_require_site: false,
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
    suppressed_until_idle: bool,
    suppress_idle_since: Option<f64>,
    browser_mic_since: HashMap<String, f64>,
}

impl CallWatcher {
    pub fn new(cfg: WatcherConfig) -> Self {
        Self {
            cfg,
            in_call: false,
            active_app: None,
            grace_since: None,
            suppressed_until_idle: false,
            suppress_idle_since: None,
            browser_mic_since: HashMap::new(),
        }
    }

    pub fn update_config(&mut self, cfg: WatcherConfig) {
        self.cfg = cfg;
        if !self.cfg.enabled {
            self.in_call = false;
            self.active_app = None;
            self.grace_since = None;
            self.suppressed_until_idle = false;
            self.suppress_idle_since = None;
            self.browser_mic_since.clear();
        }
    }

    /// Пользователь остановил запись вручную (или она остановилась не по детектору).
    /// Если сигнал от приложения уже пропал (шёл 10-минутный грейс), сбрасываем `in_call` сразу.
    /// Если сигнал ещё идёт (запись остановили посреди звонка), не перезапускаем текущий звонок,
    /// пока сигнал не пропадёт на `MANUAL_STOP_IDLE_S`, после чего сбрасываем без грейса.
    pub fn notify_manual_stop(&mut self) {
        if !self.in_call {
            self.suppressed_until_idle = false;
            self.suppress_idle_since = None;
            return;
        }
        if self.grace_since.is_some() {
            self.in_call = false;
            self.active_app = None;
            self.grace_since = None;
            self.suppressed_until_idle = false;
            self.suppress_idle_since = None;
            self.browser_mic_since.clear();
        } else {
            self.suppressed_until_idle = true;
            self.suppress_idle_since = None;
            self.grace_since = None;
        }
    }

    /// Нужен ли периодический 1-секундный тик таймера (грейс, порог браузера или ожидание тишины
    /// после ручной остановки). Когда `false` — поток вотчера может спать до реального события ОС.
    pub fn needs_timer_tick(&self) -> bool {
        self.in_call || !self.browser_mic_since.is_empty() || self.suppressed_until_idle
    }

    pub fn snapshot(&self, now_s: f64, supported: bool) -> WatcherSnapshot {
        if self.suppressed_until_idle {
            return WatcherSnapshot {
                enabled: self.cfg.enabled,
                in_call: false,
                active_app: None,
                grace_remaining_s: None,
                supported,
            };
        }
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
                if self.suppressed_until_idle {
                    self.suppress_idle_since = None;
                    return WatcherAction::None;
                }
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
                if self.suppressed_until_idle {
                    let since = *self.suppress_idle_since.get_or_insert(now_s);
                    if now_s - since >= MANUAL_STOP_IDLE_S {
                        self.in_call = false;
                        self.active_app = None;
                        self.grace_since = None;
                        self.suppressed_until_idle = false;
                        self.suppress_idle_since = None;
                        self.browser_mic_since.clear();
                    }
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

/// Кросс-платформенные алиасы имён процессов (если в настройках перенесён Windows `config.json`
/// с `Zoom.exe` / `ms-teams.exe` / `chrome.exe` на macOS или наоборот).
fn cross_platform_aliases(pat_lower: &str) -> &'static [&'static str] {
    match pat_lower {
        "zoom.exe" | "zoom.us" => &["zoom.us", "zoom.exe"],
        "ms-teams.exe" | "teams.exe" | "msteams" | "microsoft teams" => {
            &["msteams", "microsoft teams", "ms-teams.exe", "teams.exe"]
        }
        "yandextelemost.exe" | "telemost.exe" | "yandex telemost" | "telemost" => &[
            "yandex telemost",
            "telemost",
            "яндекс телемост",
            "yandextelemost.exe",
            "telemost.exe",
        ],
        "dion.exe" | "dion" => &["dion", "dion.exe"],
        "chrome.exe" | "google chrome" => &["google chrome", "chrome.exe"],
        "msedge.exe" | "microsoft edge" => &["microsoft edge", "msedge.exe"],
        "firefox.exe" | "firefox" => &["firefox", "firefox.exe"],
        "browser.exe" | "yandex" => &["yandex", "browser.exe"],
        "brave.exe" | "brave browser" => &["brave browser", "brave.exe"],
        _ => &[],
    }
}

/// Нормализация имён процессов (сравнение Windows `.exe`, macOS-имён и Helper-процессов).
pub fn matches_process_list(proc_name: &str, patterns: &[String]) -> bool {
    let p = proc_name.trim().to_lowercase();
    if p.is_empty() {
        return false;
    }
    let p_stem = p.strip_suffix(".exe").unwrap_or(&p);
    let matches_one = |cand: &str| {
        let stem = cand.strip_suffix(".exe").unwrap_or(cand);
        !stem.is_empty()
            && (p == cand || p == stem || p_stem == stem || p.starts_with(&format!("{stem} ")))
    };

    patterns.iter().any(|pat| {
        let raw = pat.trim().to_lowercase();
        if raw.is_empty() {
            return false;
        }
        if matches_one(&raw) {
            return true;
        }
        cross_platform_aliases(&raw)
            .iter()
            .any(|&alias| matches_one(alias))
    })
}

/// Определить по паре FILETIME-меток Windows ConsentStore, занят ли микрофон:
/// занят = `Stop == 0` или `Start > Stop` (как в 0.6.8).
pub fn consent_busy_from_times(start: Option<u64>, stop: Option<u64>) -> Option<bool> {
    let (s, e) = (start?, stop?);
    if s == 0 {
        return Some(false);
    }
    Some(e == 0 || s > e)
}

/// Извлечь имя исполняемого файла из ключа Windows ConsentStore
/// (`C:#Program Files#Zoom#bin#Zoom.exe` -> `Zoom.exe`).
pub fn extract_exe_from_consent_key(subkey: &str) -> Option<&str> {
    let trimmed = subkey.trim();
    if trimmed.is_empty() {
        return None;
    }
    let tail = trimmed.rsplit('#').next().unwrap_or(trimmed).trim();
    if tail.is_empty() {
        None
    } else {
        Some(tail)
    }
}

/// Запись из Windows `ConsentStore\microphone\NonPackaged`: `(subkey, LastUsedTimeStart, LastUsedTimeStop)`.
pub type ConsentEntry = (String, Option<u64>, Option<u64>);

/// Преобразовать записи Windows `ConsentStore\microphone\NonPackaged` в сигналы детектора звонков.
/// Если передан `running_procs`, отфильтровывает «зависшие» метки реестра от уже мёртвых процессов.
pub fn parse_windows_consent_entries(
    entries: &[ConsentEntry],
    running_procs: Option<&HashSet<String>>,
    processes: &[String],
    browsers: &[String],
) -> Vec<CallSignal> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for (subkey, start, stop) in entries {
        if consent_busy_from_times(*start, *stop) != Some(true) {
            continue;
        }
        let Some(exe) = extract_exe_from_consent_key(subkey) else {
            continue;
        };
        let exe_lower = exe.to_lowercase();
        if let Some(alive) = running_procs {
            if !alive.contains(&exe_lower) {
                continue;
            }
        }
        let is_app = matches_process_list(exe, processes);
        let is_br = !is_app && matches_process_list(exe, browsers);
        if !is_app && !is_br {
            continue;
        }
        if seen.insert(exe_lower) {
            out.push(CallSignal {
                app: exe.to_string(),
                mic_active: true,
                render_active: false,
                is_browser: is_br,
                window_title: None,
            });
        }
    }
    out
}

/// Объединить сигналы Windows из нативного WASAPI (`eCapture` + `eRender`),
/// реестра `ConsentStore` (опциональный fallback) и заголовков видимых окон браузеров.
/// Работает даже на Windows 11 24H2/26H2 (KB5132061+), где реестр `ConsentStore`
/// перестал обновлять `LastUsedTimeStart`/`Stop`.
pub fn merge_windows_signals(
    wasapi_capture: &HashSet<String>,
    wasapi_render: &HashSet<String>,
    consent_signals: &[CallSignal],
    browser_titles: &HashMap<String, Vec<String>>,
    processes: &[String],
    browsers: &[String],
    call_sites: &[String],
) -> Vec<CallSignal> {
    let mut by_key: HashMap<String, CallSignal> = HashMap::new();

    let mut upsert = |exe: &str, mic: bool, render: bool| {
        let is_app = matches_process_list(exe, processes);
        let is_br = !is_app && matches_process_list(exe, browsers);
        if !is_app && !is_br {
            return;
        }
        let key = exe.to_lowercase();
        let entry = by_key.entry(key).or_insert_with(|| CallSignal {
            app: exe.to_string(),
            mic_active: false,
            render_active: false,
            is_browser: is_br,
            window_title: None,
        });
        entry.mic_active |= mic;
        entry.render_active |= render;
    };

    for exe in wasapi_capture {
        upsert(exe, true, false);
    }
    for exe in wasapi_render {
        upsert(exe, false, true);
    }
    for sig in consent_signals {
        upsert(&sig.app, sig.mic_active, sig.render_active);
    }

    for (key, sig) in &mut by_key {
        if sig.is_browser {
            if let Some(titles) = browser_titles.get(key) {
                let matched = titles.iter().find(|t| {
                    let tl = t.to_lowercase();
                    call_sites
                        .iter()
                        .any(|site| tl.contains(&site.to_lowercase()))
                });
                sig.window_title = matched
                    .or_else(|| titles.first())
                    .map(|t| t.chars().take(80).collect());
            }
        }
    }

    let mut out: Vec<CallSignal> = by_key.into_values().collect();
    out.sort_by_key(|a| a.app.to_lowercase());
    out
}

#[cfg(target_os = "macos")]
enum WatcherMsg {
    Snapshot(MacMicUsersSnapshot),
    Wake,
}

#[cfg(target_os = "macos")]
type MacWakeTx = Arc<Mutex<Option<mpsc::Sender<WatcherMsg>>>>;

/// Фоновый наблюдатель, слушающий ОС (на macOS — `meet-audiotap --watch-mic-users`)
/// и вызывающий колбэк при `Start` / `Stop`.
pub struct CallWatcherRunner {
    stop: Arc<AtomicBool>,
    watcher: Arc<Mutex<CallWatcher>>,
    wake: Arc<(Mutex<u64>, Condvar)>,
    #[cfg(target_os = "macos")]
    mac_wake_tx: MacWakeTx,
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
        let wake = Arc::new((Mutex::new(0u64), Condvar::new()));
        #[cfg(target_os = "macos")]
        let mac_wake_tx: MacWakeTx = Arc::new(Mutex::new(None));
        let supported = Arc::new(AtomicBool::new(cfg!(any(
            target_os = "macos",
            target_os = "windows"
        ))));
        let started = Instant::now();

        let stop_bg = Arc::clone(&stop);
        let watcher_bg = Arc::clone(&watcher);
        let wake_bg = Arc::clone(&wake);
        #[cfg(target_os = "macos")]
        let mac_wake_bg = Arc::clone(&mac_wake_tx);
        let supp_bg = Arc::clone(&supported);

        let handle = thread::spawn(move || {
            #[cfg(target_os = "macos")]
            run_macos_watcher(
                stop_bg,
                watcher_bg,
                wake_bg,
                mac_wake_bg,
                supp_bg,
                started,
                &mut on_action,
            );

            #[cfg(target_os = "windows")]
            run_windows_watcher(stop_bg, watcher_bg, wake_bg, supp_bg, started, &mut on_action);

            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                let _ = (watcher_bg, supp_bg, started);
                let (lock, cv) = &*wake_bg;
                while !stop_bg.load(Ordering::Relaxed) {
                    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                    if stop_bg.load(Ordering::Relaxed) {
                        break;
                    }
                    drop(cv.wait(guard));
                }
                let _ = &mut on_action;
            }
        });

        Self {
            stop,
            watcher,
            wake,
            #[cfg(target_os = "macos")]
            mac_wake_tx,
            started,
            supported,
            handle: Some(handle),
        }
    }

    fn signal_wake(&self) {
        let (lock, cv) = &*self.wake;
        if let Ok(mut g) = lock.lock() {
            *g = g.wrapping_add(1);
            cv.notify_all();
        }
        #[cfg(target_os = "macos")]
        if let Ok(g) = self.mac_wake_tx.lock() {
            if let Some(ref tx) = *g {
                let _ = tx.send(WatcherMsg::Wake);
            }
        }
    }

    pub fn update_config(&self, cfg: WatcherConfig) {
        if let Ok(mut w) = self.watcher.lock() {
            w.update_config(cfg);
        }
        self.signal_wake();
    }

    /// Уведомить детектор о ручной остановке записи (Issue #12).
    pub fn notify_manual_stop(&self) {
        if let Ok(mut w) = self.watcher.lock() {
            w.notify_manual_stop();
        }
        self.signal_wake();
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
        self.signal_wake();
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[cfg(target_os = "macos")]
fn mac_processes_to_signals(
    procs: &[MacAudioProcess],
    processes: &[String],
    browsers: &[String],
) -> Vec<CallSignal> {
    procs
        .iter()
        .filter_map(|p| {
            let is_app = matches_process_list(&p.name, processes);
            let is_br = !is_app && matches_process_list(&p.name, browsers);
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
        .collect()
}

fn wait_while_disabled(stop: &AtomicBool, wake: &(Mutex<u64>, Condvar), watcher: &Mutex<CallWatcher>) {
    let (lock, cv) = wake;
    while !stop.load(Ordering::Relaxed) {
        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let enabled = watcher.lock().map(|w| w.cfg.enabled).unwrap_or(false);
        if enabled || stop.load(Ordering::Relaxed) {
            return;
        }
        drop(cv.wait(guard));
    }
}

fn sleep_or_wake(stop: &AtomicBool, wake: &(Mutex<u64>, Condvar), dur: Duration) {
    let (lock, cv) = wake;
    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if stop.load(Ordering::Relaxed) {
        return;
    }
    drop(cv.wait_timeout(guard, dur));
}

#[cfg(target_os = "macos")]
fn run_macos_watcher<F>(
    stop: Arc<AtomicBool>,
    watcher: Arc<Mutex<CallWatcher>>,
    wake: Arc<(Mutex<u64>, Condvar)>,
    mac_wake_tx: MacWakeTx,
    supported: Arc<AtomicBool>,
    started: Instant,
    on_action: &mut F,
) where
    F: FnMut(WatcherAction, WatcherSnapshot),
{
    while !stop.load(Ordering::Relaxed) {
        let enabled = watcher.lock().map(|w| w.cfg.enabled).unwrap_or(false);
        if !enabled {
            wait_while_disabled(&stop, &wake, &watcher);
            continue;
        }
        let Ok(mut child) = audiotap::spawn_watch_mic_users() else {
            supported.store(false, Ordering::Relaxed);
            sleep_or_wake(&stop, &wake, Duration::from_secs(5));
            continue;
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            sleep_or_wake(&stop, &wake, Duration::from_secs(2));
            continue;
        };

        // Читаем stdout помощника в отдельном потоке. В простое (нет звонка, нет браузерного
        // таймера и нет ожидания тишины после ручной остановки) блокируемся на `rx.recv()`
        // без лишних пробуждений CPU; когда тик нужен — `rx.recv_timeout(1s)`.
        let (tx, rx) = mpsc::channel::<WatcherMsg>();
        if let Ok(mut slot) = mac_wake_tx.lock() {
            *slot = Some(tx.clone());
        }
        let reader_handle = thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else {
                    break;
                };
                if let Ok(snap) = serde_json::from_str::<MacMicUsersSnapshot>(line.trim()) {
                    if tx.send(WatcherMsg::Snapshot(snap)).is_err() {
                        break;
                    }
                }
            }
        });

        let mut last_procs: Vec<MacAudioProcess> = Vec::new();
        let mut child_alive = true;

        while !stop.load(Ordering::Relaxed) && child_alive {
            let (still_enabled, need_tick) = watcher
                .lock()
                .map(|w| (w.cfg.enabled, w.needs_timer_tick()))
                .unwrap_or((false, false));
            if !still_enabled {
                break;
            }
            let msg = if need_tick {
                match rx.recv_timeout(Duration::from_secs(1)) {
                    Ok(m) => Some(m),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        child_alive = false;
                        None
                    }
                }
            } else {
                match rx.recv() {
                    Ok(m) => Some(m),
                    Err(mpsc::RecvError) => {
                        child_alive = false;
                        None
                    }
                }
            };

            if let Some(WatcherMsg::Snapshot(snap)) = msg {
                supported.store(snap.supported, Ordering::Relaxed);
                if !snap.supported {
                    break;
                }
                last_procs = snap.processes;
            }

            if !child_alive || stop.load(Ordering::Relaxed) {
                break;
            }

            let now_s = started.elapsed().as_secs_f64();
            let (action, ws) = {
                let Ok(mut w) = watcher.lock() else {
                    continue;
                };
                let signals =
                    mac_processes_to_signals(&last_procs, &w.cfg.processes, &w.cfg.browsers);
                let act = w.step(now_s, &signals);
                let st = w.snapshot(now_s, true);
                (act, st)
            };
            if action != WatcherAction::None {
                on_action(action, ws);
            }
        }

        if let Ok(mut slot) = mac_wake_tx.lock() {
            *slot = None;
        }
        // Закрываем stdin и убиваем помощника, чтобы reader_handle немедленно завершился
        drop(child.stdin.take());
        let _ = child.kill();
        let _ = child.wait();
        let _ = reader_handle.join();

        if !stop.load(Ordering::Relaxed) {
            sleep_or_wake(&stop, &wake, Duration::from_secs(2));
        }
    }
}

#[cfg(target_os = "windows")]
const CONSENT_MIC_KEY: &str =
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone\NonPackaged";

#[cfg(target_os = "windows")]
fn read_windows_mic_consent() -> Option<Vec<ConsentEntry>> {
    use winreg::enums::HKEY_CURRENT_USER;
    use winreg::RegKey;

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let root = hkcu.open_subkey(CONSENT_MIC_KEY).ok()?;
    let mut entries = Vec::new();
    for name in root.enum_keys().flatten() {
        if let Ok(sub) = root.open_subkey(&name) {
            let start: Option<u64> = sub.get_value("LastUsedTimeStart").ok();
            let stop: Option<u64> = sub.get_value("LastUsedTimeStop").ok();
            entries.push((name, start, stop));
        }
    }
    Some(entries)
}

#[cfg(target_os = "windows")]
fn list_running_windows_processes() -> Option<HashSet<String>> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let out = std::process::Command::new("tasklist")
        .args(["/FO", "CSV", "/NH"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut names = HashSet::new();
    for line in text.lines() {
        if let Some(first_col) = line.split(',').next() {
            let exe = first_col.trim().trim_matches('"').to_lowercase();
            if !exe.is_empty() {
                names.insert(exe);
            }
        }
    }
    Some(names)
}

#[cfg(target_os = "windows")]
struct ComInitGuard {
    should_uninit: bool,
}

#[cfg(target_os = "windows")]
impl ComInitGuard {
    fn init_mta() -> Self {
        use windows::Win32::Foundation::{S_FALSE, S_OK};
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self {
            should_uninit: hr == S_OK || hr == S_FALSE,
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for ComInitGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

/// Получить имя exe-файла по PID процесса через нативный Win32 `QueryFullProcessImageNameW`
/// без запуска `tasklist.exe` (< 0.1 мс).
#[cfg(target_os = "windows")]
fn query_windows_process_exe(pid: u32) -> Option<String> {
    use windows::core::PWSTR;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    if pid == 0 {
        return None;
    }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()? };
    let mut buf = vec![0u16; 512];
    let mut len = buf.len() as u32;
    let ok = unsafe {
        QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len)
            .is_ok()
    };
    unsafe {
        let _ = CloseHandle(handle);
    }
    if !ok || len == 0 {
        return None;
    }
    let full = String::from_utf16_lossy(&buf[..len as usize]);
    full.rsplit(['\\', '/'])
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// Опросить ВСЕ активные WASAPI-устройства Windows (`eCapture` — микрофон и `eRender` — звук)
/// через нативный COM `IAudioSessionManager2`. Не зависит от реестра `ConsentStore`
/// (который перестал обновляться в Windows 11 26H2 / KB5132061).
#[cfg(target_os = "windows")]
fn probe_windows_audio_sessions() -> Option<(HashSet<String>, HashSet<String>)> {
    use windows::core::Interface;
    use windows::Win32::Foundation::S_OK;
    use windows::Win32::Media::Audio::{
        eCapture, eRender, AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2,
        IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()? };

    let mut pid_cache: HashMap<u32, Option<String>> = HashMap::new();
    let mut capture_procs = HashSet::new();
    let mut render_procs = HashSet::new();

    for flow in [eCapture, eRender] {
        let Ok(collection) = (unsafe { enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) })
        else {
            continue;
        };
        let count = unsafe { collection.GetCount().unwrap_or(0) };
        for i in 0..count {
            let Ok(device) = (unsafe { collection.Item(i) }) else {
                continue;
            };
            let Ok(mgr) = (unsafe { device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) })
            else {
                continue;
            };
            let Ok(sess_enum) = (unsafe { mgr.GetSessionEnumerator() }) else {
                continue;
            };
            let scount = unsafe { sess_enum.GetCount().unwrap_or(0) };
            for s in 0..scount {
                let Ok(ctl) = (unsafe { sess_enum.GetSession(s) }) else {
                    continue;
                };
                let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else {
                    continue;
                };
                if unsafe { ctl2.IsSystemSoundsSession() } == S_OK {
                    continue;
                }
                let Ok(state) = (unsafe { ctl2.GetState() }) else {
                    continue;
                };
                if state != AudioSessionStateActive {
                    continue;
                }
                let Ok(pid) = (unsafe { ctl2.GetProcessId() }) else {
                    continue;
                };
                if pid == 0 {
                    continue;
                }
                let exe_opt = pid_cache
                    .entry(pid)
                    .or_insert_with(|| query_windows_process_exe(pid));
                if let Some(ref exe) = exe_opt {
                    if flow == eCapture {
                        capture_procs.insert(exe.clone());
                    } else {
                        render_procs.insert(exe.clone());
                    }
                }
            }
        }
    }

    Some((capture_procs, render_procs))
}

/// Собрать заголовки видимых окон для указанных процессов-браузеров (`EnumWindows`).
/// Вызывается только когда какой-то браузер держит микрофон.
#[cfg(target_os = "windows")]
fn list_windows_browser_titles(
    active_browser_exes: &HashSet<String>,
) -> HashMap<String, Vec<String>> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    };

    struct Ctx<'a> {
        targets: &'a HashSet<String>,
        pid_cache: HashMap<u32, Option<String>>,
        out: HashMap<String, Vec<String>>,
    }

    unsafe extern "system" fn callback(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx<'_>);
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return BOOL(1);
        }
        let exe_lower = ctx
            .pid_cache
            .entry(pid)
            .or_insert_with(|| query_windows_process_exe(pid).map(|s| s.to_lowercase()));
        let Some(ref key) = exe_lower else {
            return BOOL(1);
        };
        if !ctx.targets.contains(key) {
            return BOOL(1);
        }
        let mut buf = [0u16; 256];
        let n = GetWindowTextW(hwnd, &mut buf);
        if n > 0 {
            let title = String::from_utf16_lossy(&buf[..n as usize]).trim().to_string();
            if !title.is_empty() {
                ctx.out.entry(key.clone()).or_default().push(title);
            }
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        targets: active_browser_exes,
        pid_cache: HashMap::new(),
        out: HashMap::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(callback), LPARAM(&mut ctx as *mut Ctx<'_> as isize));
    }
    ctx.out
}

#[cfg(target_os = "windows")]
fn run_windows_watcher<F>(
    stop: Arc<AtomicBool>,
    watcher: Arc<Mutex<CallWatcher>>,
    wake: Arc<(Mutex<u64>, Condvar)>,
    supported: Arc<AtomicBool>,
    started: Instant,
    on_action: &mut F,
) where
    F: FnMut(WatcherAction, WatcherSnapshot),
{
    let _com = ComInitGuard::init_mta();

    while !stop.load(Ordering::Relaxed) {
        let enabled = watcher.lock().map(|w| w.cfg.enabled).unwrap_or(false);
        if !enabled {
            wait_while_disabled(&stop, &wake, &watcher);
            continue;
        }

        // 1. Нативный WASAPI (eCapture + eRender по всем активным устройствам) — главный источник.
        let wasapi = probe_windows_audio_sessions();
        // 2. Реестр ConsentStore — дополнительный fallback (на случай драйверов без WASAPI capture).
        let consent_entries = read_windows_mic_consent();

        if wasapi.is_none() && consent_entries.is_none() {
            supported.store(false, Ordering::Relaxed);
            sleep_or_wake(&stop, &wake, Duration::from_secs(5));
            continue;
        }
        supported.store(true, Ordering::Relaxed);

        let (wasapi_capture, wasapi_render) = wasapi.unwrap_or_default();

        // Поднимаем `tasklist` только если реестр показывает busy-процесс, которого нет в WASAPI
        let consent_signals = if let Some(ref entries) = consent_entries {
            let any_unconfirmed_busy = entries.iter().any(|(subkey, s, e)| {
                if consent_busy_from_times(*s, *e) != Some(true) {
                    return false;
                }
                let Some(exe) = extract_exe_from_consent_key(subkey) else {
                    return false;
                };
                !wasapi_capture.iter().any(|p| p.eq_ignore_ascii_case(exe))
                    && !wasapi_render.iter().any(|p| p.eq_ignore_ascii_case(exe))
            });
            let running = if any_unconfirmed_busy {
                list_running_windows_processes()
            } else {
                None
            };
            let (procs, brs) = watcher
                .lock()
                .map(|w| (w.cfg.processes.clone(), w.cfg.browsers.clone()))
                .unwrap_or_default();
            parse_windows_consent_entries(entries, running.as_ref(), &procs, &brs)
        } else {
            Vec::new()
        };

        let now_s = started.elapsed().as_secs_f64();
        let (action, ws) = {
            let Ok(mut w) = watcher.lock() else {
                continue;
            };
            // Читаем заголовки окон браузеров только если какой-то браузер держит микрофон
            let active_browsers: HashSet<String> = wasapi_capture
                .iter()
                .map(|s| s.as_str())
                .chain(consent_signals.iter().filter(|s| s.mic_active).map(|s| s.app.as_str()))
                .filter(|exe| {
                    !matches_process_list(exe, &w.cfg.processes)
                        && matches_process_list(exe, &w.cfg.browsers)
                })
                .map(|s| s.to_lowercase())
                .collect();
            let browser_titles = if !active_browsers.is_empty() && !w.in_call {
                list_windows_browser_titles(&active_browsers)
            } else {
                HashMap::new()
            };

            let signals = merge_windows_signals(
                &wasapi_capture,
                &wasapi_render,
                &consent_signals,
                &browser_titles,
                &w.cfg.processes,
                &w.cfg.browsers,
                &w.cfg.call_sites,
            );
            let act = w.step(now_s, &signals);
            let st = w.snapshot(now_s, true);
            (act, st)
        };
        if action != WatcherAction::None {
            on_action(action, ws);
        }

        sleep_or_wake(&stop, &wake, Duration::from_secs(2));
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

    #[test]
    fn windows_consent_parser_detects_active_mic_and_skips_dead_processes() {
        assert_eq!(consent_busy_from_times(Some(100), Some(0)), Some(true));
        assert_eq!(consent_busy_from_times(Some(200), Some(150)), Some(true));
        assert_eq!(consent_busy_from_times(Some(100), Some(200)), Some(false));
        assert_eq!(consent_busy_from_times(Some(0), Some(0)), Some(false));
        assert_eq!(consent_busy_from_times(None, Some(0)), None);

        assert_eq!(
            extract_exe_from_consent_key(r"C:#Program Files#Zoom#bin#Zoom.exe"),
            Some("Zoom.exe")
        );
        assert_eq!(extract_exe_from_consent_key(""), None);

        let cfg = WatcherConfig {
            enabled: true,
            ..WatcherConfig::default()
        };
        let entries = vec![
            // Живой активный Zoom (Stop == 0)
            (r"C:#Users#me#AppData#Roaming#Zoom#bin#Zoom.exe".into(), Some(1000), Some(0)),
            // Зависшая метка мёртвого Dion (Start > Stop, но процесса нет в живых)
            (r"C:#Program Files#Dion#dion.exe".into(), Some(2000), Some(1500)),
            // Активный Chrome
            (r"C:#Program Files#Google#Chrome#Application#chrome.exe".into(), Some(3000), Some(0)),
            // Завершённый Teams (Stop > Start)
            (r"C:#Program Files#Teams#ms-teams.exe".into(), Some(100), Some(500)),
        ];
        let mut alive = HashSet::new();
        alive.insert("zoom.exe".into());
        alive.insert("chrome.exe".into());

        let signals = parse_windows_consent_entries(&entries, Some(&alive), &cfg.processes, &cfg.browsers);
        assert_eq!(signals.len(), 2);
        assert!(signals.iter().any(|s| s.app == "Zoom.exe" && !s.is_browser && s.mic_active));
        assert!(signals.iter().any(|s| s.app == "chrome.exe" && s.is_browser && s.mic_active));
        assert!(!signals.iter().any(|s| s.app.eq_ignore_ascii_case("dion.exe")));
    }

    #[test]
    fn windows_wasapi_detects_dion_render_and_browser_titles_without_consent_registry() {
        // Сценарий Windows 11 26H2 (KB5132061): реестр ConsentStore пуст/не обновляется,
        // но WASAPI eRender видит активную аудиосессию Dion.exe, а eCapture + EnumWindows — Chrome Meet.
        let cfg = WatcherConfig {
            enabled: true,
            ..WatcherConfig::default()
        };
        let mut capture = HashSet::new();
        capture.insert("chrome.exe".into());
        let mut render = HashSet::new();
        render.insert("Dion.exe".into());
        render.insert("chrome.exe".into());

        let mut titles = HashMap::new();
        titles.insert(
            "chrome.exe".into(),
            vec![
                "YouTube".into(),
                "Google Meet — Архитектурный созвон".into(),
            ],
        );

        let signals = merge_windows_signals(
            &capture,
            &render,
            &[],
            &titles,
            &cfg.processes,
            &cfg.browsers,
            &cfg.call_sites,
        );
        let dion = signals
            .iter()
            .find(|s| s.app.eq_ignore_ascii_case("dion.exe"))
            .expect("Dion must be detected via WASAPI render");
        assert!(!dion.mic_active);
        assert!(dion.render_active);
        assert!(!dion.is_browser);

        let chrome = signals
            .iter()
            .find(|s| s.app.eq_ignore_ascii_case("chrome.exe"))
            .expect("Chrome must be detected via WASAPI capture+render");
        assert!(chrome.mic_active);
        assert!(chrome.render_active);
        assert!(chrome.is_browser);
        assert_eq!(
            chrome.window_title.as_deref(),
            Some("Google Meet — Архитектурный созвон")
        );

        // CallWatcher должен мгновенно поднять запись по Dion.exe только по render_active!
        let mut w = CallWatcher::new(cfg);
        assert_eq!(
            w.step(1.0, std::slice::from_ref(dion)),
            WatcherAction::Start {
                app: "Dion.exe".into(),
                title: None
            }
        );
    }

    #[test]
    fn cross_platform_aliases_match_windows_config_on_macos_and_vice_versa() {
        let win_list = vec!["Zoom.exe".into(), "ms-teams.exe".into(), "chrome.exe".into()];
        assert!(matches_process_list("zoom.us", &win_list));
        assert!(matches_process_list("MSTeams", &win_list));
        assert!(matches_process_list("Google Chrome Helper (Renderer)", &win_list));

        let mac_list = vec!["zoom.us".into(), "Microsoft Teams".into(), "Google Chrome".into()];
        assert!(matches_process_list("Zoom.exe", &mac_list));
        assert!(matches_process_list("ms-teams.exe", &mac_list));
        assert!(matches_process_list("chrome.exe", &mac_list));
    }

    #[test]
    fn manual_stop_during_grace_resets_immediately_and_next_call_starts() {
        let mut w = CallWatcher::new(WatcherConfig {
            enabled: true,
            grace_s: 600.0,
            ..Default::default()
        });
        let dion = CallSignal {
            app: "Dion.exe".into(),
            mic_active: true,
            render_active: true,
            is_browser: false,
            window_title: None,
        };
        assert_eq!(
            w.step(0.0, std::slice::from_ref(&dion)),
            WatcherAction::Start {
                app: "Dion.exe".into(),
                title: None
            }
        );
        // Сигнал пропал — начался 10-минутный грейс
        assert_eq!(w.step(10.0, &[]), WatcherAction::None);
        assert!(w.snapshot(10.0, true).in_call);

        // Пользователь нажал «Остановить запись» вручную
        w.notify_manual_stop();
        let snap = w.snapshot(11.0, true);
        assert!(!snap.in_call);
        assert!(snap.active_app.is_none());
        assert!(snap.grace_remaining_s.is_none());
        assert!(!w.needs_timer_tick());

        // Следующий звонок через 5 с должен стартовать сразу
        assert_eq!(
            w.step(15.0, std::slice::from_ref(&dion)),
            WatcherAction::Start {
                app: "Dion.exe".into(),
                title: None
            }
        );
    }

    #[test]
    fn manual_stop_mid_call_suppresses_current_call_until_5s_idle() {
        let mut w = CallWatcher::new(WatcherConfig {
            enabled: true,
            grace_s: 600.0,
            ..Default::default()
        });
        let dion = CallSignal {
            app: "Dion.exe".into(),
            mic_active: false,
            render_active: true,
            is_browser: false,
            window_title: None,
        };
        assert_eq!(
            w.step(0.0, std::slice::from_ref(&dion)),
            WatcherAction::Start {
                app: "Dion.exe".into(),
                title: None
            }
        );

        // Остановили запись посреди идущего звонка (сигнал ещё есть)
        w.notify_manual_stop();
        assert!(!w.snapshot(1.0, true).in_call);
        assert!(w.needs_timer_tick());
        // Пока сигнал идёт — не перезапускаем
        assert_eq!(w.step(5.0, std::slice::from_ref(&dion)), WatcherAction::None);

        // Короткий провал < 5 с — таймер тишины сбрасывается при возврате сигнала
        assert_eq!(w.step(10.0, &[]), WatcherAction::None);
        assert_eq!(w.step(13.0, &[]), WatcherAction::None);
        assert_eq!(w.step(14.0, std::slice::from_ref(&dion)), WatcherAction::None);

        // Звонок реально закончился: 5 с тишины сбрасывают детектор без 10-минутного грейса
        assert_eq!(w.step(20.0, &[]), WatcherAction::None);
        assert_eq!(w.step(24.9, &[]), WatcherAction::None);
        assert_eq!(w.step(25.0, &[]), WatcherAction::None);
        assert!(!w.needs_timer_tick());

        // Следующий звонок запускается сразу
        assert_eq!(
            w.step(26.0, std::slice::from_ref(&dion)),
            WatcherAction::Start {
                app: "Dion.exe".into(),
                title: None
            }
        );
    }

    #[test]
    fn call_watcher_runner_stops_cleanly_without_hanging() {
        let runner = CallWatcherRunner::start(
            WatcherConfig {
                enabled: false,
                ..Default::default()
            },
            |_act, _snap| {},
        );
        let t0 = Instant::now();
        drop(runner);
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "CallWatcherRunner::drop took {:?}",
            t0.elapsed()
        );
    }
}
