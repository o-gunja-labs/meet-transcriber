//! Единая двухдорожечная сессия записи:
//! - Микрофон (`mic.opus`) через `cpal` с восстановлением после отвала Bluetooth / USB.
//! - Системный звук (`sys.opus`): `meet-audiotap` (CoreAudio Process Tap / ScreenCaptureKit) на macOS
//!   или WASAPI loopback (`cpal`) на Windows.
//! - Общие монотонные часы с дозаполнением тишиной при паузах/переподключениях и учётом сна ОС.
//! - Потоковое кодирование в 48 кГц моно Opus (`opus-pure`, 64 кбит/с по умолчанию) без промежуточных WAV.

use crate::audiotap;
use crate::devices::resolve_input_device;
use crate::encoder::{downmix_to_mono, OpusTrackWriter, StreamResampler, OPUS_SAMPLE_RATE};
use crate::ring::{is_exact_zeros, LevelMeter, PcmTap};
use chrono::{DateTime, Local, Utc};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use meet_core::paths::write_atomic;
use meet_core::RecordingMeta;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use thiserror::Error;
use tracing::{info, warn};

const LOCK_NAME: &str = ".recording.lock";
const SLEEP_GAP_S: f64 = 60.0;
const PAD_THRESHOLD_S: f64 = 0.25;
const MIC_DEAD_S: f64 = 3.0;
const MIC_SILENT_START_S: f64 = 3.0;

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("Запись уже идёт")]
    AlreadyRunning,
    #[error("Не удалось создать папку записи: {0}")]
    Io(#[from] std::io::Error),
    #[error("Ошибка аудиокодека: {0}")]
    Encoder(#[from] crate::encoder::EncoderError),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingConfig {
    pub recordings_dir: PathBuf,
    pub mic_device: Option<String>,
    pub sys_device: Option<String>,
    /// macOS: "process_tap" | "screencapturekit"
    pub mac_capture: String,
    pub skip_bluetooth_mic: bool,
    pub opus_bitrate_kbps: u32,
    pub title: Option<String>,
    pub temporary: bool,
    pub auto_started: bool,
    pub call_app: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SleepGap {
    pub at: String,
    pub gap_s: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordingSnapshot {
    pub active: bool,
    pub id: Option<String>,
    pub folder: Option<String>,
    pub title: Option<String>,
    pub elapsed_s: f64,
    pub mic_level: f32,
    pub sys_level: f32,
    pub mic_ok: bool,
    pub sys_ok: bool,
    pub mic_device: Option<String>,
    pub sys_source: String,
    pub temporary: bool,
    pub auto_started: bool,
    pub call_app: Option<String>,
    pub warnings: Vec<String>,
}

impl Default for RecordingSnapshot {
    fn default() -> Self {
        Self {
            active: false,
            id: None,
            folder: None,
            title: None,
            elapsed_s: 0.0,
            mic_level: 0.0,
            sys_level: 0.0,
            mic_ok: false,
            sys_ok: false,
            mic_device: None,
            sys_source: String::new(),
            temporary: false,
            auto_started: false,
            call_app: None,
            warnings: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinishedRecording {
    pub id: String,
    pub folder: PathBuf,
    pub duration_s: f64,
    pub has_mic: bool,
    pub has_sys: bool,
    pub discarded: bool,
}

struct TrackState {
    writer: Option<OpusTrackWriter>,
    resampler: StreamResampler,
    mono_buf: Vec<f32>,
    rs_buf: Vec<f32>,
    last_audio: Instant,
    ever_had_nonzero: bool,
    zero_since: Option<Instant>,
    active: bool,
    device_name: Option<String>,
    warning: Option<String>,
}

impl TrackState {
    fn new(writer: OpusTrackWriter, in_rate: u32, start: Instant) -> Self {
        Self {
            writer: Some(writer),
            resampler: StreamResampler::new(in_rate, OPUS_SAMPLE_RATE),
            mono_buf: Vec::with_capacity(4096),
            rs_buf: Vec::with_capacity(4096),
            last_audio: start,
            ever_had_nonzero: false,
            zero_since: None,
            active: false,
            device_name: None,
            warning: None,
        }
    }

    fn reset_rate(&mut self, in_rate: u32) {
        self.resampler = StreamResampler::new(in_rate, OPUS_SAMPLE_RATE);
    }

    /// Синхронизировать дорожку с общими часами (долить тишину, если отставание > 0.25 с)
    /// и записать новый PCM-буфер в Opus.
    fn ingest(
        &mut self,
        interleaved: &[f32],
        channels: usize,
        session_start: Instant,
        now: Instant,
        tap: Option<&crate::ring::PcmRing>,
    ) {
        if interleaved.is_empty() {
            return;
        }
        downmix_to_mono(interleaved, channels, &mut self.mono_buf);
        self.rs_buf.clear();
        self.resampler.push_mono(&self.mono_buf, &mut self.rs_buf);

        if is_exact_zeros(&self.rs_buf) {
            self.zero_since.get_or_insert(now);
        } else {
            self.ever_had_nonzero = true;
            self.zero_since = None;
        }
        self.last_audio = now;
        self.active = true;

        let Some(ref mut writer) = self.writer else {
            return;
        };
        let elapsed_s = now.duration_since(session_start).as_secs_f64();
        let incoming_s = self.rs_buf.len() as f64 / OPUS_SAMPLE_RATE as f64;
        let expected_before = (elapsed_s - incoming_s).max(0.0);
        let written_s = writer.duration_s();
        if expected_before - written_s > PAD_THRESHOLD_S {
            let pad_samples = ((expected_before - written_s) * OPUS_SAMPLE_RATE as f64) as usize;
            let _ = writer.push_silence(pad_samples.min(OPUS_SAMPLE_RATE as usize * 30));
        }

        let _ = writer.push_48k_mono(&self.rs_buf);
        if let Some(ring) = tap {
            ring.push_48k(&self.rs_buf);
        }
    }

    fn pad_to_clock(&mut self, session_start: Instant, now: Instant) {
        let Some(ref mut writer) = self.writer else {
            return;
        };
        let elapsed_s = now.duration_since(session_start).as_secs_f64();
        let deficit = elapsed_s - writer.duration_s();
        if deficit > 1.0 {
            let pad = (deficit.min(0.5) * OPUS_SAMPLE_RATE as f64) as usize;
            let _ = writer.push_silence(pad);
        }
    }
}

/// Живая сессия записи. Создаётся через `RecordingSession::start`, завершается `stop`.
pub struct RecordingSession {
    id: String,
    folder: PathBuf,
    lock_path: PathBuf,
    started_at_utc: DateTime<Utc>,
    start_instant: Instant,
    config: RecordingConfig,
    title: Arc<Mutex<Option<String>>>,
    stop_flag: Arc<AtomicBool>,
    meters: Arc<LevelMeter>,
    pcm_tap: Arc<PcmTap>,
    mic_state: Arc<Mutex<TrackState>>,
    sys_state: Arc<Mutex<TrackState>>,
    sleep_gaps: Arc<Mutex<Vec<SleepGap>>>,
    #[cfg(target_os = "macos")]
    sys_stdin: Arc<Mutex<Option<std::process::ChildStdin>>>,
    workers: Vec<JoinHandle<()>>,
}

impl RecordingSession {
    pub fn start(config: RecordingConfig) -> Result<Self, SessionError> {
        fs::create_dir_all(&config.recordings_dir)?;
        let lock_path = config.recordings_dir.join(LOCK_NAME);
        acquire_lock(&lock_path)?;

        let now_local = Local::now();
        let (id, folder) = create_unique_folder(&config.recordings_dir, now_local)?;
        let _ = write_lock(&lock_path, &folder);

        let start_instant = Instant::now();
        let started_at_utc = Utc::now();

        let mic_writer =
            OpusTrackWriter::create(&folder.join("mic.opus"), config.opus_bitrate_kbps)?;
        let sys_writer =
            OpusTrackWriter::create(&folder.join("sys.opus"), config.opus_bitrate_kbps)?;

        let stop_flag = Arc::new(AtomicBool::new(false));
        let meters = Arc::new(LevelMeter::new());
        let pcm_tap = Arc::new(PcmTap::default());
        let mic_state = Arc::new(Mutex::new(TrackState::new(
            mic_writer,
            OPUS_SAMPLE_RATE,
            start_instant,
        )));
        let sys_state = Arc::new(Mutex::new(TrackState::new(
            sys_writer,
            OPUS_SAMPLE_RATE,
            start_instant,
        )));
        let sleep_gaps = Arc::new(Mutex::new(Vec::new()));
        let title = Arc::new(Mutex::new(config.title.clone()));
        #[cfg(target_os = "macos")]
        let sys_stdin: Arc<Mutex<Option<std::process::ChildStdin>>> = Arc::new(Mutex::new(None));

        let mut workers = Vec::new();

        // 1. Поток захвата микрофона (`cpal`) с автопереподключением при отвале устройства
        {
            let stop = Arc::clone(&stop_flag);
            let st = Arc::clone(&mic_state);
            let m = Arc::clone(&meters);
            let tap = Arc::clone(&pcm_tap);
            let pref = config.mic_device.clone();
            let skip_bt = config.skip_bluetooth_mic;
            workers.push(thread::spawn(move || {
                run_mic_loop(stop, st, m, tap, pref, skip_bt, start_instant);
            }));
        }

        // 2. Поток захвата системного звука (macOS meet-audiotap / Windows WASAPI loopback)
        {
            let stop = Arc::clone(&stop_flag);
            let st = Arc::clone(&sys_state);
            let m = Arc::clone(&meters);
            let tap = Arc::clone(&pcm_tap);
            let mac_cap = config.mac_capture.clone();
            let sys_dev = config.sys_device.clone();
            #[cfg(target_os = "macos")]
            let stdin_slot = Arc::clone(&sys_stdin);
            workers.push(thread::spawn(move || {
                #[cfg(target_os = "macos")]
                run_sys_loop(stop, st, m, tap, mac_cap, sys_dev, start_instant, stdin_slot);
                #[cfg(not(target_os = "macos"))]
                run_sys_loop(stop, st, m, tap, mac_cap, sys_dev, start_instant);
            }));
        }

        // 3. Вотчдог часов: контроль сна ОС и долив тишины для синхронизации дорожек
        {
            let stop = Arc::clone(&stop_flag);
            let mic_st = Arc::clone(&mic_state);
            let sys_st = Arc::clone(&sys_state);
            let gaps = Arc::clone(&sleep_gaps);
            workers.push(thread::spawn(move || {
                let mut last_tick = Instant::now();
                while !stop.load(Ordering::Relaxed) {
                    thread::sleep(Duration::from_millis(500));
                    let now = Instant::now();
                    let delta = now.duration_since(last_tick).as_secs_f64();
                    last_tick = now;
                    if delta > SLEEP_GAP_S {
                        if let Ok(mut g) = gaps.lock() {
                            g.push(SleepGap {
                                at: Local::now().format("%H:%M").to_string(),
                                gap_s: (delta * 10.0).round() / 10.0,
                            });
                        }
                    }
                    if let Ok(mut mic) = mic_st.lock() {
                        if now.duration_since(mic.last_audio).as_secs_f64() > 1.0 {
                            mic.pad_to_clock(start_instant, now);
                        }
                        if !mic.ever_had_nonzero {
                            if let Some(z0) = mic.zero_since {
                                if now.duration_since(z0).as_secs_f64() > MIC_SILENT_START_S {
                                    mic.warning = Some(
                                        "Микрофон передаёт тишину — проверьте разрешение в настройках ОС"
                                            .into(),
                                    );
                                }
                            }
                        } else if mic
                            .warning
                            .as_deref()
                            .is_some_and(|w| w.contains("тишину"))
                        {
                            mic.warning = None;
                        }
                    }
                    if let Ok(mut sys) = sys_st.lock() {
                        if now.duration_since(sys.last_audio).as_secs_f64() > 1.0 {
                            sys.pad_to_clock(start_instant, now);
                        }
                    }
                }
            }));
        }

        info!(id = %id, folder = %folder.display(), "Запись встречи запущена");

        Ok(Self {
            id,
            folder,
            lock_path,
            started_at_utc,
            start_instant,
            config,
            title,
            stop_flag,
            meters,
            pcm_tap,
            mic_state,
            sys_state,
            sleep_gaps,
            #[cfg(target_os = "macos")]
            sys_stdin,
            workers,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn pcm_tap(&self) -> Arc<PcmTap> {
        Arc::clone(&self.pcm_tap)
    }

    pub fn set_title(&self, new_title: Option<String>) {
        if let Ok(mut t) = self.title.lock() {
            *t = new_title.and_then(|s| {
                let trimmed = s.trim().to_string();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed)
                }
            });
        }
    }

    pub fn snapshot(&self) -> RecordingSnapshot {
        let mut warnings = Vec::new();
        let (mic_ok, mic_device) = self
            .mic_state
            .lock()
            .map(|s| {
                if let Some(ref w) = s.warning {
                    warnings.push(w.clone());
                }
                (s.active, s.device_name.clone())
            })
            .unwrap_or((false, None));

        let sys_ok = self
            .sys_state
            .lock()
            .map(|s| {
                if let Some(ref w) = s.warning {
                    warnings.push(w.clone());
                }
                s.active
            })
            .unwrap_or(false);

        let sys_source = if cfg!(target_os = "macos") {
            self.config.mac_capture.clone()
        } else {
            "wasapi_loopback".to_string()
        };

        RecordingSnapshot {
            active: true,
            id: Some(self.id.clone()),
            folder: Some(self.folder.to_string_lossy().into_owned()),
            title: self.title.lock().ok().and_then(|t| t.clone()),
            elapsed_s: self.start_instant.elapsed().as_secs_f64(),
            mic_level: self.meters.mic(),
            sys_level: self.meters.sys(),
            mic_ok,
            sys_ok,
            mic_device,
            sys_source,
            temporary: self.config.temporary,
            auto_started: self.config.auto_started,
            call_app: self.config.call_app.clone(),
            warnings,
        }
    }

    /// Остановить запись, докодировать хвосты Opus и сохранить `meta.json` (или удалить папку при `discard`).
    pub fn stop(mut self, discard: bool) -> Result<FinishedRecording, SessionError> {
        self.stop_flag.store(true, Ordering::SeqCst);
        #[cfg(target_os = "macos")]
        if let Ok(mut slot) = self.sys_stdin.lock() {
            // Закрываем stdin помощника meet-audiotap — он мгновенно завершается и закрывает stdout
            let _ = slot.take();
        }
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }

        let mic_dur = self
            .mic_state
            .lock()
            .ok()
            .and_then(|mut s| s.writer.take())
            .and_then(|w| w.finish().ok())
            .unwrap_or(0.0);
        let sys_dur = self
            .sys_state
            .lock()
            .ok()
            .and_then(|mut s| s.writer.take())
            .and_then(|w| w.finish().ok())
            .unwrap_or(0.0);

        let _ = fs::remove_file(&self.lock_path);

        let elapsed = self.start_instant.elapsed().as_secs_f64();
        let duration_s = mic_dur.max(sys_dur).max(elapsed);

        if discard || self.config.temporary {
            let _ = fs::remove_dir_all(&self.folder);
            info!(id = %self.id, "Запись удалена без сохранения");
            return Ok(FinishedRecording {
                id: self.id,
                folder: self.folder,
                duration_s,
                has_mic: false,
                has_sys: false,
                discarded: true,
            });
        }

        let ended_at_utc = Utc::now();
        let title = self.title.lock().ok().and_then(|t| t.clone());
        let gaps = self
            .sleep_gaps
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();

        let mut extra = serde_json::Map::new();
        extra.insert("started_at".into(), serde_json::json!(self.started_at_utc.to_rfc3339()));
        extra.insert("ended_at".into(), serde_json::json!(ended_at_utc.to_rfc3339()));
        extra.insert(
            "duration_s".into(),
            serde_json::json!((duration_s * 10.0).round() / 10.0),
        );
        extra.insert("sample_rate".into(), serde_json::json!(OPUS_SAMPLE_RATE));
        extra.insert(
            "opus_bitrate_kbps".into(),
            serde_json::json!(self.config.opus_bitrate_kbps),
        );
        extra.insert("engine".into(), serde_json::json!("meet-1.0"));
        if let Some(ref app) = self.config.call_app {
            extra.insert("call_app".into(), serde_json::json!(app));
        }

        let sleep_gaps: Vec<Vec<String>> = gaps
            .into_iter()
            .map(|g| vec![g.at, format!("{:.0} с", g.gap_s)])
            .collect();

        let sys_ok = self.sys_state.lock().map(|s| s.ever_had_nonzero).unwrap_or(false);
        let meta = RecordingMeta {
            title,
            title_source: if self.config.title.is_some() {
                Some("user".into())
            } else {
                None
            },
            source: Some("record".into()),
            system_audio: Some(if sys_ok { "ok".into() } else { "silent".into() }),
            sleep_gaps,
            extra,
            ..Default::default()
        };
        let meta_json = serde_json::to_string_pretty(&meta).unwrap_or_else(|_| "{}".into());
        write_atomic(&self.folder.join("meta.json"), meta_json.as_bytes())?;

        info!(
            id = %self.id,
            duration_s = duration_s,
            mic_dur = mic_dur,
            sys_dur = sys_dur,
            "Запись успешно сохранена"
        );

        let has_mic = self.folder.join("mic.opus").is_file();
        let has_sys = self.folder.join("sys.opus").is_file();

        Ok(FinishedRecording {
            id: self.id,
            folder: self.folder,
            duration_s,
            has_mic,
            has_sys,
            discarded: false,
        })
    }
}

fn create_unique_folder(
    root: &Path,
    now: DateTime<Local>,
) -> Result<(String, PathBuf), std::io::Error> {
    let stamp = now.format("%Y-%m-%d_%H-%M").to_string();
    let mut n = 1usize;
    loop {
        let id = if n == 1 {
            stamp.clone()
        } else {
            format!("{stamp}_{n}")
        };
        let path = root.join(&id);
        match fs::create_dir(&path) {
            Ok(()) => return Ok((id, path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    }
}

fn acquire_lock(lock_path: &Path) -> Result<(), SessionError> {
    if lock_path.is_file() {
        if let Ok(txt) = fs::read_to_string(lock_path) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
                if let Some(pid) = v.get("pid").and_then(|p| p.as_u64()) {
                    if pid_alive(pid as u32) {
                        return Err(SessionError::AlreadyRunning);
                    }
                }
            }
        }
    }
    Ok(())
}

fn write_lock(lock_path: &Path, folder: &Path) -> Result<(), std::io::Error> {
    let payload = serde_json::json!({
        "pid": std::process::id(),
        "folder": folder.to_string_lossy(),
    });
    write_atomic(lock_path, payload.to_string().as_bytes())
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // Проверяем через `kill -0` без прямого unsafe libc
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH"])
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()))
        .unwrap_or(false)
}

fn run_mic_loop(
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<TrackState>>,
    meters: Arc<LevelMeter>,
    tap: Arc<PcmTap>,
    preferred: Option<String>,
    skip_bt: bool,
    session_start: Instant,
) {
    let mut backoff_s = 2u64;
    while !stop.load(Ordering::Relaxed) {
        let Some(device) = resolve_input_device(preferred.as_deref(), skip_bt) else {
            if let Ok(mut s) = state.lock() {
                s.active = false;
                s.warning = Some("Микрофон не найден".into());
            }
            sleep_interruptible(&stop, Duration::from_secs(backoff_s));
            backoff_s = (backoff_s * 2).min(30);
            continue;
        };

        let dev_name = device.name().ok();
        let Ok(default_cfg) = device.default_input_config() else {
            sleep_interruptible(&stop, Duration::from_secs(backoff_s));
            backoff_s = (backoff_s * 2).min(30);
            continue;
        };

        let sample_format = default_cfg.sample_format();
        let stream_cfg: StreamConfig = default_cfg.into();
        let in_rate = stream_cfg.sample_rate.0;
        let channels = stream_cfg.channels as usize;

        if let Ok(mut s) = state.lock() {
            s.reset_rate(in_rate);
            s.device_name = dev_name.clone();
            s.warning = None;
        }

        let stream_broken = Arc::new(AtomicBool::new(false));
        let stream_result = build_cpal_input_stream(
            &device,
            &stream_cfg,
            sample_format,
            channels,
            Arc::clone(&state),
            Arc::clone(&meters),
            Arc::clone(&tap),
            session_start,
            true,
            Arc::clone(&stream_broken),
        );

        let Ok(stream) = stream_result else {
            if let Ok(mut s) = state.lock() {
                s.active = false;
                s.warning = Some("Не удалось открыть микрофон".into());
            }
            sleep_interruptible(&stop, Duration::from_secs(backoff_s));
            backoff_s = (backoff_s * 2).min(30);
            continue;
        };

        if stream.play().is_err() {
            sleep_interruptible(&stop, Duration::from_secs(backoff_s));
            backoff_s = (backoff_s * 2).min(30);
            continue;
        }

        let opened_at = Instant::now();
        while !stop.load(Ordering::Relaxed) && !stream_broken.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(250));
            let dead = state
                .lock()
                .map(|s| {
                    opened_at.elapsed().as_secs_f64() > MIC_DEAD_S
                        && s.last_audio.elapsed().as_secs_f64() > MIC_DEAD_S
                })
                .unwrap_or(false);
            if dead {
                warn!("Поток микрофона замолчал (смена/отвал устройства) — переподключаю");
                break;
            }
            if opened_at.elapsed().as_secs() > 15 {
                backoff_s = 2;
            }
        }
        drop(stream);
        if let Ok(mut s) = state.lock() {
            s.active = false;
        }
        if !stop.load(Ordering::Relaxed) {
            sleep_interruptible(&stop, Duration::from_secs(1));
        }
    }
}

#[cfg(target_os = "macos")]
#[allow(clippy::too_many_arguments)]
fn run_sys_loop(
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<TrackState>>,
    meters: Arc<LevelMeter>,
    tap: Arc<PcmTap>,
    mac_capture: String,
    _sys_device: Option<String>,
    session_start: Instant,
    stdin_slot: Arc<Mutex<Option<std::process::ChildStdin>>>,
) {
    let mut backoff_s = 2u64;
    let self_pid = std::process::id();

    while !stop.load(Ordering::Relaxed) {
        match audiotap::spawn_stream(&mac_capture, self_pid) {
            Ok((mut child, rate)) => {
                if let Ok(mut slot) = stdin_slot.lock() {
                    *slot = child.stdin.take();
                }
                if let Ok(mut s) = state.lock() {
                    s.reset_rate(rate);
                    s.warning = None;
                    s.active = true;
                }
                let started = Instant::now();
                if let Some(mut stdout) = child.stdout.take() {
                    // 20 мс при 48 кГц s16le моно = 960 * 2 = 1920 байт
                    let mut raw = vec![0u8; 1920 * 2];
                    let mut f32_buf = Vec::with_capacity(1920);
                    while !stop.load(Ordering::Relaxed) {
                        match stdout.read(&mut raw) {
                            Ok(0) => break,
                            Ok(n) => {
                                let pairs = n / 2;
                                f32_buf.clear();
                                for chunk in raw[..pairs * 2].as_chunks::<2>().0 {
                                    let sample = i16::from_le_bytes(*chunk);
                                    f32_buf.push(sample as f32 / 32768.0);
                                }
                                meters.update_sys(&f32_buf);
                                if let Ok(mut s) = state.lock() {
                                    s.ingest(
                                        &f32_buf,
                                        1,
                                        session_start,
                                        Instant::now(),
                                        Some(&tap.sys),
                                    );
                                }
                                if started.elapsed().as_secs() > 30 {
                                    backoff_s = 2;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                }
                // Закрываем stdin — штатный сигнал остановки для meet-audiotap
                if let Ok(mut slot) = stdin_slot.lock() {
                    let _ = slot.take();
                }
                let _ = child.kill();
                let _ = child.wait();
                if let Ok(mut s) = state.lock() {
                    s.active = false;
                }
            }
            Err(err) => {
                warn!(error = %err, "Системный звук (meet-audiotap) недоступен");
                if let Ok(mut s) = state.lock() {
                    s.active = false;
                    s.warning = Some(err);
                }
            }
        }
        if !stop.load(Ordering::Relaxed) {
            sleep_interruptible(&stop, Duration::from_secs(backoff_s));
            backoff_s = (backoff_s * 2).min(30);
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn run_sys_loop(
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<TrackState>>,
    meters: Arc<LevelMeter>,
    tap: Arc<PcmTap>,
    _mac_capture: String,
    sys_device: Option<String>,
    session_start: Instant,
) {
    use cpal::traits::HostTrait;

    let mut backoff_s = 2u64;
    while !stop.load(Ordering::Relaxed) {
        let host = cpal::default_host();
        let device = sys_device
            .as_deref()
            .and_then(|pref| {
                host.output_devices()
                    .ok()?
                    .find(|d| d.name().ok().as_deref() == Some(pref))
            })
            .or_else(|| host.default_output_device());

        let Some(device) = device else {
            if let Ok(mut s) = state.lock() {
                s.active = false;
                s.warning = Some("Устройство вывода не найдено".into());
            }
            sleep_interruptible(&stop, Duration::from_secs(backoff_s));
            backoff_s = (backoff_s * 2).min(30);
            continue;
        };

        let Ok(default_cfg) = device.default_output_config() else {
            sleep_interruptible(&stop, Duration::from_secs(backoff_s));
            backoff_s = (backoff_s * 2).min(30);
            continue;
        };
        let sample_format = default_cfg.sample_format();
        let stream_cfg: StreamConfig = default_cfg.into();
        let in_rate = stream_cfg.sample_rate.0;
        let channels = stream_cfg.channels as usize;

        if let Ok(mut s) = state.lock() {
            s.reset_rate(in_rate);
            s.warning = None;
        }

        let stream_broken = Arc::new(AtomicBool::new(false));
        let stream_result = build_cpal_input_stream(
            &device,
            &stream_cfg,
            sample_format,
            channels,
            Arc::clone(&state),
            Arc::clone(&meters),
            Arc::clone(&tap),
            session_start,
            false,
            Arc::clone(&stream_broken),
        );

        let Ok(stream) = stream_result else {
            if let Ok(mut s) = state.lock() {
                s.active = false;
                s.warning = Some("Не удалось открыть WASAPI loopback".into());
            }
            sleep_interruptible(&stop, Duration::from_secs(backoff_s));
            backoff_s = (backoff_s * 2).min(30);
            continue;
        };
        if stream.play().is_err() {
            sleep_interruptible(&stop, Duration::from_secs(backoff_s));
            backoff_s = (backoff_s * 2).min(30);
            continue;
        }

        while !stop.load(Ordering::Relaxed) && !stream_broken.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(250));
        }
        drop(stream);
        if let Ok(mut s) = state.lock() {
            s.active = false;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_cpal_input_stream(
    device: &cpal::Device,
    config: &StreamConfig,
    format: SampleFormat,
    channels: usize,
    state: Arc<Mutex<TrackState>>,
    meters: Arc<LevelMeter>,
    tap: Arc<PcmTap>,
    session_start: Instant,
    is_mic: bool,
    broken: Arc<AtomicBool>,
) -> Result<Stream, cpal::BuildStreamError> {
    let err_flag = Arc::clone(&broken);
    let err_fn = move |err| {
        warn!(error = %err, "Ошибка аудиопотока cpal");
        err_flag.store(true, Ordering::Relaxed);
    };

    match format {
        SampleFormat::F32 => device.build_input_stream(
            config,
            move |data: &[f32], _| {
                if is_mic {
                    meters.update_mic(data);
                } else {
                    meters.update_sys(data);
                }
                if let Ok(mut s) = state.lock() {
                    let ring = if is_mic { &tap.mic } else { &tap.sys };
                    s.ingest(data, channels, session_start, Instant::now(), Some(ring));
                }
            },
            err_fn,
            None,
        ),
        SampleFormat::I16 => {
            let mut conv = Vec::new();
            device.build_input_stream(
                config,
                move |data: &[i16], _| {
                    conv.clear();
                    conv.extend(data.iter().map(|&v| v as f32 / 32768.0));
                    if is_mic {
                        meters.update_mic(&conv);
                    } else {
                        meters.update_sys(&conv);
                    }
                    if let Ok(mut s) = state.lock() {
                        let ring = if is_mic { &tap.mic } else { &tap.sys };
                        s.ingest(&conv, channels, session_start, Instant::now(), Some(ring));
                    }
                },
                err_fn,
                None,
            )
        }
        SampleFormat::U16 => {
            let mut conv = Vec::new();
            device.build_input_stream(
                config,
                move |data: &[u16], _| {
                    conv.clear();
                    conv.extend(data.iter().map(|&v| (v as f32 / 32768.0) - 1.0));
                    if is_mic {
                        meters.update_mic(&conv);
                    } else {
                        meters.update_sys(&conv);
                    }
                    if let Ok(mut s) = state.lock() {
                        let ring = if is_mic { &tap.mic } else { &tap.sys };
                        s.ingest(&conv, channels, session_start, Instant::now(), Some(ring));
                    }
                },
                err_fn,
                None,
            )
        }
        _ => {
            let mut conv = Vec::new();
            device.build_input_stream(
                config,
                move |data: &[f32], _| {
                    conv.clear();
                    conv.extend_from_slice(data);
                    if let Ok(mut s) = state.lock() {
                        let ring = if is_mic { &tap.mic } else { &tap.sys };
                        s.ingest(&conv, channels, session_start, Instant::now(), Some(ring));
                    }
                },
                err_fn,
                None,
            )
        }
    }
}

fn sleep_interruptible(stop: &AtomicBool, dur: Duration) {
    let mut left = dur;
    while !left.is_zero() && !stop.load(Ordering::Relaxed) {
        let step = left.min(Duration::from_millis(200));
        thread::sleep(step);
        left = left.saturating_sub(step);
    }
}
