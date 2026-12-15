//! Очередь фоновых ML-задач и загрузок моделей с живыми событиями для UI
//! и автоматической выгрузкой моделей по TTL простоя (по умолчанию 10 мин).

use meet_core::{AppPaths, Settings};
use meet_ml::models::{
    DownloadProgress, ModelStatus, MODEL_GIGAAM_V4, MODEL_PYANNOTE_SEG, MODEL_SILERO_VAD,
    MODEL_WESPEAKER_R34,
};
use meet_ml::{MlEngine, TranscribeOptions};
use meet_store::Store;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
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
    pub kind: String,   // "transcribe"
    pub status: String, // "queued" | "running" | "done" | "failed"
    pub stage: String,
    pub percent: u8,
    pub message: String,
    pub error: Option<String>,
}

enum QueuedTaskKind {
    Transcribe(TranscribeOptions),
    Rediarize { voice_threshold: f32 },
}

struct QueuedTask {
    job_id: String,
    recording_id: String,
    recording_dir: PathBuf,
    voices_dir: PathBuf,
    models_dir: PathBuf,
    kind: QueuedTaskKind,
}

#[derive(Clone)]
pub struct JobManager {
    tx: Sender<QueuedTask>,
    jobs: Arc<Mutex<HashMap<String, JobInfo>>>,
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
        let app_slot: Arc<Mutex<Option<AppHandle>>> = Arc::new(Mutex::new(None));
        let downloading: Arc<Mutex<HashMap<String, DownloadProgress>>> =
            Arc::new(Mutex::new(HashMap::new()));

        let jobs_bg = jobs.clone();
        let app_bg = app_slot.clone();

        thread::Builder::new()
            .name("meet-ml-worker".into())
            .spawn(move || {
                let mut cached_engine: Option<MlEngine> = None;
                loop {
                    let idle_s = settings
                        .read()
                        .map(|s| s.developer.worker_idle_seconds.max(60))
                        .unwrap_or(600);
                    let task = match rx.recv_timeout(Duration::from_secs(idle_s)) {
                        Ok(t) => t,
                        Err(RecvTimeoutError::Timeout) => {
                            // Выгружаем ONNX-модели из памяти при долгом простое
                            if cached_engine.take().is_some() {
                                tracing::info!("ML-воркер освободил память после простоя");
                            }
                            continue;
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    };

                    // Пересоздаём MlEngine только если сменилась папка моделей
                    let need_new = cached_engine
                        .as_ref()
                        .map(|e| e.models_dir() != task.models_dir)
                        .unwrap_or(true);
                    if need_new {
                        cached_engine = Some(MlEngine::new(&task.models_dir));
                    }
                    let engine = cached_engine.as_mut().unwrap();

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
                        QueuedTaskKind::Transcribe(opts) => engine.transcribe_recording(
                            &task.recording_dir,
                            &task.voices_dir,
                            opts,
                            |p| {
                                update_job(&jobs_bg, &app_bg, &task.job_id, |j| {
                                    j.stage = p.stage.clone();
                                    j.percent = p.percent;
                                    j.message = p.message.clone();
                                });
                                if p.text_ready {
                                    if let Ok(rules) = std::fs::read_to_string(
                                        task.models_dir
                                            .parent()
                                            .unwrap_or(&task.models_dir)
                                            .join("replacements.json"),
                                    )
                                    .and_then(|s| {
                                        serde_json::from_str::<Vec<crate::system::ReplacementRule>>(
                                            &s,
                                        )
                                        .map_err(std::io::Error::other)
                                    }) {
                                        crate::system::apply_replacements_to_folder(
                                            &task.recording_dir,
                                            &rules,
                                        );
                                    }
                                    let _ = store.reindex_id(&task.recording_id);
                                    emit_event(&app_bg, "library:updated", &task.recording_id);
                                }
                            },
                        ),
                        QueuedTaskKind::Rediarize { voice_threshold } => engine.rediarize_recording(
                            &task.recording_dir,
                            &task.voices_dir,
                            *voice_threshold,
                            |p| {
                                update_job(&jobs_bg, &app_bg, &task.job_id, |j| {
                                    j.stage = p.stage.clone();
                                    j.percent = p.percent;
                                    j.message = p.message.clone();
                                });
                            },
                        ),
                    };

                    match res {
                        Ok(stats) => {
                            if !is_rediarize {
                                if let Ok(rules) = std::fs::read_to_string(
                                    task.models_dir
                                        .parent()
                                        .unwrap_or(&task.models_dir)
                                        .join("replacements.json"),
                                )
                                .and_then(|s| {
                                    serde_json::from_str::<Vec<crate::system::ReplacementRule>>(&s)
                                        .map_err(std::io::Error::other)
                                }) {
                                    crate::system::apply_replacements_to_folder(
                                        &task.recording_dir,
                                        &rules,
                                    );
                                }
                            }
                            let _ = store.reindex_id(&task.recording_id);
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

                            // Пост-обработка через ИИ в фоновом потоке (только после полной расшифровки)
                            let llm_settings = settings.read().unwrap().llm.clone();
                            if !is_rediarize
                                && (llm_settings.auto_summary
                                    || llm_settings.auto_analysis
                                    || llm_settings.auto_title)
                            {
                                let folder = task.recording_dir.clone();
                                let rec_id = task.recording_id.clone();
                                let store_ai = store.clone();
                                let app_ai = app_bg.clone();
                                thread::spawn(move || {
                                    let cfg = meet_llm::LlmConfig::from(&llm_settings);
                                    if llm_settings.auto_analysis {
                                        let _ = meet_llm::generate_analysis(&folder, &cfg);
                                    } else if llm_settings.auto_title {
                                        let _ = meet_llm::generate_title(&folder, &cfg);
                                    }
                                    if llm_settings.auto_summary {
                                        let _ = meet_llm::generate_summary(&folder, &cfg);
                                    }
                                    let _ = store_ai.reindex_id(&rec_id);
                                    emit_event(&app_ai, "library:updated", &rec_id);
                                });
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
            hotwords,
            skip_diarization: false,
        };

        self.tx
            .send(QueuedTask {
                job_id,
                recording_id,
                recording_dir,
                voices_dir: settings.voices_dir(paths),
                models_dir: settings.models_dir(paths),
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
        emit_event(&self.app, "job:updated", &info);

        self.tx
            .send(QueuedTask {
                job_id,
                recording_id,
                recording_dir,
                voices_dir: settings.voices_dir(paths),
                models_dir: settings.models_dir(paths),
                kind: QueuedTaskKind::Rediarize {
                    voice_threshold: settings.asr.voice_threshold,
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
