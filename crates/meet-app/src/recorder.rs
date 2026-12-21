//! Управление живой записью встреч, живой расшифровкой (из PCM ring-buffer),
//! живым чатом HUD и детектором звонков в настольном приложении Meet 1.0.

use crate::commands::{wait_for_consent, ConsentMap};
use crate::jobs::JobManager;
use crate::screen::{
    capture_screen_to_file, compute_dhash_64, hamming_distance, save_slides_manifest,
    SLIDE_DHASH_THRESHOLD,
};
use meet_audio::{
    CallWatcherRunner, FinishedRecording, RecordingConfig, RecordingSession, RecordingSnapshot,
    WatcherAction, WatcherConfig, WatcherSnapshot, LIVE_SAMPLE_RATE,
};
use meet_core::paths::write_atomic;
use meet_core::{AgendaItem, AppPaths, ChatEntry, Settings, SlideCapture, SpeakerBriefing};
use meet_llm::{
    append_chat_entry, apply_agenda_updates, check_live_agenda, clear_chat,
    is_voice_addressing_assistant, is_voice_asking_to_see_screen, load_chat, match_voice_button,
    run_participant_turn_with_user_cb, update_live_summary, AssistantStreamEvent, LiveSummaryState,
    LiveTranscriptLine, LlmConfig, ParticipantInput,
};
use meet_ml::asr::AsrEngine;
use meet_store::Store;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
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
    live_asr_active: Arc<AtomicBool>,
    active_pcm_tap: Arc<Mutex<Option<Arc<meet_audio::PcmTap>>>>,
    rec_wake: Arc<(Mutex<u64>, Condvar)>,
    live_chat_mem: Arc<Mutex<Vec<ChatEntry>>>,
    live_summary: Arc<Mutex<LiveSummaryState>>,
    live_dnd: Arc<AtomicBool>,
    live_yolo: Arc<AtomicBool>,
    live_notes: Arc<Mutex<Vec<String>>>,
    live_agent_seen: Arc<Mutex<usize>>,
    live_summary_seen: Arc<Mutex<usize>>,
    live_last_seg_at: Arc<Mutex<Option<Instant>>>,
    live_turn_lock: Arc<Mutex<()>>,
    live_summary_lock: Arc<Mutex<()>>,
    live_slides: Arc<Mutex<Vec<SlideCapture>>>,
    live_slides_temp_dir: Arc<Mutex<Option<PathBuf>>>,
    live_last_slide_hash: Arc<Mutex<Option<u64>>>,
    live_auto_slides: Arc<AtomicBool>,
    live_briefings: Arc<Mutex<Vec<SpeakerBriefing>>>,
    live_briefed_speakers: Arc<Mutex<HashSet<String>>>,
    live_agenda: Arc<Mutex<Vec<AgendaItem>>>,
    live_agenda_seen: Arc<Mutex<usize>>,
    live_agenda_lock: Arc<Mutex<()>>,
    session_gen: Arc<AtomicU64>,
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
        let initial_auto_slides = settings
            .read()
            .map(|s| s.recording.auto_slides)
            .unwrap_or(false);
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
            live_asr_active: Arc::new(AtomicBool::new(false)),
            active_pcm_tap: Arc::new(Mutex::new(None)),
            rec_wake: Arc::new((Mutex::new(0u64), Condvar::new())),
            live_chat_mem: Arc::new(Mutex::new(Vec::new())),
            live_summary: Arc::new(Mutex::new(LiveSummaryState::default())),
            live_dnd: Arc::new(AtomicBool::new(false)),
            live_yolo: Arc::new(AtomicBool::new(false)),
            live_notes: Arc::new(Mutex::new(Vec::new())),
            live_agent_seen: Arc::new(Mutex::new(0)),
            live_summary_seen: Arc::new(Mutex::new(0)),
            live_last_seg_at: Arc::new(Mutex::new(None)),
            live_turn_lock: Arc::new(Mutex::new(())),
            live_summary_lock: Arc::new(Mutex::new(())),
            live_slides: Arc::new(Mutex::new(Vec::new())),
            live_slides_temp_dir: Arc::new(Mutex::new(None)),
            live_last_slide_hash: Arc::new(Mutex::new(None)),
            live_auto_slides: Arc::new(AtomicBool::new(initial_auto_slides)),
            live_briefings: Arc::new(Mutex::new(Vec::new())),
            live_briefed_speakers: Arc::new(Mutex::new(HashSet::new())),
            live_agenda: Arc::new(Mutex::new(Vec::new())),
            live_agenda_seen: Arc::new(Mutex::new(0)),
            live_agenda_lock: Arc::new(Mutex::new(())),
            session_gen: Arc::new(AtomicU64::new(0)),
            pending_consents,
        });

        // Фоновый поток телеметрии уровней (~5 Гц только пока идёт запись и есть видимые окна),
        // таймера в Menu Bar macOS и автозавершения записи при длительной тишине.
        // В простое поток полностью спит на Condvar (0 пробуждений/с).
        let weak = Arc::downgrade(&mgr);
        thread::spawn(move || {
            let mut last_tray_sec: u64 = u64::MAX;
            let mut auto_stop_gen: u64 = 0;
            loop {
                let Some(this) = weak.upgrade() else {
                    break;
                };
                let snap = {
                    let Ok(g) = this.session.lock() else {
                        this.wait_rec_wake(Duration::from_millis(200));
                        continue;
                    };
                    g.as_ref().map(RecordingSession::snapshot)
                };
                if let Some(snap) = snap {
                    this.emit_levels_to_visible(&snap);
                    let sec = snap.elapsed_s.max(0.0) as u64;
                    if sec != last_tray_sec {
                        last_tray_sec = sec;
                        this.update_tray_elapsed(Some(sec));
                    }

                    // Автозавершение при длительной тишине на обеих дорожках
                    let silence_limit_min = this
                        .settings
                        .read()
                        .map(|s| s.recording.auto_stop_silence_minutes)
                        .unwrap_or(0);
                    if silence_limit_min > 0 {
                        let cur_gen = this.session_gen.load(Ordering::Relaxed);
                        let limit_s = f64::from(silence_limit_min) * 60.0;
                        if cur_gen != auto_stop_gen
                            && snap.elapsed_s >= 60.0
                            && snap.silent_for_s >= limit_s
                        {
                            auto_stop_gen = cur_gen;
                            info!(
                                elapsed_s = snap.elapsed_s,
                                silent_for_s = snap.silent_for_s,
                                limit_min = silence_limit_min,
                                "Автозавершение записи: тишина на дорожках превысила порог"
                            );
                            let this_stop = Arc::clone(&this);
                            thread::spawn(move || {
                                if let Ok(finished) =
                                    this_stop.stop_recording_inner(false, false, false)
                                {
                                    if !finished.discarded {
                                        this_stop.send_notification(
                                            "Запись завершена",
                                            &format!(
                                                "На дорожках не было речи {silence_limit_min} мин — встреча сохранена."
                                            ),
                                        );
                                    }
                                }
                            });
                        }
                    }
                    this.wait_rec_wake(Duration::from_millis(200));
                } else {
                    if last_tray_sec != u64::MAX {
                        last_tray_sec = u64::MAX;
                        this.update_tray_elapsed(None);
                    }
                    let wake = Arc::clone(&this.rec_wake);
                    let guard = wake.0.lock().unwrap_or_else(|e| e.into_inner());
                    if !this.is_recording() {
                        drop(this);
                        drop(wake.1.wait(guard));
                    }
                }
            }
        });

        // Фоновый поток живого агента-участника (голосовые кнопки, прямое голосовое обращение,
        // проактивные реплики по паузе и инкрементальная живая сводка).
        let weak_agent = Arc::downgrade(&mgr);
        thread::spawn(move || {
            const VOICE_BUTTON_PAUSE_S: f64 = 1.4;
            const VOICE_REQUEST_PAUSE_S: f64 = 1.8;
            const VOICE_BUTTON_TTL_S: f64 = 30.0;
            const PAUSE_S: f64 = 3.5;
            const MIN_GAP_S: f64 = 6.0;
            const MAX_INTERVAL_S: f64 = 22.0;
            const MERGE_WINDOW_S: f64 = 12.0;
            const SUMMARY_INTERVAL_S: f64 = 60.0;
            const SUMMARY_MIN_NEW_SEGS: usize = 6;
            const AGENDA_INTERVAL_S: f64 = 35.0;
            const AGENDA_MIN_NEW_SEGS: usize = 4;

            let mut last_gen: u64 = 0;
            let mut last_turn_at = Instant::now() - Duration::from_secs(60);
            let mut last_say_at = Instant::now() - Duration::from_secs(60);
            let mut last_summary_at = Instant::now() - Duration::from_secs(120);
            let mut last_agenda_at = Instant::now() - Duration::from_secs(60);
            let mut consecutive_fails: u32 = 0;
            let mut has_said_in_session = false;
            let mut fail_notified = false;
            let mut auth_paused = false;
            let mut last_llm_sig = (String::new(), Option::<String>::None, Option::<String>::None);
            let mut last_dnd = false;

            loop {
                let Some(this) = weak_agent.upgrade() else {
                    break;
                };
                if !this.is_recording() {
                    let wake = Arc::clone(&this.rec_wake);
                    let guard = wake.0.lock().unwrap_or_else(|e| e.into_inner());
                    if !this.is_recording() {
                        drop(this);
                        drop(wake.1.wait(guard));
                    }
                    continue;
                }

                // При старте новой записи, смене провайдера/прокси/URL или ручном снятии паузы (DND)
                // сбрасываем паузу по авторизации
                let cur_sig = this
                    .settings
                    .read()
                    .map(|s| {
                        (
                            s.llm.provider.clone(),
                            s.llm.proxy.clone(),
                            s.llm.openai_base_url.clone(),
                        )
                    })
                    .unwrap_or_default();
                let cur_dnd = this.live_dnd.load(Ordering::Relaxed);
                let cur_gen = this.session_gen.load(Ordering::Relaxed);
                if cur_gen != last_gen {
                    last_gen = cur_gen;
                    last_turn_at = Instant::now() - Duration::from_secs(60);
                    last_say_at = Instant::now() - Duration::from_secs(60);
                    last_summary_at = Instant::now() - Duration::from_secs(120);
                    last_agenda_at = Instant::now() - Duration::from_secs(60);
                    consecutive_fails = 0;
                    has_said_in_session = false;
                    fail_notified = false;
                    auth_paused = false;
                    last_llm_sig = cur_sig;
                    last_dnd = cur_dnd;
                } else if cur_sig != last_llm_sig || (last_dnd && !cur_dnd) {
                    last_llm_sig = cur_sig;
                    last_dnd = cur_dnd;
                    auth_paused = false;
                    consecutive_fails = 0;
                    fail_notified = false;
                } else {
                    last_dnd = cur_dnd;
                }

                if cur_dnd || auth_paused {
                    let wake = Arc::clone(&this.rec_wake);
                    let guard = wake.0.lock().unwrap_or_else(|e| e.into_inner());
                    if this.is_recording() && (this.live_dnd.load(Ordering::Relaxed) || auth_paused)
                    {
                        drop(this);
                        drop(wake.1.wait(guard));
                    }
                    continue;
                }
                // Если провайдер падает 3 раза подряд, снижаем частоту до 60 с, чтобы не спамить ошибками
                if consecutive_fails >= 3 && last_turn_at.elapsed().as_secs_f64() < 60.0 {
                    this.wait_rec_wake(Duration::from_millis(500));
                    continue;
                }

                let (total_segs, seen_segs, new_segs) = {
                    let seen = this.live_agent_seen.lock().map(|g| *g).unwrap_or(0);
                    let segs = this
                        .live_segments
                        .lock()
                        .map(|g| {
                            let len = g.len();
                            let slice = if seen < len {
                                g[seen..].to_vec()
                            } else {
                                Vec::new()
                            };
                            (len, slice)
                        })
                        .unwrap_or((0, Vec::new()));
                    (segs.0, seen, segs.1)
                };
                let last_seg_at = this.live_last_seg_at.lock().ok().and_then(|g| *g);

                // 1. Обработка новых реплик: сначала голосовые кнопки и прямое голосовое обращение,
                // затем спокойный проактивный ход.
                if total_segs > seen_segs && !new_segs.is_empty() {
                    let silence_s = last_seg_at
                        .map(|t| t.elapsed().as_secs_f64())
                        .unwrap_or(0.0);
                    let (voice_buttons_enabled, wake_words) = this
                        .settings
                        .read()
                        .map(|s| (s.assist.voice_buttons, s.assist.wake_words.clone()))
                        .unwrap_or_else(|_| (true, Vec::new()));

                    // Собираем последние реплики пользователя с микрофона (включая склейку микропауз)
                    let recent_mic_texts: Vec<&str> = new_segs
                        .iter()
                        .filter(|s| s.track == "mic")
                        .map(|s| s.text.trim())
                        .filter(|t| !t.is_empty())
                        .collect();
                    let last_mic_text = recent_mic_texts.last().copied().unwrap_or("");
                    let combined_mic_text = if recent_mic_texts.len() >= 2 {
                        let tail = &recent_mic_texts[recent_mic_texts.len().saturating_sub(2)..];
                        tail.join(" ")
                    } else {
                        last_mic_text.to_string()
                    };

                    // 1a. Голосовое нажатие кнопки под свежим сообщением ассистента (<= 30 с)
                    let matched_button = if voice_buttons_enabled
                        && !last_mic_text.is_empty()
                        && silence_s >= VOICE_BUTTON_PAUSE_S
                    {
                        this.recent_live_buttons(VOICE_BUTTON_TTL_S).and_then(|btns| {
                            match_voice_button(last_mic_text, &btns)
                                .or_else(|| match_voice_button(&combined_mic_text, &btns))
                        })
                    } else {
                        None
                    };

                    // 1b. Прямое голосовое обращение («Ассистент, …», «Мит, …», «Агент, …» или wake_words)
                    let direct_voice_req = if matched_button.is_none()
                        && !combined_mic_text.is_empty()
                        && silence_s >= VOICE_REQUEST_PAUSE_S
                    {
                        if is_voice_addressing_assistant(last_mic_text, &wake_words) {
                            Some(last_mic_text.to_string())
                        } else if is_voice_addressing_assistant(&combined_mic_text, &wake_words) {
                            Some(combined_mic_text.clone())
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                    let planned_input = if let Some(label) = matched_button {
                        info!(button = %label, "Живой ассистент: голосовое нажатие кнопки");
                        Some(ParticipantInput::ButtonClick {
                            label,
                            via_voice: true,
                        })
                    } else if let Some(text) = direct_voice_req {
                        let mut attachments = Vec::new();
                        if is_voice_asking_to_see_screen(&text) {
                            let caption: String = text.chars().take(80).collect();
                            match this.capture_live_slide(true, Some(caption)) {
                                Ok((slide, path)) => {
                                    info!(
                                        slide = %slide.filename,
                                        "Живое зрение: снимок экрана приложен к голосовому запросу"
                                    );
                                    attachments.push(path);
                                }
                                Err(e) => {
                                    warn!(error = %e, "Не удалось снять экран по голосовому запросу");
                                }
                            }
                        }
                        info!(
                            with_screen = !attachments.is_empty(),
                            "Живой ассистент: прямое голосовое обращение"
                        );
                        Some(ParticipantInput::VoiceRequest { text, attachments })
                    } else {
                        let since_turn = last_turn_at.elapsed().as_secs_f64();
                        let since_say = last_say_at.elapsed().as_secs_f64();
                        let ready_by_pause = silence_s >= PAUSE_S && since_turn >= MIN_GAP_S;
                        let ready_by_interval = since_turn >= MAX_INTERVAL_S;
                        if (ready_by_pause || ready_by_interval)
                            && (!has_said_in_session || since_say >= MERGE_WINDOW_S)
                        {
                            Some(ParticipantInput::Proactive)
                        } else {
                            None
                        }
                    };

                    if let Some(input) = planned_input {
                        let is_proactive = matches!(input, ParticipantInput::Proactive);
                        if let Ok(_guard) = this.live_turn_lock.try_lock() {
                            last_turn_at = Instant::now();
                            this.emit_event("live:proactive_thinking", &true);
                            let res = this.execute_participant_turn_locked(input);
                            this.emit_event("live:proactive_thinking", &false);
                            match res {
                                Ok(entries) => {
                                    consecutive_fails = 0;
                                    fail_notified = false;
                                    if !entries.is_empty() {
                                        last_say_at = Instant::now();
                                        has_said_in_session = true;
                                    }
                                }
                                Err(e) => {
                                    consecutive_fails = consecutive_fails.saturating_add(1);
                                    warn!(
                                        error = %e,
                                        proactive = is_proactive,
                                        "Ход живого ассистента не удался"
                                    );
                                    if meet_llm::is_auth_error(&e) {
                                        auth_paused = true;
                                        if !fail_notified {
                                            fail_notified = true;
                                            this.push_live_system_note(&format!(
                                                "Фоновый ассистент приостановлен: {e}"
                                            ));
                                        }
                                    } else if (!is_proactive || consecutive_fails >= 3)
                                        && !fail_notified
                                    {
                                        fail_notified = true;
                                        this.push_live_system_note(&format!(
                                            "Живой ассистент не получил ответ от ИИ ({e}). Проверьте провайдера в настройках."
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }

                // 2. Спокойное обновление структурированной сводки раз в ~60 с речи (не засоряет чат)
                let summary_seen = this.live_summary_seen.lock().map(|g| *g).unwrap_or(0);
                if !auth_paused
                    && !this.live_dnd.load(Ordering::Relaxed)
                    && total_segs >= summary_seen + SUMMARY_MIN_NEW_SEGS
                    && last_summary_at.elapsed().as_secs_f64() >= SUMMARY_INTERVAL_S
                {
                    last_summary_at = Instant::now();
                    if let Err(e) = this.refresh_live_summary() {
                        warn!(error = %e, "Фоновое обновление живой сводки не удалось");
                        if meet_llm::is_auth_error(&e) {
                            auth_paused = true;
                            if !fail_notified {
                                fail_notified = true;
                                this.push_live_system_note(&format!(
                                    "Фоновый ассистент и сводка приостановлены: {e}"
                                ));
                            }
                        }
                    }
                }

                // 3. Автовычёркивание пунктов живой повестки раз в ~35 с при наличии открытых пунктов
                let has_open_agenda = !auth_paused
                    && !this.live_dnd.load(Ordering::Relaxed)
                    && this
                        .live_agenda
                        .lock()
                        .map(|g| g.iter().any(|a| !a.done))
                        .unwrap_or(false);
                if has_open_agenda {
                    let agenda_seen = this.live_agenda_seen.lock().map(|g| *g).unwrap_or(0);
                    if total_segs >= agenda_seen + AGENDA_MIN_NEW_SEGS
                        && last_agenda_at.elapsed().as_secs_f64() >= AGENDA_INTERVAL_S
                    {
                        last_agenda_at = Instant::now();
                        if let Err(e) = this.refresh_live_agenda() {
                            warn!(error = %e, "Фоновая проверка живой повестки не удалась");
                            if meet_llm::is_auth_error(&e) {
                                auth_paused = true;
                                if !fail_notified {
                                    fail_notified = true;
                                    this.push_live_system_note(&format!(
                                        "Фоновый ассистент приостановлен: {e}"
                                    ));
                                }
                            }
                        }
                    }
                }
                this.wait_rec_wake(Duration::from_millis(500));
            }
        });

        // Фоновый поток автозахвата слайдов экрана (раз в 10 с, если включён `auto_slides`).
        // В простое полностью спит на Condvar (0 пробуждений/с).
        let weak_slides = Arc::downgrade(&mgr);
        thread::spawn(move || {
            loop {
                let Some(this) = weak_slides.upgrade() else {
                    break;
                };
                if !this.is_recording() || !this.live_auto_slides.load(Ordering::Relaxed) {
                    let wake = Arc::clone(&this.rec_wake);
                    let guard = wake.0.lock().unwrap_or_else(|e| e.into_inner());
                    if !this.is_recording() || !this.live_auto_slides.load(Ordering::Relaxed) {
                        drop(this);
                        drop(wake.1.wait(guard));
                    }
                    continue;
                }
                this.wait_rec_wake(Duration::from_secs(10));
                if this.is_recording() && this.live_auto_slides.load(Ordering::Relaxed) {
                    let _ = this.maybe_capture_auto_slide();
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
                    if let Err(e) = this.start_recording_inner(title, false, true, Some(app), true) {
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
                    let _ = this.stop_recording_inner(false, skip_auto_transcribe, true);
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
        self.wake_rec_threads();
        self.sync_tray();
    }

    fn wake_rec_threads(&self) {
        let (lock, cv) = &*self.rec_wake;
        if let Ok(mut g) = lock.lock() {
            *g = g.wrapping_add(1);
            cv.notify_all();
        }
    }

    fn wait_rec_wake(&self, dur: Duration) {
        let (lock, cv) = &*self.rec_wake;
        let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        drop(cv.wait_timeout(guard, dur));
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

    pub fn live_summary(&self) -> LiveSummaryState {
        self.live_summary
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn live_dnd(&self) -> bool {
        self.live_dnd.load(Ordering::Relaxed)
    }

    pub fn set_live_dnd(&self, dnd: bool) {
        self.live_dnd.store(dnd, Ordering::SeqCst);
        self.emit_event("live:dnd_updated", &dnd);
        if !dnd && self.is_recording() && !self.live_asr_active.swap(true, Ordering::SeqCst) {
            let tap_opt = self.active_pcm_tap.lock().ok().and_then(|g| g.clone());
            if let Some(pcm_tap) = tap_opt {
                let (models_dir, voices_dir, preset, language, owner_name, voice_threshold, mic_dedupe) = {
                    let s = self.settings.read().unwrap();
                    (
                        s.models_dir(&self.paths),
                        s.voices_dir(&self.paths),
                        s.asr.preset.clone(),
                        s.asr.language.clone(),
                        s.asr.owner_name.clone(),
                        s.asr.voice_threshold,
                        s.asr.mic_dedupe,
                    )
                };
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
            } else {
                self.live_asr_active.store(false, Ordering::SeqCst);
            }
        }
        self.wake_rec_threads();
    }

    pub fn live_yolo(&self) -> bool {
        self.live_yolo.load(Ordering::Relaxed)
    }

    /// Уведомить активную живую сессию о переключении режима прав (`readonly` / `confirm` / `auto`).
    pub fn notify_autonomy_changed(&self, new_autonomy: &str) {
        let has_live_chat = self
            .live_chat_mem
            .lock()
            .map(|g| !g.is_empty())
            .unwrap_or(false)
            || self.is_recording();
        if !has_live_chat {
            return;
        }
        let (note_for_agent, note_for_chat) = match new_autonomy.trim().to_ascii_lowercase().as_str() {
            "auto" => (
                "Пользователь переключил права ассистента на «Авто» (чтение, создание и редактирование файлов, запуск команд и MCP разрешены; прежние ограничения «только чтение» сняты).",
                "Права ассистента переключены на «Авто»: редактирование файлов и команды разрешены.",
            ),
            "confirm" => (
                "Пользователь переключил права ассистента на «С подтверждением» (чтение свободно, для изменений файлов и команд вызывай инструмент — Meet покажет карточку подтверждения; прежние ограничения «только чтение» сняты).",
                "Права ассистента переключены на «С подтверждением»: изменения файлов и команды пойдут через карточку подтверждения.",
            ),
            _ => (
                "Пользователь переключил права ассистента на «Только чтение» (файлы не менять, команды не запускать).",
                "Права ассистента переключены на «Только чтение».",
            ),
        };
        if let Ok(mut notes) = self.live_notes.lock() {
            notes.push(note_for_agent.to_string());
        }
        self.push_live_system_note(note_for_chat);
    }

    /// Включить или выключить сессионный режим YOLO (действует только до конца текущей встречи,
    /// в настройки на диске не записывается).
    pub fn set_live_yolo(&self, on: bool) -> bool {
        let prev = self.live_yolo.swap(on, Ordering::SeqCst);
        if prev != on {
            if on {
                info!("Живой ассистент: включён режим YOLO до конца встречи");
                self.push_live_system_note(
                    "Включён режим YOLO до конца встречи: по вашим просьбам в чате или голосом ассистент может редактировать файлы и запускать команды без подтверждения. Чужие реплики и закрытые папки остаются под защитой.",
                );
            } else {
                info!("Живой ассистент: режим YOLO выключен");
                self.push_live_system_note("Режим YOLO выключен.");
            }
        }
        self.emit_event("live:yolo_updated", &on);
        on
    }

    // ── Зрение и автослайды экрана ────────────────────────────────────────

    /// Текущая папка для хранения слайдов активной встречи (или временная папка).
    pub fn active_slides_dir(&self) -> Option<PathBuf> {
        if let Some(folder) = self.active_folder() {
            return Some(folder.join("slides"));
        }
        if let Ok(mut g) = self.live_slides_temp_dir.lock() {
            if let Some(ref d) = *g {
                return Some(d.clone());
            }
            let tmp = std::env::temp_dir().join(format!(
                "meet-live-slides-{}",
                Uuid::new_v4().simple()
            ));
            let _ = std::fs::create_dir_all(&tmp);
            *g = Some(tmp.clone());
            return Some(tmp);
        }
        None
    }

    pub fn slides_dir_for(&self, id: &str) -> Option<PathBuf> {
        let active_id = self.snapshot().id;
        if active_id.as_deref() == Some(id) {
            return self.active_slides_dir();
        }
        None
    }

    pub fn live_slides(&self) -> Vec<SlideCapture> {
        self.live_slides
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn live_auto_slides(&self) -> bool {
        self.live_auto_slides.load(Ordering::Relaxed)
    }

    pub fn set_live_auto_slides(&self, on: bool) -> bool {
        self.live_auto_slides.store(on, Ordering::SeqCst);
        self.emit_event("live:auto_slides_updated", &on);
        self.wake_rec_threads();
        on
    }

    /// Сделать снимок экрана (ручной или по голосовому запросу) и сохранить в ленту слайдов.
    pub fn capture_live_slide(
        &self,
        manual: bool,
        caption: Option<String>,
    ) -> Result<(SlideCapture, PathBuf), String> {
        let slides_dir = self
            .active_slides_dir()
            .ok_or_else(|| "Не удалось определить папку для слайдов".to_string())?;
        let at_s = self.snapshot().elapsed_s.max(0.0);
        let idx = self.live_slides.lock().map(|g| g.len() + 1).unwrap_or(1);
        let sec_int = at_s.round() as u64;
        let filename = format!("slide_{idx:03}_{sec_int}s.png");
        let out_path = slides_dir.join(&filename);
        capture_screen_to_file(&out_path)?;

        if let Some(h) = compute_dhash_64(&out_path) {
            if let Ok(mut last_h) = self.live_last_slide_hash.lock() {
                *last_h = Some(h);
            }
        }

        let slide = SlideCapture {
            id: Uuid::new_v4().simple().to_string(),
            filename,
            at_s,
            manual,
            caption: caption
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty()),
        };

        let all_slides = {
            let mut g = self.live_slides.lock().map_err(|_| "Mutex poisoned".to_string())?;
            g.push(slide.clone());
            g.clone()
        };
        let _ = save_slides_manifest(&slides_dir, &all_slides);
        self.emit_event("live:slide_captured", &slide);
        Ok((slide, out_path))
    }

    /// Автоматическая проверка смены слайда на экране по 64-битному dHash.
    fn maybe_capture_auto_slide(&self) -> Result<Option<SlideCapture>, String> {
        let slides_dir = match self.active_slides_dir() {
            Some(d) => d,
            None => return Ok(None),
        };
        let probe_path = slides_dir.join(".probe_screen.png");
        if let Err(e) = capture_screen_to_file(&probe_path) {
            warn!(error = %e, "Автослайд: не удалось снять экран");
            return Err(e);
        }
        let Some(hash) = compute_dhash_64(&probe_path) else {
            let _ = std::fs::remove_file(&probe_path);
            return Ok(None);
        };
        let should_keep = {
            let mut last_h = self
                .live_last_slide_hash
                .lock()
                .map_err(|_| "Mutex poisoned".to_string())?;
            match *last_h {
                None => {
                    *last_h = Some(hash);
                    true
                }
                Some(prev) => {
                    if hamming_distance(prev, hash) >= SLIDE_DHASH_THRESHOLD {
                        *last_h = Some(hash);
                        true
                    } else {
                        false
                    }
                }
            }
        };
        if !should_keep {
            let _ = std::fs::remove_file(&probe_path);
            return Ok(None);
        }

        let at_s = self.snapshot().elapsed_s.max(0.0);
        let idx = self.live_slides.lock().map(|g| g.len() + 1).unwrap_or(1);
        let sec_int = at_s.round() as u64;
        let filename = format!("slide_{idx:03}_{sec_int}s.png");
        let final_path = slides_dir.join(&filename);
        if std::fs::rename(&probe_path, &final_path).is_err() {
            let _ = std::fs::copy(&probe_path, &final_path);
            let _ = std::fs::remove_file(&probe_path);
        }

        let slide = SlideCapture {
            id: Uuid::new_v4().simple().to_string(),
            filename,
            at_s,
            manual: false,
            caption: None,
        };
        let all_slides = {
            let mut g = self.live_slides.lock().map_err(|_| "Mutex poisoned".to_string())?;
            g.push(slide.clone());
            g.clone()
        };
        let _ = save_slides_manifest(&slides_dir, &all_slides);
        self.emit_event("live:slide_captured", &slide);
        info!(slide = %slide.filename, at_s = slide.at_s, "Автослайд: сохранён новый экран");
        Ok(Some(slide))
    }

    // ── Брифинг по голосу ─────────────────────────────────────────────────

    pub fn live_briefings(&self) -> Vec<SpeakerBriefing> {
        self.live_briefings
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    // ── Живая повестка встречи ────────────────────────────────────────────

    pub fn live_agenda(&self) -> Vec<AgendaItem> {
        self.live_agenda
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn set_live_agenda(&self, items: Vec<AgendaItem>) -> Result<Vec<AgendaItem>, String> {
        let normalized: Vec<AgendaItem> = items
            .into_iter()
            .filter_map(|mut item| {
                let text = item.text.trim().to_string();
                if text.is_empty() {
                    return None;
                }
                item.text = text;
                if item.id.trim().is_empty() {
                    item.id = format!("a_{}", &Uuid::new_v4().simple().to_string()[..8]);
                }
                Some(item)
            })
            .collect();
        if let Ok(mut g) = self.live_agenda.lock() {
            *g = normalized.clone();
        }
        self.persist_live_agenda(&normalized);
        self.emit_event("live:agenda_updated", &normalized);
        Ok(normalized)
    }

    pub fn toggle_live_agenda_item(&self, id: &str, done: bool) -> Result<Vec<AgendaItem>, String> {
        let at_s = self.snapshot().elapsed_s.max(0.0);
        let updated = {
            let mut g = self
                .live_agenda
                .lock()
                .map_err(|_| "Mutex poisoned".to_string())?;
            for item in g.iter_mut() {
                if item.id == id {
                    item.done = done;
                    if done && item.at_s.is_none() && self.is_recording() {
                        item.at_s = Some(at_s);
                    }
                    if !done {
                        item.at_s = None;
                    }
                }
            }
            g.clone()
        };
        self.persist_live_agenda(&updated);
        self.emit_event("live:agenda_updated", &updated);
        Ok(updated)
    }

    fn persist_live_agenda(&self, items: &[AgendaItem]) {
        if let Some(dir) = self.active_folder() {
            if let Ok(bytes) = serde_json::to_vec_pretty(items) {
                let _ = write_atomic(&dir.join("agenda.json"), &bytes);
            }
        }
    }

    /// Автоматически проверить открытые пункты повестки по новым репликам встречи.
    fn refresh_live_agenda(&self) -> Result<(), String> {
        let Ok(_guard) = self.live_agenda_lock.try_lock() else {
            return Ok(());
        };
        let agenda_snap = self.live_agenda();
        if !agenda_snap.iter().any(|a| !a.done) {
            return Ok(());
        }
        let seen = self.live_agenda_seen.lock().map(|g| *g).unwrap_or(0);
        let segs = self.live_segments();
        if segs.len() <= seen {
            return Ok(());
        }
        let new_lines: Vec<LiveTranscriptLine> = segs[seen..]
            .iter()
            .map(|s| LiveTranscriptLine {
                start_s: s.start,
                speaker: s.speaker.clone(),
                text: s.text.clone(),
                track: s.track.clone(),
            })
            .collect();
        let fallback_at_s = segs.last().map(|s| s.start).unwrap_or(0.0);
        let cfg = {
            let s = self.settings.read().unwrap();
            LlmConfig::from(&s.llm)
        };

        let updates = check_live_agenda(&agenda_snap, &new_lines, &cfg).map_err(|e| e.to_string())?;
        if let Ok(mut g) = self.live_agenda_seen.lock() {
            *g = (*g).max(segs.len());
        }
        if updates.is_empty() {
            return Ok(());
        }

        let (closed_titles, updated_agenda) = {
            let mut g = self
                .live_agenda
                .lock()
                .map_err(|_| "Mutex poisoned".to_string())?;
            let closed = apply_agenda_updates(&mut g, &updates, fallback_at_s);
            (closed, g.clone())
        };
        if !closed_titles.is_empty() {
            self.persist_live_agenda(&updated_agenda);
            self.emit_event("live:agenda_updated", &updated_agenda);
            if let Ok(mut notes) = self.live_notes.lock() {
                notes.push(format!(
                    "По повестке закрыты пункты: {}",
                    closed_titles.join("; ")
                ));
            }
            info!(closed = ?closed_titles, "Живая повестка: закрыты пункты");
        }
        Ok(())
    }

    pub fn notify_library_updated(&self, id: &str) {
        self.emit_event("library:updated", &id);
    }

    pub fn ask_live_assistant(
        &self,
        message: String,
        attachments: Vec<String>,
    ) -> Result<ChatEntry, String> {
        // Локальные команды чата Meet (`/help`, `/mcp`, `/model`) выполняются мгновенно без вызова LLM (как в 0.6.8)
        if attachments.is_empty() {
            let folder = self.active_folder();
            if let Some(local_reply) =
                self.handle_local_slash_for_folder(folder.as_deref(), &message, false)?
            {
                return Ok(local_reply);
            }
        }
        let att_paths: Vec<PathBuf> = attachments
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect();
        let entries = self.execute_participant_turn(ParticipantInput::UserMessage {
            text: message,
            attachments: att_paths,
        })?;
        Ok(entries.into_iter().last().unwrap_or_else(|| ChatEntry {
            id: Uuid::new_v4().to_string(),
            kind: "assistant".into(),
            text: Some(String::new()),
            at: None,
            seq: None,
            after_meeting: false,
            extra: Default::default(),
        }))
    }

    pub fn handle_local_slash_for_folder(
        &self,
        folder: Option<&std::path::Path>,
        raw_msg: &str,
        after_meeting: bool,
    ) -> Result<Option<ChatEntry>, String> {
        let trimmed = raw_msg.trim();
        let Some(rest) = trimmed.strip_prefix('/') else {
            return Ok(None);
        };
        let mut parts = rest.splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or("").to_lowercase();
        let arg = parts.next().map(str::trim).unwrap_or("");

        let reply_text = match cmd.as_str() {
            "help" => {
                let provider = {
                    let s = self.settings.read().unwrap();
                    s.llm.provider.clone()
                };
                let payload = meet_llm::discover_harness_commands(&provider, folder);
                let meet_cmds: Vec<String> = payload
                    .commands
                    .iter()
                    .filter(|c| c.source == "meet")
                    .map(|c| format!("- `/{}` — {}", c.name, c.description))
                    .collect();
                let cli_cmds: Vec<String> = payload
                    .commands
                    .iter()
                    .filter(|c| c.source == "cli")
                    .map(|c| format!("- `/{}` — {}", c.name, c.description))
                    .collect();
                let skills: Vec<String> = payload
                    .commands
                    .iter()
                    .filter(|c| c.source == "skill")
                    .take(25)
                    .map(|c| match c.plugin.as_deref() {
                        Some(p) => format!("- `/{}` ({p}) — {}", c.name, c.description),
                        None => format!("- `/{}` — {}", c.name, c.description),
                    })
                    .collect();
                let total_skills = payload
                    .commands
                    .iter()
                    .filter(|c| c.source == "skill")
                    .count();
                let mut text = format!("**Команды Meet** (провайдер: `{}`):\n{}", payload.provider, meet_cmds.join("\n"));
                if !cli_cmds.is_empty() {
                    text.push_str(&format!("\n\n**Команды харнесса:**\n{}", cli_cmds.join("\n")));
                }
                if !skills.is_empty() {
                    text.push_str(&format!(
                        "\n\n**Навыки ({total_skills}):**\n{}",
                        skills.join("\n")
                    ));
                    if total_skills > skills.len() {
                        text.push_str(&format!(
                            "\n…и ещё {} — наберите `/` и первые буквы имени для поиска.",
                            total_skills - skills.len()
                        ));
                    }
                }
                text
            }
            "mcp" => {
                let provider = {
                    let s = self.settings.read().unwrap();
                    s.llm.provider.clone()
                };
                let payload = meet_llm::discover_harness_commands(&provider, folder);
                if payload.mcp_servers.is_empty() {
                    format!(
                        "Для провайдера `{}` в локальных конфигах MCP-серверы не найдены.",
                        payload.provider
                    )
                } else {
                    let list: Vec<String> = payload
                        .mcp_servers
                        .iter()
                        .map(|s| format!("- `{}` — настроен", s.name))
                        .collect();
                    format!(
                        "**MCP-серверы (`{}`):**\n{}",
                        payload.provider,
                        list.join("\n")
                    )
                }
            }
            "model" => {
                if arg.is_empty() {
                    let (provider, cur_model, cfg) = {
                        let s = self.settings.read().unwrap();
                        (s.llm.provider.clone(), s.llm.model.clone(), LlmConfig::from(&s.llm))
                    };
                    let active = meet_llm::resolve_active_provider(&provider);
                    let cur = cur_model.as_deref().unwrap_or("по умолчанию");
                    let models = meet_llm::list_provider_models(&cfg, Some(&active));
                    let list: Vec<String> = models
                        .iter()
                        .take(8)
                        .map(|m| format!("- `{}` — {}", m.id, m.label))
                        .collect();
                    if list.is_empty() {
                        format!("Провайдер: `{active}`, текущая модель: `{cur}`. Сменить: `/model <имя>`.")
                    } else {
                        format!(
                            "Провайдер: `{active}`, текущая модель: `{cur}`.\n\n**Доступные модели:**\n{}\n\nСменить: `/model <имя>`.",
                            list.join("\n")
                        )
                    }
                } else {
                    let mut s = self.settings.write().unwrap();
                    if arg.eq_ignore_ascii_case("default") || arg == "auto" {
                        s.llm.model = None;
                    } else {
                        s.llm.model = Some(arg.to_string());
                    }
                    let _ = s.save(&self.paths);
                    let cloned = s.clone();
                    drop(s);
                    self.emit_event("settings:updated", &cloned);
                    format!("Модель переключена на `{arg}` для следующих ходов.")
                }
            }
            _ => return Ok(None),
        };

        let now_ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let existing_chat = folder.map(load_chat).unwrap_or_else(|| self.live_chat());
        let next_seq = existing_chat
            .iter()
            .filter_map(|e| e.seq)
            .max()
            .unwrap_or(0)
            + 1;
        let user_entry = ChatEntry {
            id: Uuid::new_v4().to_string(),
            kind: "user".into(),
            text: Some(trimmed.to_string()),
            at: Some(now_ts),
            seq: Some(next_seq),
            after_meeting,
            extra: Default::default(),
        };
        let assistant_entry = ChatEntry {
            id: Uuid::new_v4().to_string(),
            kind: "assistant".into(),
            text: Some(reply_text),
            at: Some(now_ts),
            seq: Some(next_seq + 1),
            after_meeting,
            extra: Default::default(),
        };
        if let Some(dir) = folder {
            let _ = append_chat_entry(dir, &user_entry);
            let _ = append_chat_entry(dir, &assistant_entry);
        } else if let Ok(mut mem) = self.live_chat_mem.lock() {
            mem.push(user_entry);
            mem.push(assistant_entry.clone());
        }
        if !after_meeting {
            self.emit_event("live:chat_updated", &true);
        }
        Ok(Some(assistant_entry))
    }

    pub fn click_live_button(&self, label: String) -> Result<ChatEntry, String> {
        let entries = self.execute_participant_turn(ParticipantInput::ButtonClick {
            label,
            via_voice: false,
        })?;
        Ok(entries.into_iter().last().unwrap_or_else(|| ChatEntry {
            id: Uuid::new_v4().to_string(),
            kind: "assistant".into(),
            text: Some(String::new()),
            at: None,
            seq: None,
            after_meeting: false,
            extra: Default::default(),
        }))
    }

    /// Сбросить счётчик тишины текущей записи (пользователь нажал «Не останавливать»).
    pub fn reset_silence_timer(&self) {
        let snap = if let Ok(g) = self.session.lock() {
            g.as_ref().map(|s| {
                s.reset_silence_timer();
                s.snapshot()
            })
        } else {
            None
        };
        if let Some(snap) = snap {
            self.emit_event("recording:levels", &snap);
        }
    }

    /// Вернуть кнопки последнего сообщения ассистента, если оно свежее `max_age_s` и после него
    /// пользователь ещё не отвечал.
    fn recent_live_buttons(&self, max_age_s: f64) -> Option<Vec<String>> {
        let chat = self.live_chat();
        let last = chat.iter().rev().find(|e| e.kind != "system")?;
        if last.kind != "assistant" && last.kind != "agent" {
            return None;
        }
        let at = last.at?;
        let now_s = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        if now_s - at > max_age_s {
            return None;
        }
        let buttons: Vec<String> = last
            .extra
            .get("buttons")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::trim))
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        if buttons.is_empty() {
            None
        } else {
            Some(buttons)
        }
    }

    /// Добавить системную заметку в живой чат (например, при сбое провайдера ИИ).
    fn push_live_system_note(&self, text: &str) {
        let now_ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        let entry = ChatEntry {
            id: Uuid::new_v4().to_string(),
            kind: "system".into(),
            text: Some(text.to_string()),
            at: Some(now_ts),
            seq: None,
            after_meeting: false,
            extra: Default::default(),
        };
        if let Some(dir) = self.active_folder() {
            let _ = append_chat_entry(&dir, &entry);
        } else if let Ok(mut mem) = self.live_chat_mem.lock() {
            mem.push(entry);
        }
        self.emit_event("live:chat_updated", &true);
    }

    pub fn react_live_message(
        &self,
        target_id: String,
        kind: String,
    ) -> Result<Option<ChatEntry>, String> {
        let norm_kind = match kind.trim().to_lowercase().as_str() {
            "up" | "useful" | "👍" => "up".to_string(),
            "down" | "offtopic" | "👎" => "down".to_string(),
            _ => "explain".to_string(),
        };

        let existing_chat = self.live_chat();
        let target_text = existing_chat
            .iter()
            .find(|e| e.id == target_id)
            .and_then(|e| e.text.clone())
            .unwrap_or_default();

        // Сохраняем реакцию патчем в chat.jsonl (совместимо с 0.6.8) и в памяти
        let folder = self.active_folder();
        if let Some(ref dir) = folder {
            let patch = serde_json::json!({
                "v": 1,
                "rec": "patch",
                "id": target_id,
                "set": { "reaction": norm_kind }
            });
            let path = meet_llm::assistant::chat_log_path(dir);
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
            {
                use std::io::Write;
                let _ = writeln!(f, "{patch}");
            }
        }
        if let Ok(mut mem) = self.live_chat_mem.lock() {
            if let Some(entry) = mem.iter_mut().find(|e| e.id == target_id) {
                entry
                    .extra
                    .insert("reaction".into(), serde_json::json!(norm_kind));
            }
        }
        self.emit_event("live:chat_updated", &true);

        // 👍 сохраняется и учитывается в следующих ходах без лишнего вызова модели;
        // 👎 и ❓ сразу уходят агенту (на 👎 он молча перестраивается, на ❓ поясняет).
        if norm_kind == "up" {
            if let Ok(mut notes) = self.live_notes.lock() {
                let sample: String = target_text.chars().take(80).collect();
                notes.push(format!("Пользователь отметил 👍 «Полезно» на твоё «{sample}»"));
            }
            return Ok(None);
        }

        let entries = self.execute_participant_turn(ParticipantInput::Reaction {
            target_id,
            target_text,
            kind: norm_kind,
        })?;
        Ok(entries.into_iter().last())
    }

    pub fn refresh_live_summary(&self) -> Result<LiveSummaryState, String> {
        let _guard = self
            .live_summary_lock
            .lock()
            .map_err(|_| "Mutex poisoned".to_string())?;
        let segs = self.live_segments();
        if segs.is_empty() {
            return Ok(self.live_summary());
        }
        let seen = self.live_summary_seen.lock().map(|g| *g).unwrap_or(0).min(segs.len());
        let all_lines: Vec<LiveTranscriptLine> = segs
            .iter()
            .map(|s| LiveTranscriptLine {
                start_s: s.start,
                speaker: s.speaker.clone(),
                text: s.text.clone(),
                track: s.track.clone(),
            })
            .collect();
        let (tail_lines, new_lines) = if seen == 0 || seen >= all_lines.len() {
            (&[][..], all_lines.as_slice())
        } else {
            let tail_start = seen.saturating_sub(20);
            (&all_lines[tail_start..seen], &all_lines[seen..])
        };

        let (cfg, profile) = {
            let s = self.settings.read().unwrap();
            (LlmConfig::from(&s.llm), s.assist.profile.clone())
        };

        let mut next_state = self.live_summary();
        let changed = update_live_summary(&mut next_state, tail_lines, new_lines, &cfg, &profile)
            .map_err(|e| e.to_string())?;
        if let Ok(mut g) = self.live_summary_seen.lock() {
            *g = segs.len();
        }
        if changed || !next_state.is_empty() {
            if let Ok(mut g) = self.live_summary.lock() {
                *g = next_state.clone();
            }
            self.emit_event("live:summary_updated", &next_state);
        }
        Ok(next_state)
    }

    fn execute_participant_turn(&self, input: ParticipantInput) -> Result<Vec<ChatEntry>, String> {
        let _turn_guard = self
            .live_turn_lock
            .lock()
            .map_err(|_| "Mutex poisoned".to_string())?;
        self.execute_participant_turn_locked(input)
    }

    fn execute_participant_turn_locked(
        &self,
        input: ParticipantInput,
    ) -> Result<Vec<ChatEntry>, String> {
        let is_proactive = matches!(input, ParticipantInput::Proactive);
        let folder = self.active_folder();
        let segs = self.live_segments();
        let seen = self
            .live_agent_seen
            .lock()
            .map(|g| *g)
            .unwrap_or(0)
            .min(segs.len());
        let all_lines: Vec<LiveTranscriptLine> = segs
            .iter()
            .map(|s| LiveTranscriptLine {
                start_s: s.start,
                speaker: s.speaker.clone(),
                text: s.text.clone(),
                track: s.track.clone(),
            })
            .collect();
        let (earlier_lines, new_lines) = if seen == 0 {
            (&[][..], all_lines.as_slice())
        } else if seen >= all_lines.len() {
            (all_lines.as_slice(), &[][..])
        } else {
            (&all_lines[..seen], &all_lines[seen..])
        };

        let notes: Vec<String> = self
            .live_notes
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default();

        let (cfg, profile, frequency, mut autonomy, owner_name, kb_exclude) = {
            let s = self.settings.read().unwrap();
            (
                LlmConfig::from(&s.llm),
                s.assist.profile.clone(),
                s.assist.frequency.clone(),
                s.assist.autonomy.clone(),
                s.asr.owner_name.clone(),
                s.assist.kb_exclude.clone(),
            )
        };
        if self.live_yolo.load(Ordering::Relaxed) {
            autonomy = "yolo".to_string();
        }

        let mem_history = if folder.is_none() {
            self.live_chat_mem
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let mut user_emitted_early = false;
        let (_user_entry, assistant_entries) = run_participant_turn_with_user_cb(
            folder.as_deref(),
            &mem_history,
            earlier_lines,
            new_lines,
            &notes,
            &cfg,
            &profile,
            &frequency,
            &autonomy,
            &owner_name,
            &kb_exclude,
            input,
            |u| {
                user_emitted_early = true;
                if folder.is_none() {
                    if let Ok(mut mem) = self.live_chat_mem.lock() {
                        mem.push(u.clone());
                    }
                }
                self.emit_event("live:user_message", u);
            },
            |ev| match ev {
                AssistantStreamEvent::TextDelta { delta } => {
                    self.emit_event("live:chat_chunk", &serde_json::json!({ "delta": delta }));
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

        if let Ok(mut g) = self.live_agent_seen.lock() {
            *g = (*g).max(segs.len());
        }

        if folder.is_none() {
            if let Ok(mut mem) = self.live_chat_mem.lock() {
                if !user_emitted_early {
                    if let Some(u) = _user_entry {
                        mem.push(u);
                    }
                }
                for a in &assistant_entries {
                    mem.push(a.clone());
                }
            }
        }
        if !assistant_entries.is_empty() || !is_proactive {
            self.emit_event("live:chat_updated", &true);
        }
        Ok(assistant_entries)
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
        with_assistant: bool,
    ) -> Result<RecordingSnapshot, String> {
        self.start_recording_inner(title, temporary, false, None, with_assistant)
    }

    fn start_recording_inner(
        &self,
        title: Option<String>,
        temporary: bool,
        auto_started: bool,
        call_app: Option<String>,
        with_assistant: bool,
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

        // ВАЖНО: выставляем `live_dnd` и сбрасываем живые буферы ДО публикации сессии (`*guard = Some`),
        // чтобы фоновый цикл ассистента не успел увидеть старые сегменты при `with_assistant = false`.
        let dnd = !with_assistant;
        self.live_dnd.store(dnd, Ordering::SeqCst);
        self.live_yolo.store(false, Ordering::SeqCst);
        if let Ok(mut g) = self.live_segments.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.live_summary.lock() {
            *g = LiveSummaryState::default();
        }
        if let Ok(mut g) = self.live_notes.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.live_agent_seen.lock() {
            *g = 0;
        }
        if let Ok(mut g) = self.live_summary_seen.lock() {
            *g = 0;
        }
        if let Ok(mut g) = self.live_last_seg_at.lock() {
            *g = None;
        }
        if let Ok(mut g) = self.live_slides.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.live_slides_temp_dir.lock() {
            *g = None;
        }
        if let Ok(mut g) = self.live_last_slide_hash.lock() {
            *g = None;
        }
        if let Ok(mut g) = self.live_briefings.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.live_briefed_speakers.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.live_agenda_seen.lock() {
            *g = 0;
        }

        *guard = Some(session);
        self.session_gen.fetch_add(1, Ordering::SeqCst);
        drop(guard);

        // Если пользователь набил повестку до старта записи — сразу сохраним её в папку встречи
        if let Some(ref dir) = session_folder {
            let pre_agenda = self.live_agenda();
            if !pre_agenda.is_empty() {
                if let Ok(bytes) = serde_json::to_vec_pretty(&pre_agenda) {
                    let _ = write_atomic(&dir.join("agenda.json"), &bytes);
                }
            }
        }
        let default_auto_slides = self
            .settings
            .read()
            .map(|s| s.recording.auto_slides)
            .unwrap_or(false);
        self.live_auto_slides
            .store(default_auto_slides, Ordering::SeqCst);
        if let Ok(mut g) = self.live_chat_mem.lock() {
            if let Some(ref dir) = session_folder {
                for entry in g.iter() {
                    let _ = append_chat_entry(dir, entry);
                }
            }
            g.clear();
        }
        if let Ok(mut slot) = self.active_pcm_tap.lock() {
            *slot = Some(Arc::clone(&pcm_tap));
        }
        if with_assistant {
            self.live_asr_active.store(true, Ordering::SeqCst);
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
        } else {
            self.live_asr_active.store(false, Ordering::SeqCst);
            info!("Запись запущена без ассистента: живая расшифровка отключена для экономии батареи");
        }

        self.emit_event("live:dnd_updated", &dnd);
        self.emit_event("live:yolo_updated", &false);
        self.emit_event("live:auto_slides_updated", &default_auto_slides);
        self.emit_event("live:briefing_updated", &Vec::<SpeakerBriefing>::new());
        self.emit_event("recording:state", &snap);
        self.emit_event("live:reset", &true);
        self.wake_rec_threads();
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
        let notes_slot = Arc::clone(&self.live_notes);
        let last_seg_at_slot = Arc::clone(&self.live_last_seg_at);
        let app_slot = Arc::clone(&self.app);
        let store_slot = Arc::clone(&self.store);
        let briefings_slot = Arc::clone(&self.live_briefings);
        let briefed_slot = Arc::clone(&self.live_briefed_speakers);
        let owner_for_brief = owner_name.clone();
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
                        let (name, rels) = vt.identify_sys_chunk(&sys_chunk);
                        relabels.extend(rels);
                        name
                    } else {
                        "Собеседник".into()
                    };
                    maybe_trigger_speaker_briefing(
                        &speaker,
                        sys_offset,
                        &owner_for_brief,
                        &store_slot,
                        &briefings_slot,
                        &briefed_slot,
                        &notes_slot,
                        &app_slot,
                    );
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

                // Применяем переименования задним числом (если онлайн-кластер опознан по базе голосов
                // или два кластера слились в один) — и к накопленной ленте, и к свежим репликам тика.
                if !relabels.is_empty() {
                    for (old_lbl, new_name) in &relabels {
                        for seg in &mut fresh {
                            if seg.speaker == *old_lbl {
                                seg.speaker = new_name.clone();
                            }
                        }
                    }
                    if let Ok(mut list) = segments_slot.lock() {
                        for (old_lbl, new_name) in &relabels {
                            for seg in list.iter_mut() {
                                if seg.speaker == *old_lbl {
                                    seg.speaker = new_name.clone();
                                }
                            }
                        }
                    }
                    if let Ok(mut notes) = notes_slot.lock() {
                        for (old_lbl, new_name) in &relabels {
                            notes.push(format!("Meet уточнил говорящих: {old_lbl} → {new_name}"));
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
                    let relabel_at_s = fresh.last().map(|s| s.start).unwrap_or(0.0);
                    for (_, new_name) in &relabels {
                        maybe_trigger_speaker_briefing(
                            new_name,
                            relabel_at_s,
                            &owner_for_brief,
                            &store_slot,
                            &briefings_slot,
                            &briefed_slot,
                            &notes_slot,
                            &app_slot,
                        );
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
                if let Ok(mut ts) = last_seg_at_slot.lock() {
                    *ts = Some(Instant::now());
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
        // Переносим слайды из временной папки в постоянную папку записи
        if let Ok(mut tmp_slot) = self.live_slides_temp_dir.lock() {
            if let Some(tmp_dir) = tmp_slot.take() {
                let target_slides = folder.join("slides");
                if std::fs::create_dir_all(&target_slides).is_ok() {
                    if let Ok(entries) = std::fs::read_dir(&tmp_dir) {
                        for entry in entries.flatten() {
                            let src = entry.path();
                            if src.is_file() {
                                if let Some(fname) = src.file_name() {
                                    let dst = target_slides.join(fname);
                                    if std::fs::rename(&src, &dst).is_err() {
                                        let _ = std::fs::copy(&src, &dst);
                                    }
                                }
                            }
                        }
                    }
                }
                let _ = std::fs::remove_dir_all(&tmp_dir);
            }
        }
        let agenda = self.live_agenda();
        if !agenda.is_empty() {
            if let Ok(bytes) = serde_json::to_vec_pretty(&agenda) {
                let _ = write_atomic(&folder.join("agenda.json"), &bytes);
            }
        }
        let snap = self.snapshot();
        self.emit_event("recording:state", &snap);
        self.emit_event("live:chat_updated", &true);
        self.sync_tray();
        Ok(snap)
    }

    pub fn stop_recording(&self, discard: bool) -> Result<FinishedRecording, String> {
        self.stop_recording_inner(discard, false, false)
    }

    fn stop_recording_inner(
        &self,
        discard: bool,
        skip_auto_transcribe: bool,
        from_watcher: bool,
    ) -> Result<FinishedRecording, String> {
        if let Ok(mut slot) = self.live_stop.lock() {
            if let Some(flag) = slot.take() {
                flag.store(true, Ordering::SeqCst);
            }
        }
        self.live_asr_active.store(false, Ordering::SeqCst);
        if let Ok(mut slot) = self.active_pcm_tap.lock() {
            *slot = None;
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
        if !from_watcher {
            if let Ok(g) = self.watcher.lock() {
                if let Some(ref w) = *g {
                    w.notify_manual_stop();
                }
            }
            let ws = self.watcher_snapshot();
            self.emit_event("watcher:state", &ws);
        }
        if !finished.discarded {
            let agenda = self.live_agenda();
            if !agenda.is_empty() {
                if let Ok(bytes) = serde_json::to_vec_pretty(&agenda) {
                    let _ = write_atomic(&finished.folder.join("agenda.json"), &bytes);
                }
            }
        }
        if let Ok(mut g) = self.live_agenda.lock() {
            g.clear();
        }
        if let Ok(mut tmp_slot) = self.live_slides_temp_dir.lock() {
            if let Some(tmp_dir) = tmp_slot.take() {
                let _ = std::fs::remove_dir_all(tmp_dir);
            }
        }
        self.live_dnd.store(false, Ordering::SeqCst);
        self.emit_event("live:dnd_updated", &false);
        self.live_yolo.store(false, Ordering::SeqCst);
        self.emit_event("live:yolo_updated", &false);
        self.emit_event("live:agenda_updated", &Vec::<AgendaItem>::new());
        self.emit_event("recording:state", &RecordingSnapshot::default());
        self.wake_rec_threads();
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

    /// Отправлять `recording:levels` (~5 Гц) только реально видимым и не свёрнутым окнам,
    /// чтобы скрытые `main` и `tray-panel` не будили WebKit во время звонка.
    fn emit_levels_to_visible(&self, payload: &RecordingSnapshot) {
        let app = self.app.lock().ok().and_then(|g| g.clone());
        let Some(app) = app else {
            return;
        };
        for (label, win) in app.webview_windows() {
            let visible = win.is_visible().unwrap_or(false);
            let minimized = win.is_minimized().unwrap_or(false);
            if visible && !minimized {
                let _ = app.emit_to(&label, "recording:levels", payload);
            }
        }
    }

    fn send_notification(&self, title: &str, body: &str) {
        let app = self.app.lock().ok().and_then(|g| g.clone());
        let Some(app) = app else {
            return;
        };
        let recording = self.is_recording();
        crate::windows::show_protected_toast(&app, title, body, recording, 5000);
    }

    fn update_tray_elapsed(&self, elapsed_s: Option<u64>) {
        #[cfg(target_os = "macos")]
        {
            let show_indicator = self
                .settings
                .read()
                .map(|s| s.ui.tray_recording_indicator)
                .unwrap_or(true);
            if !show_indicator {
                return;
            }
            let app = self.app.lock().ok().and_then(|g| g.clone());
            let Some(app) = app else {
                return;
            };
            let label = elapsed_s.map(|sec| {
                let mins = sec / 60;
                let rem = sec % 60;
                format!("{mins:02}:{rem:02}")
            });
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || {
                if let Some(tray) = handle.tray_by_id("main-tray") {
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
        let (auto_record, aurora, show_indicator) = self
            .settings
            .read()
            .map(|s| {
                (
                    s.auto_record.enabled,
                    s.ui.aurora.clone(),
                    s.ui.tray_recording_indicator,
                )
            })
            .unwrap_or_else(|_| (true, "blue".into(), true));
        let tip = if recording && temporary {
            "Meet — идёт временная запись"
        } else if recording {
            "Meet — идёт запись"
        } else {
            "Meet — запись не идёт"
        };
        let icon = if recording && show_indicator {
            tauri::image::Image::from_bytes(include_bytes!("../icons/tray-recording-64.png"))
                .ok()
                .map(|img| img.to_owned())
        } else {
            crate::icons::tinted_tray_idle_icon(&aurora)
        };
        // Строго через `run_on_main_thread` (асинхронно, без deadlock): на macOS 26+
        // любое обращение к `NSSceneStatusItem` / `NSStatusBar` с фонового потока
        // роняет процесс с SIGTRAP (`threading violation: expected the main thread`).
        #[cfg(target_os = "macos")]
        let elapsed_title = if recording && show_indicator {
            let sec = snap.elapsed_s.floor().max(0.0) as u64;
            Some(format!("{:02}:{:02}", sec / 60, sec % 60))
        } else {
            None
        };
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            if let Some(tray) = handle.tray_by_id("main-tray") {
                let _ = tray.set_tooltip(Some(tip));
                if let Some(img) = icon {
                    let _ = tray.set_icon(Some(img));
                }
                if let Ok(menu) = crate::build_tray_menu(&handle, recording, temporary, auto_record) {
                    let _ = tray.set_menu(Some(menu));
                }
                #[cfg(target_os = "macos")]
                {
                    let _ = tray.set_title(elapsed_title.as_deref());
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

/// Мгновенный «Брифинг по голосу»: если в живой расшифровке впервые опознан знакомый спикер
/// из базы голосов, собираем последние встречи и открытые задачи из SQLite (< 2 мс),
/// отправляем в UI (`live:briefing_updated`) и кладём краткую выжимку в заметки живого ассистента.
#[allow(clippy::too_many_arguments)]
fn maybe_trigger_speaker_briefing(
    speaker_name: &str,
    detected_at_s: f64,
    owner_name: &str,
    store: &Arc<Store>,
    briefings_slot: &Arc<Mutex<Vec<SpeakerBriefing>>>,
    briefed_slot: &Arc<Mutex<HashSet<String>>>,
    notes_slot: &Arc<Mutex<Vec<String>>>,
    app_slot: &Arc<Mutex<Option<AppHandle>>>,
) {
    let trimmed = speaker_name.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("вы")
        || (!owner_name.trim().is_empty() && trimmed.eq_ignore_ascii_case(owner_name.trim()))
        || trimmed.starts_with("Собеседник")
        || trimmed.starts_with("Спикер")
        || trimmed.starts_with("Неизвестный")
        || trimmed.starts_with("Speaker")
    {
        return;
    }

    let key = trimmed.to_lowercase();
    let is_new = briefed_slot
        .lock()
        .map(|mut set| set.insert(key))
        .unwrap_or(false);
    if !is_new {
        return;
    }

    let Ok(Some(briefing)) = store.build_speaker_briefing(trimmed, detected_at_s) else {
        return;
    };

    let mut note = format!("Узнан по голосу: {}", briefing.speaker);
    if let Some(ref role) = briefing.role {
        note.push_str(&format!(" ({role})"));
    }
    if let Some(last) = briefing.recent_meetings.first() {
        note.push_str(&format!(" — последняя встреча «{}»", last.title));
    }
    if let Ok(mut notes) = notes_slot.lock() {
        notes.push(note);
    }

    let all = {
        let Ok(mut list) = briefings_slot.lock() else {
            return;
        };
        list.push(briefing);
        list.clone()
    };

    if let Ok(g) = app_slot.lock() {
        if let Some(ref app) = *g {
            let _ = app.emit("live:briefing_updated", &all);
        }
    }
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
