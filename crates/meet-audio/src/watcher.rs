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

            #[cfg(target_os = "windows")]
            run_windows_watcher(stop_bg, watcher_bg, supp_bg, started, &mut on_action);

            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                let _ = (watcher_bg, supp_bg, started);
                while !stop_bg.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_secs(1));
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
            thread::sleep(Duration::from_millis(500));
            continue;
        }
        let Ok(mut child) = audiotap::spawn_watch_mic_users() else {
            supported.store(false, Ordering::Relaxed);
            for _ in 0..10 {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                thread::sleep(Duration::from_millis(500));
            }
            continue;
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            thread::sleep(Duration::from_secs(2));
            continue;
        };

        // Читаем stdout помощника в отдельном потоке, чтобы основной цикл мог тикать каждую
        // 1 секунду (грейс-период и 15-секундный порог браузера) и мгновенно реагировать на stop.
        let (tx, rx) = mpsc::channel::<MacMicUsersSnapshot>();
        let reader_handle = thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else {
                    break;
                };
                if let Ok(snap) = serde_json::from_str::<MacMicUsersSnapshot>(line.trim()) {
                    if tx.send(snap).is_err() {
                        break;
                    }
                }
            }
        });

        let mut last_procs: Vec<MacAudioProcess> = Vec::new();
        let mut child_alive = true;

        while !stop.load(Ordering::Relaxed) && child_alive {
            let still_enabled = watcher.lock().map(|w| w.cfg.enabled).unwrap_or(false);
            if !still_enabled {
                break;
            }
            match rx.recv_timeout(Duration::from_secs(1)) {
                Ok(snap) => {
                    supported.store(snap.supported, Ordering::Relaxed);
                    if !snap.supported {
                        break;
                    }
                    last_procs = snap.processes;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    child_alive = false;
                }
            }

            if !child_alive {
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

        // Закрываем stdin и убиваем помощника, чтобы reader_handle немедленно завершился
        drop(child.stdin.take());
        let _ = child.kill();
        let _ = child.wait();
        let _ = reader_handle.join();

        if !stop.load(Ordering::Relaxed) {
            for _ in 0..4 {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                thread::sleep(Duration::from_millis(500));
            }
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
fn run_windows_watcher<F>(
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
            thread::sleep(Duration::from_millis(500));
            continue;
        }

        let Some(entries) = read_windows_mic_consent() else {
            supported.store(false, Ordering::Relaxed);
            for _ in 0..10 {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                thread::sleep(Duration::from_millis(500));
            }
            continue;
        };
        supported.store(true, Ordering::Relaxed);

        let any_busy = entries
            .iter()
            .any(|(_, s, e)| consent_busy_from_times(*s, *e) == Some(true));
        let running = if any_busy {
            list_running_windows_processes()
        } else {
            None
        };

        let now_s = started.elapsed().as_secs_f64();
        let (action, ws) = {
            let Ok(mut w) = watcher.lock() else {
                continue;
            };
            let signals = parse_windows_consent_entries(
                &entries,
                running.as_ref(),
                &w.cfg.processes,
                &w.cfg.browsers,
            );
            let act = w.step(now_s, &signals);
            let st = w.snapshot(now_s, true);
            (act, st)
        };
        if action != WatcherAction::None {
            on_action(action, ws);
        }

        for _ in 0..4 {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            thread::sleep(Duration::from_millis(500));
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

        let cfg = WatcherConfig::default();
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
