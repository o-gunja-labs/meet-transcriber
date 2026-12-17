//! Очередь фоновых ML-задач и загрузок моделей с живыми событиями для UI
//! и автоматической выгрузкой моделей по TTL простоя (по умолчанию 10 мин).

use meet_core::{AppPaths, Settings};
use meet_ml::models::{
    DownloadProgress, ModelStatus, MODEL_GIGAAM_V4, MODEL_GTCRN_DENOISER, MODEL_PYANNOTE_SEG,
    MODEL_SILERO_VAD, MODEL_WESPEAKER_R34,
};
use meet_ml::{MlEngine, TranscribeOptions};
use meet_store::Store;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::Duration;
use tauri::{AppHandle, Emitter};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobInfo {
    pub id: String,
    pub recording_id: String,
    pub kind: String,   // "transcribe" | "rediarize"
    pub status: String, // "queued" | "running" | "done" | "failed" | "cancelled"
    pub stage: String,
    pub percent: u8,
    pub message: String,
    pub error: Option<String>,
}

enum QueuedTaskKind {
    Transcribe(TranscribeOptions),
    Rediarize {
        voice_threshold: f32,
        owner_name: String,
        force_audio: bool,
    },
}

struct QueuedTask {
    job_id: String,
    recording_id: String,
    recording_dir: PathBuf,
    data_dir: PathBuf,
    voices_dir: PathBuf,
    models_dir: PathBuf,
    cancelled: Arc<AtomicBool>,
    kind: QueuedTaskKind,
}

#[derive(Clone)]
pub struct JobManager {
    tx: Sender<QueuedTask>,
    jobs: Arc<Mutex<HashMap<String, JobInfo>>>,
    cancel_flags: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    app: Arc<Mutex<Option<AppHandle>>>,
    downloading: Arc<Mutex<HashMap<String, DownloadProgress>>>,
}

impl JobManager {
    pub fn start(
        store: Arc<Store>,
        settings: Arc<RwLock<Settings>>,
    ) -> Self {
        let (tx, rx) = mpsc::channel::<QueuedTask>();
        let jobs: Arc<Mutex<HashMap<String, JobInfo>>> = Arc::new(Mutex::new(HashMap::new()));
        let cancel_flags: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let app_slot: Arc<Mutex<Option<AppHandle>>> = Arc::new(Mutex::new(None));
        let downloading: Arc<Mutex<HashMap<String, DownloadProgress>>> =
            Arc::new(Mutex::new(HashMap::new()));

        let jobs_bg = jobs.clone();
        let cancel_flags_bg = cancel_flags.clone();
        let app_bg = app_slot.clone();

        thread::Builder::new()
            .name("meet-ml-worker".into())
            .spawn(move || {
                let mut cached_engine: Option<MlEngine> = None;
                loop {
                    let idle_s = settings
                        .read()
                        .map(|s| s.developer.worker_idle_seconds)
                        .unwrap_or(600);
                    let task = if idle_s == 0 {
                        match rx.recv() {
                            Ok(t) => t,
                            Err(_) => break,
                        }
                    } else {
                        match rx.recv_timeout(Duration::from_secs(idle_s.max(30))) {
                            Ok(t) => t,
                            Err(RecvTimeoutError::Timeout) => {
                                // Выгружаем ONNX-модели из памяти при долгом простое
                                if cached_engine.take().is_some() {
                                    tracing::info!("ML-воркер освободил память после простоя");
                                }
                                continue;
                            }
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                    };

                    if task.cancelled.load(Ordering::SeqCst) {
                        cancel_flags_bg.lock().unwrap().remove(&task.job_id);
                        update_job(&jobs_bg, &app_bg, &task.job_id, |j| {
                            j.status = "cancelled".into();
                            j.stage = "cancelled".into();
                            j.message = "Задача отменена".into();
                        });
                        continue;
                    }

                    // Пересоздаём MlEngine только если сменилась папка моделей
                    let need_new = cached_engine
                        .as_ref()
                        .map(|e| e.models_dir() != task.models_dir)
                        .unwrap_or(true);
                    if need_new {
                        cached_engine = Some(MlEngine::new(&task.models_dir));
                    }
                    let engine = cached_engine.as_mut().unwrap();
                    let accelerator = settings
                        .read()
                        .map(|s| s.asr.accelerator.clone())
                        .unwrap_or_else(|_| "auto".to_string());
                    engine.configure_accelerator(&accelerator);

                    let is_rediarize = matches!(task.kind, QueuedTaskKind::Rediarize { .. });
                    update_job(&jobs_bg, &app_bg, &task.job_id, |j| {
                        j.status = "running".into();
                        j.stage = "load".into();
                        j.percent = 2;
                        j.message = if is_rediarize {
                            "Запускаю переразделение спикеров…".into()
                        } else {
                            "Запускаю расшифровку…".into()
                        };
                    });

                    let res = match &task.kind {
                        QueuedTaskKind::Transcribe(opts) => engine.transcribe_recording_cancellable(
                            &task.recording_dir,
                            &task.voices_dir,
                            opts,
                            Some(task.cancelled.clone()),
                            |p| {
                                update_job(&jobs_bg, &app_bg, &task.job_id, |j| {
                                    j.stage = p.stage.clone();
                                    j.percent = p.percent;
                                    j.message = p.message.clone();
                                });
                                // Промежуточный показ текста во время диаризации (финальные автозамены и reindex — один раз в Ok(stats))
                                if p.text_ready && p.stage != "done" && !task.cancelled.load(Ordering::SeqCst) {
                                    if let Err(e) = store.reindex_id(&task.recording_id) {
                                        tracing::warn!(
                                            recording_id = %task.recording_id,
                                            error = %e,
                                            "Ошибка промежуточной переиндексации"
                                        );
                                    }
                                    emit_event(&app_bg, "library:updated", &task.recording_id);
                                }
                            },
                        ),
                        QueuedTaskKind::Rediarize {
                            voice_threshold,
                            owner_name,
                            force_audio,
                        } => engine.rediarize_recording_cancellable(
                            &task.recording_dir,
                            &task.voices_dir,
                            *voice_threshold,
                            (!owner_name.trim().is_empty()).then_some(owner_name.as_str()),
                            *force_audio,
                            Some(task.cancelled.clone()),
                            |p| {
                                update_job(&jobs_bg, &app_bg, &task.job_id, |j| {
                                    j.stage = p.stage.clone();
                                    j.percent = p.percent;
                                    j.message = p.message.clone();
                                });
                            },
                        ),
                    };

                    cancel_flags_bg.lock().unwrap().remove(&task.job_id);

                    if task.cancelled.load(Ordering::SeqCst) {
                        update_job(&jobs_bg, &app_bg, &task.job_id, |j| {
                            j.status = "cancelled".into();
                            j.stage = "cancelled".into();
                            j.message = "Задача отменена".into();
                        });
                        continue;
                    }

                    match res {
                        Ok(stats) => {
                            if !is_rediarize {
                                let paths = AppPaths::from_data_dir(&task.data_dir);
                                let rules = crate::system::read_replacements(&paths);
                                if !rules.is_empty() {
                                    crate::system::apply_replacements_to_folder(
                                        &task.recording_dir,
                                        &rules,
                                    );
                                }
                            }
                            if let Err(e) = store.reindex_id(&task.recording_id) {
                                tracing::warn!(
                                    recording_id = %task.recording_id,
                                    error = %e,
                                    "Ошибка переиндексации после завершения задачи"
                                );
                            }
                            update_job(&jobs_bg, &app_bg, &task.job_id, |j| {
                                j.status = "done".into();
                                j.stage = "done".into();
                                j.percent = 100;
                                j.message = if is_rediarize {
                                    format!(
                                        "Спикеры обновлены за {:.1} с ({} спикеров)",
                                        stats.total_s,
                                        stats.speakers.len()
                                    )
                                } else {
                                    format!(
                                        "Готово за {:.1} с ({} реплик)",
                                        stats.total_s, stats.segments_count
                                    )
                                };
                            });
                            emit_event(&app_bg, "library:updated", &task.recording_id);

                            let full_settings = settings.read().unwrap().clone();
                            let (llm_settings, export_settings) = (
                                full_settings.llm.clone(),
                                full_settings.export.clone(),
                            );
                            if !is_rediarize {
                                let title = store
                                    .get_recording_detail(&task.recording_id)
                                    .ok()
                                    .and_then(|d| d.meta.title);
                                if let Ok(g) = app_bg.lock() {
                                    if let Some(ref app) = *g {
                                        use tauri_plugin_notification::NotificationExt;
                                        let body = format!(
                                            "{} — {} реплик за {:.1} с",
                                            title.as_deref().unwrap_or(&task.recording_id),
                                            stats.segments_count,
                                            stats.total_s
                                        );
                                        let _ = app
                                            .notification()
                                            .builder()
                                            .title("Расшифровка завершена")
                                            .body(body)
                                            .show();
                                    }
                                }
                                let _ = crate::hooks::fire_hook(
                                    &AppPaths::from_data_dir(&task.data_dir),
                                    &full_settings,
                                    crate::hooks::HookEvent::PostTranscribe,
                                    &task.recording_dir,
                                    &task.recording_id,
                                    title.as_deref(),
                                    false,
                                );
                            }
                            let run_auto_llm = !is_rediarize
                                && (llm_settings.auto_improve
                                    || llm_settings.auto_summary
                                    || llm_settings.auto_analysis
                                    || llm_settings.auto_title);

                            if run_auto_llm {
                                // Пост-обработка через ИИ в фоновом потоке (+ автоэкспорт после готовности итогов)
                                let folder = task.recording_dir.clone();
                                let rec_id = task.recording_id.clone();
                                let data_dir_ai = task.data_dir.clone();
                                let store_ai = store.clone();
                                let app_ai = app_bg.clone();
                                let settings_ai = full_settings.clone();
                                thread::spawn(move || {
                                    let cfg = meet_llm::LlmConfig::from(&llm_settings);
                                    if llm_settings.auto_improve {
                                        let lex = meet_llm::load_lexicon_for_llm(&data_dir_ai);
                                        match meet_llm::preview_improve_transcript(
                                            &folder,
                                            &cfg,
                                            lex.as_deref(),
                                            "terms",
                                        ) {
                                            Ok(edits) if !edits.is_empty() => {
                                                let pairs: Vec<(usize, String)> = edits
                                                    .into_iter()
                                                    .map(|e| (e.index, e.new_text))
                                                    .collect();
                                                let indices: Vec<usize> =
                                                    pairs.iter().map(|(idx, _)| *idx).collect();
                                                match meet_llm::apply_improve_edits(&folder, &pairs)
                                                {
                                                    Ok(out) if out > 0 => {
                                                        meet_store::speakers::invalidate_words_for_indices(
                                                            &folder, &indices,
                                                        );
                                                        if let Ok(raw) = std::fs::read_to_string(
                                                            folder.join("transcript.json"),
                                                        ) {
                                                            if let Ok(tr) = serde_json::from_str::<
                                                                meet_core::Transcript,
                                                            >(
                                                                &raw
                                                            ) {
                                                                meet_store::speakers::sync_transcript_markdown(
                                                                    &folder,
                                                                    &tr.segments,
                                                                );
                                                            }
                                                        }
                                                        let _ = store_ai.reindex_id(&rec_id);
                                                        emit_event(
                                                            &app_ai,
                                                            "library:updated",
                                                            &rec_id,
                                                        );
                                                    }
                                                    Ok(_) => {}
                                                    Err(e) => {
                                                        tracing::warn!(
                                                            recording_id = %rec_id,
                                                            error = %e,
                                                            "Ошибка применения фоновых правок расшифровки"
                                                        );
                                                    }
                                                }
                                            }
                                            Ok(_) => {}
                                            Err(e) => {
                                                tracing::warn!(
                                                    recording_id = %rec_id,
                                                    error = %e,
                                                    "Фоновое авто-улучшение расшифровки завершилось ошибкой"
                                                );
                                            }
                                        }
                                    }
                                    if llm_settings.auto_analysis {
                                        if let Err(e) = meet_llm::generate_analysis(&folder, &cfg) {
                                            tracing::warn!(
                                                recording_id = %rec_id,
                                                error = %e,
                                                "Фоновый авто-анализ встречи завершился ошибкой"
                                            );
                                        }
                                    } else if llm_settings.auto_title {
                                        if let Err(e) = meet_llm::generate_title(&folder, &cfg) {
                                            tracing::warn!(
                                                recording_id = %rec_id,
                                                error = %e,
                                                "Фоновая генерация названия встречи завершилась ошибкой"
                                            );
                                        }
                                    }
                                    if llm_settings.auto_summary {
                                        match meet_llm::generate_summary(&folder, &cfg) {
                                            Ok(_) => {
                                                let title = store_ai
                                                    .get_recording_detail(&rec_id)
                                                    .ok()
                                                    .and_then(|d| d.meta.title);
                                                let _ = crate::hooks::fire_hook(
                                                    &AppPaths::from_data_dir(&data_dir_ai),
                                                    &settings_ai,
                                                    crate::hooks::HookEvent::PostSummary,
                                                    &folder,
                                                    &rec_id,
                                                    title.as_deref(),
                                                    false,
                                                );
                                            }
                                            Err(e) => {
                                                tracing::warn!(
                                                    recording_id = %rec_id,
                                                    error = %e,
                                                    "Фоновая генерация итогов встречи завершилась ошибкой"
                                                );
                                            }
                                        }
                                    }
                                    if let Err(e) = store_ai.reindex_id(&rec_id) {
                                        tracing::warn!(
                                            recording_id = %rec_id,
                                            error = %e,
                                            "Ошибка переиндексации после фоновой ИИ-обработки"
                                        );
                                    }
                                    if export_settings.auto_export {
                                        if let Err(e) =
                                            store_ai.export_to_kb(&rec_id, &export_settings, false)
                                        {
                                            tracing::warn!(
                                                recording_id = %rec_id,
                                                error = %e,
                                                "Автоэкспорт в базу знаний не выполнен"
                                            );
                                        }
                                    }
                                    emit_event(&app_ai, "library:updated", &rec_id);
                                });
                            } else if !is_rediarize && export_settings.auto_export {
                                if let Err(e) =
                                    store.export_to_kb(&task.recording_id, &export_settings, false)
                                {
                                    tracing::warn!(
                                        recording_id = %task.recording_id,
                                        error = %e,
                                        "Автоэкспорт в базу знаний не выполнен"
                                    );
                                } else {
                                    emit_event(&app_bg, "library:updated", &task.recording_id);
                                }
                            }
                        }
                        Err(e) => {
                            let msg = e.to_string();
                            tracing::error!("Ошибка расшифровки {}: {msg}", task.recording_id);
                            update_job(&jobs_bg, &app_bg, &task.job_id, |j| {
                                j.status = "failed".into();
                                j.stage = "failed".into();
                                j.message = msg.clone();
                                j.error = Some(msg);
                            });
                        }
                    }
                }
            })
            .expect("Не удалось запустить поток ML-воркера");

        Self {
            tx,
            jobs,
            cancel_flags,
            app: app_slot,
            downloading,
        }
    }

    pub fn attach_app(&self, handle: AppHandle) {
        *self.app.lock().unwrap() = Some(handle);
    }

    pub fn list_jobs(&self) -> Vec<JobInfo> {
        self.jobs.lock().unwrap().values().cloned().collect()
    }

    /// Отменить задачу в очереди или пометить выполняющуюся задачу к отмене по `recording_id`.
    pub fn cancel_job(&self, recording_id: &str) -> bool {
        let mut target_id: Option<(String, bool)> = None;
        let updated_info = {
            let mut guard = self.jobs.lock().unwrap();
            for j in guard.values_mut() {
                if j.recording_id == recording_id
                    && (j.status == "queued" || j.status == "running")
                {
                    let was_queued = j.status == "queued";
                    target_id = Some((j.id.clone(), was_queued));
                    if was_queued {
                        j.status = "cancelled".into();
                        j.stage = "cancelled".into();
                        j.message = "Задача отменена".into();
                    } else {
                        j.message = "Отменяю задачу…".into();
                    }
                    break;
                }
            }
            target_id
                .as_ref()
                .and_then(|(id, _)| guard.get(id).cloned())
        };

        let Some((job_id, _)) = target_id else {
            return false;
        };

        if let Some(flag) = self.cancel_flags.lock().unwrap().get(&job_id) {
            flag.store(true, Ordering::SeqCst);
        }
        if let Some(info) = updated_info {
            emit_event(&self.app, "job:updated", &info);
        }
        true
    }

    pub fn list_models(&self, paths: &AppPaths, settings: &Settings) -> Vec<ModelStatus> {
        let engine = MlEngine::new(settings.models_dir(paths));
        engine.list_models()
    }

    pub fn enqueue_transcribe(
        &self,
        recording_id: String,
        recording_dir: PathBuf,
        paths: &AppPaths,
        settings: &Settings,
    ) -> Result<JobInfo, String> {
        self.enqueue_transcribe_with_speakers(recording_id, recording_dir, paths, settings, None)
    }

    pub fn enqueue_transcribe_with_speakers(
        &self,
        recording_id: String,
        recording_dir: PathBuf,
        paths: &AppPaths,
        settings: &Settings,
        num_speakers: Option<i32>,
    ) -> Result<JobInfo, String> {
        // Если по этой записи уже идёт задача — возвращаем её
        {
            let guard = self.jobs.lock().unwrap();
            if let Some(existing) = guard
                .values()
                .find(|j| j.recording_id == recording_id && (j.status == "queued" || j.status == "running"))
            {
                return Ok(existing.clone());
            }
        }

        let job_id = Uuid::new_v4().simple().to_string();
        let cancelled = Arc::new(AtomicBool::new(false));
        let info = JobInfo {
            id: job_id.clone(),
            recording_id: recording_id.clone(),
            kind: "transcribe".into(),
            status: "queued".into(),
            stage: "queued".into(),
            percent: 0,
            message: "В очереди на расшифровку…".into(),
            error: None,
        };
        self.jobs.lock().unwrap().insert(job_id.clone(), info.clone());
        self.cancel_flags
            .lock()
            .unwrap()
            .insert(job_id.clone(), cancelled.clone());
        emit_event(&self.app, "job:updated", &info);

        let hotwords = {
            let raw = crate::system::read_hotwords(paths);
            let trimmed = raw.trim().to_string();
            if trimmed.is_empty() { None } else { Some(trimmed) }
        };
        let options = TranscribeOptions {
            preset: settings.asr.preset.clone(),
            language: settings.asr.language.clone(),
            owner_name: settings.asr.owner_name.clone(),
            voice_threshold: settings.asr.voice_threshold,
            mic_dedupe: settings.asr.mic_dedupe,
            mic_speakers: settings.asr.mic_speakers,
            hotwords,
            skip_diarization: false,
            num_speakers,
            denoise_mode: settings.asr.denoise.clone(),
            decoding_mode: settings.asr.decoding_mode.clone(),
            speaker_aware_chunking: settings.asr.speaker_aware_chunking,
        };

        self.tx
            .send(QueuedTask {
                job_id,
                recording_id,
                recording_dir,
                data_dir: paths.data_dir.clone(),
                voices_dir: settings.voices_dir(paths),
                models_dir: settings.models_dir(paths),
                cancelled,
                kind: QueuedTaskKind::Transcribe(options),
            })
            .map_err(|e| format!("Очередь ML недоступна: {e}"))?;

        Ok(info)
    }

    pub fn enqueue_rediarize(
        &self,
        recording_id: String,
        recording_dir: PathBuf,
        paths: &AppPaths,
        settings: &Settings,
        voice_threshold_override: Option<f32>,
        force_audio: bool,
    ) -> Result<JobInfo, String> {
        {
            let guard = self.jobs.lock().unwrap();
            if let Some(existing) = guard
                .values()
                .find(|j| j.recording_id == recording_id && (j.status == "queued" || j.status == "running"))
            {
                return Ok(existing.clone());
            }
        }

        let job_id = Uuid::new_v4().simple().to_string();
        let cancelled = Arc::new(AtomicBool::new(false));
        let info = JobInfo {
            id: job_id.clone(),
            recording_id: recording_id.clone(),
            kind: "rediarize".into(),
            status: "queued".into(),
            stage: "queued".into(),
            percent: 0,
            message: "В очереди на переразделение спикеров…".into(),
            error: None,
        };
        self.jobs.lock().unwrap().insert(job_id.clone(), info.clone());
        self.cancel_flags
            .lock()
            .unwrap()
            .insert(job_id.clone(), cancelled.clone());
        emit_event(&self.app, "job:updated", &info);

        self.tx
            .send(QueuedTask {
                job_id,
                recording_id,
                recording_dir,
                data_dir: paths.data_dir.clone(),
                voices_dir: settings.voices_dir(paths),
                models_dir: settings.models_dir(paths),
                cancelled,
                kind: QueuedTaskKind::Rediarize {
                    voice_threshold: voice_threshold_override
                        .unwrap_or(settings.asr.voice_threshold)
                        .clamp(0.35, 0.95),
                    owner_name: settings.asr.owner_name.clone(),
                    force_audio,
                },
            })
            .map_err(|e| format!("Очередь ML недоступна: {e}"))?;

        Ok(info)
    }

    pub fn start_download_models(&self, models_dir: PathBuf, ids: Vec<String>) {
        let app_bg = self.app.clone();
        let dl_bg = self.downloading.clone();
        thread::spawn(move || {
            let engine = MlEngine::new(models_dir);
            for id in ids {
                {
                    let mut g = dl_bg.lock().unwrap();
                    if g.contains_key(&id) {
                        continue;
                    }
                    g.insert(
                        id.clone(),
                        DownloadProgress {
                            model_id: id.clone(),
                            downloaded_bytes: 0,
                            total_bytes: 0,
                            stage: "downloading".into(),
                        },
                    );
                }
                let res = engine.download_model(&id, |p| {
                    dl_bg.lock().unwrap().insert(id.clone(), p.clone());
                    emit_event(&app_bg, "model:progress", &p);
                });
                dl_bg.lock().unwrap().remove(&id);
                if let Err(e) = res {
                    tracing::error!("Ошибка загрузки модели {id}: {e}");
                    emit_event(
                        &app_bg,
                        "model:error",
                        &serde_json::json!({ "model_id": id, "error": e.to_string() }),
                    );
                } else {
                    emit_event(&app_bg, "models:updated", &id);
                }
            }
        });
    }

    pub fn default_model_ids() -> Vec<String> {
        vec![
            MODEL_SILERO_VAD.into(),
            MODEL_GTCRN_DENOISER.into(),
            MODEL_GIGAAM_V4.into(),
            MODEL_PYANNOTE_SEG.into(),
            MODEL_WESPEAKER_R34.into(),
        ]
    }
}

fn update_job<F>(
    jobs: &Arc<Mutex<HashMap<String, JobInfo>>>,
    app: &Arc<Mutex<Option<AppHandle>>>,
    job_id: &str,
    mutate: F,
) where
    F: FnOnce(&mut JobInfo),
{
    let snapshot = {
        let mut g = jobs.lock().unwrap();
        if let Some(j) = g.get_mut(job_id) {
            mutate(j);
            Some(j.clone())
        } else {
            None
        }
    };
    if let Some(info) = snapshot {
        emit_event(app, "job:updated", &info);
    }
}

fn emit_event<S: Serialize + Clone>(app: &Arc<Mutex<Option<AppHandle>>>, name: &str, payload: &S) {
    if let Some(handle) = app.lock().unwrap().as_ref() {
        let _ = handle.emit(name, payload);
    }
}
