//! Единая двухдорожечная сессия записи:
//! - Микрофон (`mic.opus`) через `cpal` с восстановлением после отвала Bluetooth / USB.
//! - Системный звук (`sys.opus`): `meet-audiotap` (CoreAudio Process Tap / ScreenCaptureKit) на macOS
//!   или WASAPI loopback (`cpal`) на Windows.
//! - Общие монотонные часы с дозаполнением тишиной при паузах/переподключениях и учётом сна ОС.
//! - Потоковое кодирование в 48 кГц моно Opus (`opus-pure`, 64 кбит/с по умолчанию) без промежуточных WAV.

#[cfg(target_os = "macos")]
use crate::audiotap;
use crate::devices::resolve_input_device;
use crate::encoder::{downmix_to_mono, OpusTrackWriter, StreamResampler, OPUS_SAMPLE_RATE};
use crate::keepawake::KeepAwakeGuard;
use crate::ring::{is_exact_zeros, LevelMeter, PcmTap};
use chrono::{DateTime, Local, Utc};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use meet_core::paths::write_atomic;
use meet_core::RecordingMeta;
use serde::{Deserialize, Serialize};
use std::fs;
#[cfg(target_os = "macos")]
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use thiserror::Error;
use tracing::{info, warn};

const LOCK_NAME: &str = ".recording.lock";
const SLEEP_GAP_S: f64 = 60.0;
const MAX_CLOCK_JUMP_S: f64 = 10.0;
const PAD_THRESHOLD_S: f64 = 0.25;
const MIC_DEAD_S: f64 = 3.0;
const MIC_SILENT_START_S: f64 = 3.0;
const TRACK_CHANNEL_CAPACITY: usize = 128;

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
    /// Сколько секунд подряд на обеих дорожках нет речи (для автозавершения по тишине).
    #[serde(default)]
    pub silent_for_s: f64,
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
            silent_for_s: 0.0,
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
    clock_offset_s: f64,
    ever_had_nonzero: bool,
    last_speech_s: f64,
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
            clock_offset_s: 0.0,
            ever_had_nonzero: false,
            last_speech_s: 0.0,
            zero_since: None,
            active: false,
            device_name: None,
            warning: None,
        }
    }

    fn reset_rate(&mut self, in_rate: u32) {
        self.resampler = StreamResampler::new(in_rate, OPUS_SAMPLE_RATE);
    }

    /// Синхронизировать дорожку с общими часами (долить тишину, если отставание > 0.25 с,
    /// либо сбросить смещение при скачке часов / сне ОС > 10 с) и записать новый PCM-буфер в Opus.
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
        let raw_elapsed_s = now.duration_since(session_start).as_secs_f64();
        let effective_elapsed_s = (raw_elapsed_s - self.clock_offset_s).max(0.0);
        let incoming_s = self.rs_buf.len() as f64 / OPUS_SAMPLE_RATE as f64;
        let expected_before = (effective_elapsed_s - incoming_s).max(0.0);
        let written_s = writer.duration_s();
        let gap = expected_before - written_s;

        if gap > MAX_CLOCK_JUMP_S {
            // Защита от сна ОС или долгого зависания: не кодируем бесконечно 30-секундные блоки тишины,
            // а сдвигаем базовое смещение часов дорожки на величину скачка.
            warn!(
                gap_s = (gap * 10.0).round() / 10.0,
                "Обнаружен скачок часов > 10 с (сон ОС) — сбрасываю смещение дорожки"
            );
            self.clock_offset_s += gap;
        } else if gap > PAD_THRESHOLD_S {
            let pad_samples = (gap * OPUS_SAMPLE_RATE as f64) as usize;
            let _ = writer.push_silence(pad_samples);
            if let Some(ring) = tap {
                ring.push_silence_48k(pad_samples);
            }
        }

        let _ = writer.push_48k_mono(&self.rs_buf);
        if !self.rs_buf.is_empty() {
            let rms = (self.rs_buf.iter().map(|&s| s * s).sum::<f32>()
                / self.rs_buf.len() as f32)
                .sqrt();
            if rms > 0.008 {
                self.last_speech_s = writer.duration_s();
            }
        }
        if let Some(ring) = tap {
            ring.push_48k(&self.rs_buf);
        }
    }

    fn pad_to_clock(
        &mut self,
        session_start: Instant,
        now: Instant,
        tap: Option<&crate::ring::PcmRing>,
    ) {
        let Some(ref mut writer) = self.writer else {
            return;
        };
        let raw_elapsed_s = now.duration_since(session_start).as_secs_f64();
        let effective_elapsed_s = (raw_elapsed_s - self.clock_offset_s).max(0.0);
        let deficit = effective_elapsed_s - writer.duration_s();
        if deficit > MAX_CLOCK_JUMP_S {
            warn!(
                deficit_s = (deficit * 10.0).round() / 10.0,
                "Скачок часов > 10 с в вотчдоге — сбрасываю смещение дорожки"
            );
            self.clock_offset_s += deficit;
        } else if deficit > 1.0 {
            let pad = (deficit.min(0.5) * OPUS_SAMPLE_RATE as f64) as usize;
            let _ = writer.push_silence(pad);
            if let Some(ring) = tap {
                ring.push_silence_48k(pad);
            }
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
    temporary: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    _keep_awake: KeepAwakeGuard,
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
            let tap = Arc::clone(&pcm_tap);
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
                            mic.pad_to_clock(start_instant, now, Some(&tap.mic));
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
                            sys.pad_to_clock(start_instant, now, Some(&tap.sys));
                        }
                    }
                }
            }));
        }

        info!(id = %id, folder = %folder.display(), "Запись встречи запущена");

        let temporary = Arc::new(AtomicBool::new(config.temporary));
        let keep_awake = KeepAwakeGuard::acquire();
        Ok(Self {
            id,
            folder,
            lock_path,
            started_at_utc,
            start_instant,
            config,
            title,
            temporary,
            stop_flag,
            _keep_awake: keep_awake,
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

    /// Перевести временную встречу в обычную на лету (после остановки сохранится в библиотеке).
    pub fn keep_as_regular(&self) -> bool {
        self.temporary.swap(false, Ordering::SeqCst)
    }

    pub fn is_temporary(&self) -> bool {
        self.temporary.load(Ordering::SeqCst)
    }

    /// Сбросить счётчик тишины (пользователь нажал «Не останавливать»).
    pub fn reset_silence_timer(&self) {
        let now_s = self.start_instant.elapsed().as_secs_f64();
        if let Ok(mut s) = self.mic_state.lock() {
            s.last_speech_s = now_s;
        }
        if let Ok(mut s) = self.sys_state.lock() {
            s.last_speech_s = now_s;
        }
    }

    pub fn snapshot(&self) -> RecordingSnapshot {
        let mut warnings = Vec::new();
        let (mic_ok, mic_device, mic_last_speech) = self
            .mic_state
            .lock()
            .map(|s| {
                if let Some(ref w) = s.warning {
                    warnings.push(w.clone());
                }
                (s.active, s.device_name.clone(), s.last_speech_s)
            })
            .unwrap_or((false, None, 0.0));

        let (sys_ok, sys_last_speech) = self
            .sys_state
            .lock()
            .map(|s| {
                if let Some(ref w) = s.warning {
                    warnings.push(w.clone());
                }
                (s.active, s.last_speech_s)
            })
            .unwrap_or((false, 0.0));

        let sys_source = if cfg!(target_os = "macos") {
            self.config.mac_capture.clone()
        } else {
            "wasapi_loopback".to_string()
        };

        let elapsed_s = self.start_instant.elapsed().as_secs_f64();
        let last_speech_s = mic_last_speech.max(sys_last_speech);
        let silent_for_s = (elapsed_s - last_speech_s).max(0.0);

        RecordingSnapshot {
            active: true,
            id: Some(self.id.clone()),
            folder: Some(self.folder.to_string_lossy().into_owned()),
            title: self.title.lock().ok().and_then(|t| t.clone()),
            elapsed_s,
            mic_level: self.meters.mic(),
            sys_level: self.meters.sys(),
            mic_ok,
            sys_ok,
            mic_device,
            sys_source,
            temporary: self.is_temporary(),
            auto_started: self.config.auto_started,
            call_app: self.config.call_app.clone(),
            warnings,
            silent_for_s,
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
        let duration_s = if mic_dur > 0.0 || sys_dur > 0.0 {
            mic_dur.max(sys_dur)
        } else {
            elapsed
        };

        if discard || self.is_temporary() {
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

        let mic_last_speech = self.mic_state.lock().map(|s| s.last_speech_s).unwrap_or(0.0);
        let sys_last_speech = self.sys_state.lock().map(|s| s.last_speech_s).unwrap_or(0.0);
        let last_speech_s = mic_last_speech.max(sys_last_speech);
        if last_speech_s > 2.0 {
            let speech_dur = (last_speech_s + 2.0).min(duration_s);
            extra.insert(
                "speech_duration_s".into(),
                serde_json::json!((speech_dur * 10.0).round() / 10.0),
            );
            if self.config.auto_started && (duration_s - speech_dur) > 25.0 {
                extra.insert(
                    "silent_tail_s".into(),
                    serde_json::json!(((duration_s - speech_dur) * 10.0).round() / 10.0),
                );
            }
        }

        let sys_ok = self.sys_state.lock().map(|s| s.ever_had_nonzero).unwrap_or(false);
        let has_user_title = title.as_deref().is_some_and(|t| !t.trim().is_empty());
        let meta = RecordingMeta {
            title,
            title_source: if has_user_title {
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
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    if pid == 0 {
        return false;
    }
    let needle = format!("\"{pid}\"");
    std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .any(|line| line.split(',').nth(1).is_some_and(|col| col.trim() == needle))
        })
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
        let writer_stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel::<Vec<f32>>(TRACK_CHANNEL_CAPACITY);
        let stream_result = build_cpal_input_stream(
            &device,
            &stream_cfg,
            sample_format,
            tx,
            Arc::clone(&stream_broken),
            Arc::clone(&writer_stop),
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

        let writer_handle = spawn_track_writer(
            rx,
            channels,
            Arc::clone(&state),
            Arc::clone(&meters),
            Arc::clone(&tap),
            session_start,
            true,
            Arc::clone(&writer_stop),
        );

        if stream.play().is_err() {
            writer_stop.store(true, Ordering::SeqCst);
            let _ = stream.pause();
            drop(stream);
            let _ = writer_handle.join();
            sleep_interruptible(&stop, Duration::from_secs(backoff_s));
            backoff_s = (backoff_s * 2).min(30);
            continue;
        }

        let opened_at = Instant::now();
        while !stop.load(Ordering::Relaxed) && !stream_broken.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(100));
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
        // Явно ставим флаг остановки и паузу CoreAudio/WASAPI перед drop(stream):
        // в cpal 0.15 на CoreAudio сам drop(stream) может не отпустить tx из IOThread.
        writer_stop.store(true, Ordering::SeqCst);
        let _ = stream.pause();
        drop(stream);
        let _ = writer_handle.join();
        if let Ok(mut s) = state.lock() {
            s.active = false;
        }
        if !stop.load(Ordering::Relaxed) {
            sleep_interruptible(&stop, Duration::from_secs(1));
        }
    }
}

/// Декодировать сырой поток `s16le` в `f32` с сохранением нечётного байта-переноса между вызовами `read()`.
#[cfg(any(target_os = "macos", test))]
fn decode_s16le_chunk(bytes: &[u8], carry: &mut Option<u8>, out: &mut Vec<f32>) {
    out.clear();
    if bytes.is_empty() {
        return;
    }
    let mut slice = bytes;
    if let Some(prev) = carry.take() {
        let sample = i16::from_le_bytes([prev, slice[0]]);
        out.push(sample as f32 / 32768.0);
        slice = &slice[1..];
    }
    let (chunks, rem) = slice.as_chunks::<2>();
    for chunk in chunks {
        let sample = i16::from_le_bytes(*chunk);
        out.push(sample as f32 / 32768.0);
    }
    if let [last] = rem {
        *carry = Some(*last);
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
                if stop.load(Ordering::SeqCst) {
                    let _ = child.stdin.take();
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                if let Ok(mut slot) = stdin_slot.lock() {
                    *slot = child.stdin.take();
                }
                // Повторная проверка после записи stdin_slot — исключает гонку с stop()
                if stop.load(Ordering::SeqCst) {
                    if let Ok(mut slot) = stdin_slot.lock() {
                        let _ = slot.take();
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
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
                    let mut carry: Option<u8> = None;
                    while !stop.load(Ordering::Relaxed) {
                        match stdout.read(&mut raw) {
                            Ok(0) => break,
                            Ok(n) => {
                                decode_s16le_chunk(&raw[..n], &mut carry, &mut f32_buf);
                                if !f32_buf.is_empty() {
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
                                }
                                if started.elapsed().as_secs() > 30 {
                                    backoff_s = 2;
                                }
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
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
        let writer_stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel::<Vec<f32>>(TRACK_CHANNEL_CAPACITY);
        let stream_result = build_cpal_input_stream(
            &device,
            &stream_cfg,
            sample_format,
            tx,
            Arc::clone(&stream_broken),
            Arc::clone(&writer_stop),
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

        let writer_handle = spawn_track_writer(
            rx,
            channels,
            Arc::clone(&state),
            Arc::clone(&meters),
            Arc::clone(&tap),
            session_start,
            false,
            Arc::clone(&writer_stop),
        );

        if stream.play().is_err() {
            writer_stop.store(true, Ordering::SeqCst);
            let _ = stream.pause();
            drop(stream);
            let _ = writer_handle.join();
            sleep_interruptible(&stop, Duration::from_secs(backoff_s));
            backoff_s = (backoff_s * 2).min(30);
            continue;
        }

        while !stop.load(Ordering::Relaxed) && !stream_broken.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(100));
        }
        writer_stop.store(true, Ordering::SeqCst);
        let _ = stream.pause();
        drop(stream);
        let _ = writer_handle.join();
        if let Ok(mut s) = state.lock() {
            s.active = false;
        }
    }
}

/// Выделенный фоновый поток кодирования Opus + заполнения PcmRing, полностью развязанный с RT-колбэком cpal.
#[allow(clippy::too_many_arguments)]
fn spawn_track_writer(
    rx: mpsc::Receiver<Vec<f32>>,
    channels: usize,
    state: Arc<Mutex<TrackState>>,
    meters: Arc<LevelMeter>,
    tap: Arc<PcmTap>,
    session_start: Instant,
    is_mic: bool,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let handle_chunk = |samples: Vec<f32>| {
            if is_mic {
                meters.update_mic(&samples);
            } else {
                meters.update_sys(&samples);
            }
            if let Ok(mut s) = state.lock() {
                let ring = if is_mic { &tap.mic } else { &tap.sys };
                s.ingest(&samples, channels, session_start, Instant::now(), Some(ring));
            }
        };

        loop {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(samples) => handle_chunk(samples),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if stop.load(Ordering::Relaxed) {
                        while let Ok(samples) = rx.try_recv() {
                            handle_chunk(samples);
                        }
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    })
}

fn build_cpal_input_stream(
    device: &cpal::Device,
    config: &StreamConfig,
    format: SampleFormat,
    tx: mpsc::SyncSender<Vec<f32>>,
    broken: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) -> Result<Stream, cpal::BuildStreamError> {
    let err_flag = Arc::clone(&broken);
    let err_fn = move |err| {
        warn!(error = %err, "Ошибка аудиопотока cpal");
        err_flag.store(true, Ordering::Relaxed);
    };

    // Реалтайм-колбэк cpal НИКОГДА не блокируется на мьютексах, кодеке Opus или диске:
    // только конвертация PCM и неблокирующая отправка `try_send` в ограниченный канал.
    match format {
        SampleFormat::F32 => device.build_input_stream(
            config,
            move |data: &[f32], _| {
                if !stop.load(Ordering::Relaxed) {
                    let _ = tx.try_send(data.to_vec());
                }
            },
            err_fn,
            None,
        ),
        SampleFormat::I16 => device.build_input_stream(
            config,
            move |data: &[i16], _| {
                if !stop.load(Ordering::Relaxed) {
                    let buf: Vec<f32> = data.iter().map(|&v| v as f32 / 32768.0).collect();
                    let _ = tx.try_send(buf);
                }
            },
            err_fn,
            None,
        ),
        SampleFormat::U16 => device.build_input_stream(
            config,
            move |data: &[u16], _| {
                if !stop.load(Ordering::Relaxed) {
                    let buf: Vec<f32> = data
                        .iter()
                        .map(|&v| (v as f32 / 32768.0) - 1.0)
                        .collect();
                    let _ = tx.try_send(buf);
                }
            },
            err_fn,
            None,
        ),
        SampleFormat::I32 => device.build_input_stream(
            config,
            move |data: &[i32], _| {
                if !stop.load(Ordering::Relaxed) {
                    let buf: Vec<f32> = data
                        .iter()
                        .map(|&v| (v as f64 / 2_147_483_648.0) as f32)
                        .collect();
                    let _ = tx.try_send(buf);
                }
            },
            err_fn,
            None,
        ),
        SampleFormat::U32 => device.build_input_stream(
            config,
            move |data: &[u32], _| {
                if !stop.load(Ordering::Relaxed) {
                    let buf: Vec<f32> = data
                        .iter()
                        .map(|&v| ((v as f64 / 2_147_483_648.0) - 1.0) as f32)
                        .collect();
                    let _ = tx.try_send(buf);
                }
            },
            err_fn,
            None,
        ),
        SampleFormat::I8 => device.build_input_stream(
            config,
            move |data: &[i8], _| {
                if !stop.load(Ordering::Relaxed) {
                    let buf: Vec<f32> = data.iter().map(|&v| v as f32 / 128.0).collect();
                    let _ = tx.try_send(buf);
                }
            },
            err_fn,
            None,
        ),
        SampleFormat::U8 => device.build_input_stream(
            config,
            move |data: &[u8], _| {
                if !stop.load(Ordering::Relaxed) {
                    let buf: Vec<f32> = data.iter().map(|&v| (v as f32 / 128.0) - 1.0).collect();
                    let _ = tx.try_send(buf);
                }
            },
            err_fn,
            None,
        ),
        _ => device.build_input_stream(
            config,
            move |data: &[f32], _| {
                if !stop.load(Ordering::Relaxed) {
                    let _ = tx.try_send(data.to_vec());
                }
            },
            err_fn,
            None,
        ),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ring::PcmRing;

    #[test]
    fn decode_s16le_preserves_alignment_across_odd_byte_reads() {
        let samples: Vec<i16> = (-120..120).map(|i| i * 250).collect();
        let mut raw = Vec::with_capacity(samples.len() * 2);
        for &s in &samples {
            raw.extend_from_slice(&s.to_le_bytes());
        }

        let mut carry = None;
        let mut chunk_out = Vec::new();
        let mut decoded = Vec::new();
        let pattern = [1usize, 1, 3, 5, 1, 2, 7, 1, 9, 4];
        let mut pos = 0usize;
        let mut idx = 0usize;
        while pos < raw.len() {
            let take = pattern[idx % pattern.len()].min(raw.len() - pos);
            decode_s16le_chunk(&raw[pos..pos + take], &mut carry, &mut chunk_out);
            decoded.extend_from_slice(&chunk_out);
            pos += take;
            idx += 1;
        }

        assert!(carry.is_none());
        assert_eq!(decoded.len(), samples.len());
        for (got, &orig) in decoded.iter().zip(samples.iter()) {
            let expected = orig as f32 / 32768.0;
            assert!((got - expected).abs() < 1e-6);
        }
    }

    #[test]
    fn track_state_handles_normal_pad_and_clamps_sleep_gap_over_10s() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("track.opus");
        let writer = OpusTrackWriter::create(&path, 64).unwrap();
        let start = Instant::now();
        let mut state = TrackState::new(writer, OPUS_SAMPLE_RATE, start);
        let ring = PcmRing::new(OPUS_SAMPLE_RATE);

        // 1. Первая секунда аудио (48000 сэмплов)
        let one_sec = vec![0.1f32; OPUS_SAMPLE_RATE as usize];
        state.ingest(
            &one_sec,
            1,
            start,
            start + Duration::from_secs(1),
            Some(&ring),
        );
        let dur1 = state.writer.as_ref().unwrap().duration_s();
        assert!((dur1 - 1.0).abs() < 0.02);

        // 2. Короткий разрыв 0.8 с (< 10 с): должна долиться тишина и в Opus, и в PcmRing
        let chunk_100ms = vec![0.1f32; OPUS_SAMPLE_RATE as usize / 10];
        state.ingest(
            &chunk_100ms,
            1,
            start,
            start + Duration::from_millis(1900),
            Some(&ring),
        );
        let dur2 = state.writer.as_ref().unwrap().duration_s();
        assert!((dur2 - 1.9).abs() < 0.05, "expected ~1.9s, got {dur2}");
        let (_, ring_cursor) = ring.read_since(0);
        let ring_s = ring_cursor as f64 / crate::ring::LIVE_SAMPLE_RATE as f64;
        assert!(
            (ring_s - dur2).abs() < 0.05,
            "PcmRing ({ring_s}s) drifted from Opus ({dur2}s)"
        );

        // 3. Скачок часов на 120 с (сон ОС > 10 с): НЕ должен доливать 30-секундные блоки тишины
        state.ingest(
            &chunk_100ms,
            1,
            start,
            start + Duration::from_millis(122_000),
            Some(&ring),
        );
        let dur3 = state.writer.as_ref().unwrap().duration_s();
        assert!(
            (dur3 - 2.0).abs() < 0.05,
            "Sleep gap > 10s should adjust clock_offset_s instead of padding silence; got {dur3}s"
        );
        assert!(state.clock_offset_s > 119.0);
    }

    #[test]
    fn track_writer_exits_promptly_on_writer_stop_even_when_tx_is_still_open() {
        // Регрессионный тест на cpal 0.15 CoreAudio deadlock:
        // даже если аудиопоток ОС не закрыл sender `tx`, `writer_stop` обязан завершить
        // поток записи Opus за < 500 мс и не зависнуть навечно в `rx.recv()`.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mic.opus");
        let writer = OpusTrackWriter::create(&path, 64).unwrap();
        let start = Instant::now();
        let state = Arc::new(Mutex::new(TrackState::new(writer, OPUS_SAMPLE_RATE, start)));
        let meters = Arc::new(LevelMeter::new());
        let tap = Arc::new(PcmTap {
            mic: PcmRing::new(OPUS_SAMPLE_RATE),
            sys: PcmRing::new(OPUS_SAMPLE_RATE),
        });
        let writer_stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel::<Vec<f32>>(16);

        let handle = spawn_track_writer(
            rx,
            1,
            Arc::clone(&state),
            Arc::clone(&meters),
            Arc::clone(&tap),
            start,
            true,
            Arc::clone(&writer_stop),
        );

        // Отправляем 100 мс звука
        tx.send(vec![0.15f32; OPUS_SAMPLE_RATE as usize / 10]).unwrap();
        thread::sleep(Duration::from_millis(60));

        // Сигналим остановку, НАМЕРЕННО удерживая `_kept_tx = tx` открытым
        let t0 = Instant::now();
        writer_stop.store(true, Ordering::SeqCst);
        let _kept_tx = tx;
        handle.join().expect("writer thread panicked");
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "writer thread hung for {:?} when tx was kept open",
            t0.elapsed()
        );

        let dur = state.lock().unwrap().writer.as_ref().unwrap().duration_s();
        assert!(dur >= 0.08, "expected written audio >= 0.08s, got {dur}");
    }

    #[test]
    fn create_unique_folder_appends_numeric_suffix_on_collision() {
        let dir = tempfile::tempdir().unwrap();
        let now = Local::now();
        let (id1, p1) = create_unique_folder(dir.path(), now).unwrap();
        let (id2, p2) = create_unique_folder(dir.path(), now).unwrap();
        let (id3, p3) = create_unique_folder(dir.path(), now).unwrap();
        assert_ne!(id1, id2);
        assert_eq!(id2, format!("{id1}_2"));
        assert_eq!(id3, format!("{id1}_3"));
        assert!(p1.is_dir() && p2.is_dir() && p3.is_dir());
    }
}
