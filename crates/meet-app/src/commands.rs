//! Типизированные команды Tauri IPC для фронтенда Meet 1.0.

use crate::jobs::{JobInfo, JobManager};
use crate::pty::PtyManager;
use crate::recorder::{LiveSegment, RecorderManager};
use crate::system::{
    self, CategoryDef, DiagnosticsPayload, GroupDef, OwnerVoiceStatus, ReplacementRule, UpdateInfo,
};
use crate::windows;
use meet_audio::{
    check_permissions, check_process_tap, list_devices, request_permission, AudioDevices,
    AudioPermissions, FinishedRecording, ProcessTapCheck, RecordingSnapshot, WatcherSnapshot,
};
use meet_core::{
    Analysis, AppPaths, ChatEntry, LibraryQuery, LibraryStats, RecordingDetail, RecordingSummary,
    Settings, VoiceProfile,
};
use meet_llm::{
    apply_improve_edits as llm_apply_improve_edits,
    ask_assistant_interactive as llm_ask_assistant_interactive,
    clear_chat as llm_clear_chat, detect_providers, generate_analysis as llm_generate_analysis,
    generate_summary as llm_generate_summary, generate_title as llm_generate_title,
    list_provider_models, test_provider_connection,
    preview_improve_transcript as llm_preview_improve_transcript, AssistantStreamEvent,
    ConsentPrompt, ImproveEdit, LlmConfig, ModelOption, ProviderCheckResult, ProviderInfo,
};
use meet_ml::models::ModelStatus;
use meet_ml::SplitPreview;
use meet_store::{ExportResult, KbRelocatePreview, KbRelocateResult, SpeakerPanelData, Store};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{mpsc, Arc, Mutex, RwLock};
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_dialog::DialogExt;

pub type ConsentMap = Arc<Mutex<HashMap<String, mpsc::Sender<bool>>>>;

pub struct AppState {
    pub paths: AppPaths,
    pub settings: Arc<RwLock<Settings>>,
    pub store: Arc<Store>,
    pub jobs: JobManager,
    pub recorder: Arc<RecorderManager>,
    pub media_port: u16,
    pub media_token: String,
    pub pending_consents: ConsentMap,
    pub pty: PtyManager,
}

/// Дождаться интерактивного ответа пользователя на карточку подтверждения (`ConsentGate`).
/// Если пользователь не ответил за 120 с — действие отклоняется.
pub fn wait_for_consent(
    app: &AppHandle,
    event_name: &str,
    recording_id: Option<&str>,
    pending: &ConsentMap,
    prompt: ConsentPrompt,
) -> bool {
    let (tx, rx) = mpsc::channel::<bool>();
    let req_id = prompt.id.clone();
    if let Ok(mut map) = pending.lock() {
        map.insert(req_id.clone(), tx);
    }
    let _ = app.emit(
        event_name,
        serde_json::json!({
            "request_id": prompt.id,
            "recording_id": recording_id,
            "tool": prompt.tool,
            "target": prompt.target,
            "detail": prompt.detail,
        }),
    );
    let allowed = rx
        .recv_timeout(std::time::Duration::from_secs(120))
        .unwrap_or(false);
    if let Ok(mut map) = pending.lock() {
        map.remove(&req_id);
    }
    allowed
}

#[derive(Serialize)]
pub struct BootstrapPayload {
    pub version: String,
    pub platform: String,
    pub settings: Settings,
    pub stats: LibraryStats,
    pub media_port: u16,
    pub media_token: String,
    pub recordings_dir: String,
    pub voices_dir: String,
    pub models_dir: String,
    pub config_path: String,
}

#[tauri::command]
pub fn get_bootstrap(state: State<'_, AppState>) -> Result<BootstrapPayload, String> {
    let settings = state.settings.read().unwrap().clone();
    let stats = state.store.sync().map_err(|e| e.to_string())?;
    Ok(BootstrapPayload {
        version: system::app_version().to_string(),
        platform: current_platform().to_string(),
        recordings_dir: settings
            .recordings_dir(&state.paths)
            .to_string_lossy()
            .into_owned(),
        voices_dir: settings
            .voices_dir(&state.paths)
            .to_string_lossy()
            .into_owned(),
        models_dir: settings
            .models_dir(&state.paths)
            .to_string_lossy()
            .into_owned(),
        config_path: state.paths.config_path().to_string_lossy().into_owned(),
        settings,
        stats,
        media_port: state.media_port,
        media_token: state.media_token.clone(),
    })
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Settings {
    state.settings.read().unwrap().clone()
}

#[tauri::command]
pub fn patch_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    patch: Value,
) -> Result<Settings, String> {
    let (prev_aurora, prev_autonomy, prev_tray_indicator, updated) = {
        let mut guard = state.settings.write().unwrap();
        let prev = guard.ui.aurora.clone();
        let prev_auto = guard.assist.autonomy.clone();
        let prev_tray = guard.ui.tray_recording_indicator;
        guard.apply_patch(patch).map_err(|e| e.to_string())?;
        guard.save(&state.paths).map_err(|e| e.to_string())?;
        (prev, prev_auto, prev_tray, guard.clone())
    };
    let dirs_changed = state.store.update_dirs(
        updated.recordings_dir(&state.paths),
        updated.voices_dir(&state.paths),
    );
    if dirs_changed {
        let _ = state.store.sync();
        let _ = app.emit("library:updated", "");
    }
    let _ = app.emit("settings:updated", &updated);
    if prev_aurora != updated.ui.aurora {
        crate::icons::apply_app_accent_icon(&app, &updated.ui.aurora);
        state.recorder.sync_tray();
    } else if prev_tray_indicator != updated.ui.tray_recording_indicator {
        state.recorder.sync_tray();
    }
    if prev_autonomy != updated.assist.autonomy {
        state.recorder.notify_autonomy_changed(&updated.assist.autonomy);
    }
    state.recorder.reload_watcher_config();
    Ok(updated)
}

#[tauri::command]
pub fn sync_library(state: State<'_, AppState>) -> Result<LibraryStats, String> {
    state.store.sync().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn list_recordings(
    state: State<'_, AppState>,
    query: Option<LibraryQuery>,
) -> Result<Vec<RecordingSummary>, String> {
    let q = query.unwrap_or_default();
    state.store.list_recordings(&q).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_recording_detail(
    state: State<'_, AppState>,
    id: String,
) -> Result<RecordingDetail, String> {
    state
        .store
        .get_recording_detail(&id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn rename_recording(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    title: String,
) -> Result<RecordingSummary, String> {
    let summary = state
        .store
        .rename_recording(&id, &title)
        .map_err(|e| e.to_string())?;
    let _ = app.emit("library:updated", &id);
    Ok(summary)
}

#[tauri::command]
pub fn set_recording_category(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    category_id: Option<String>,
) -> Result<RecordingSummary, String> {
    let summary = state
        .store
        .set_category(&id, category_id)
        .map_err(|e| e.to_string())?;
    let _ = app.emit("library:updated", &id);
    Ok(summary)
}

#[tauri::command]
pub fn list_voices(state: State<'_, AppState>) -> Result<Vec<VoiceProfile>, String> {
    state.store.list_voices().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn set_voice_role(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    role: Option<String>,
) -> Result<(), String> {
    state
        .store
        .set_voice_role(&name, role)
        .map_err(|e| e.to_string())?;
    let _ = app.emit("library:updated", "voices");
    Ok(())
}

#[tauri::command]
pub fn rename_voice(
    app: AppHandle,
    state: State<'_, AppState>,
    old_name: String,
    new_name: String,
) -> Result<(), String> {
    state
        .store
        .rename_voice(&old_name, &new_name)
        .map_err(|e| e.to_string())?;
    let _ = app.emit("library:updated", "voices");
    Ok(())
}

#[tauri::command]
pub fn delete_voice(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
) -> Result<(), String> {
    state.store.delete_voice(&name).map_err(|e| e.to_string())?;
    let _ = app.emit("library:updated", "voices");
    Ok(())
}

#[tauri::command]
pub fn merge_voices(
    app: AppHandle,
    state: State<'_, AppState>,
    from_name: String,
    to_name: String,
) -> Result<(), String> {
    state
        .store
        .merge_voices(&from_name, &to_name)
        .map_err(|e| e.to_string())?;
    let _ = app.emit("library:updated", "voices");
    Ok(())
}

#[tauri::command]
pub fn open_in_folder(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let dir = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    reveal_path(&dir)
}

#[tauri::command]
pub fn open_in_terminal(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let dir = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    launch_terminal_at(&dir)
}

#[tauri::command]
pub fn open_config_file(state: State<'_, AppState>) -> Result<(), String> {
    reveal_path(&state.paths.config_path())
}

#[tauri::command]
pub fn list_models(state: State<'_, AppState>) -> Vec<ModelStatus> {
    let settings = state.settings.read().unwrap();
    state.jobs.list_models(&state.paths, &settings)
}

#[tauri::command]
pub fn download_model(state: State<'_, AppState>, id: String) {
    let models_dir = state.settings.read().unwrap().models_dir(&state.paths);
    state.jobs.start_download_models(models_dir, vec![id]);
}

#[tauri::command]
pub fn download_default_models(state: State<'_, AppState>) {
    let models_dir = state.settings.read().unwrap().models_dir(&state.paths);
    state
        .jobs
        .start_download_models(models_dir, JobManager::default_model_ids());
}

#[tauri::command]
pub fn delete_model(app: AppHandle, state: State<'_, AppState>, id: String) -> Result<u64, String> {
    let models_dir = state.settings.read().unwrap().models_dir(&state.paths);
    let freed = meet_ml::models::delete_model(&models_dir, &id).map_err(|e| e.to_string())?;
    // Если удалили активную модель — безопасно возвращаем пресет по умолчанию `gigaam-v4`
    let maybe_updated = {
        let mut s = state.settings.write().unwrap();
        if s.asr.preset == id {
            s.asr.preset = "gigaam-v4".to_string();
            let _ = s.save(&state.paths);
            Some(s.clone())
        } else {
            None
        }
    };
    if let Some(updated) = maybe_updated {
        let _ = app.emit("settings:updated", &updated);
    }
    let _ = app.emit("models:updated", &id);
    Ok(freed)
}

#[tauri::command]
pub fn transcribe_recording(state: State<'_, AppState>, id: String) -> Result<JobInfo, String> {
    let dir = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    let settings = state.settings.read().unwrap().clone();
    state
        .jobs
        .enqueue_transcribe(id, dir, &state.paths, &settings)
}

#[tauri::command]
pub async fn import_audio_file(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
    transcribe: Option<bool>,
) -> Result<RecordingSummary, String> {
    let store = state.store.clone();
    let src = PathBuf::from(path);
    let summary = tokio::task::spawn_blocking(move || {
        store.import_audio_file(&src).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("library:updated", &summary.id);
    if transcribe.unwrap_or(true) {
        let dir = state
            .store
            .recording_dir(&summary.id)
            .map_err(|e| e.to_string())?;
        let settings = state.settings.read().unwrap().clone();
        let _ = state
            .jobs
            .enqueue_transcribe(summary.id.clone(), dir, &state.paths, &settings);
    }
    Ok(summary)
}

#[tauri::command]
pub fn list_jobs(state: State<'_, AppState>) -> Vec<JobInfo> {
    state.jobs.list_jobs()
}

#[tauri::command]
pub async fn start_recording(
    state: State<'_, AppState>,
    title: Option<String>,
    temporary: Option<bool>,
    with_assistant: Option<bool>,
) -> Result<RecordingSnapshot, String> {
    let recorder = state.recorder.clone();
    let temp = temporary.unwrap_or(false);
    let assist = with_assistant.unwrap_or(true);
    tokio::task::spawn_blocking(move || recorder.start_recording(title, temp, assist))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn stop_recording(
    state: State<'_, AppState>,
    discard: Option<bool>,
) -> Result<FinishedRecording, String> {
    let recorder = state.recorder.clone();
    let disc = discard.unwrap_or(false);
    tokio::task::spawn_blocking(move || recorder.stop_recording(disc))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn set_recording_title(
    state: State<'_, AppState>,
    title: Option<String>,
) -> Result<RecordingSnapshot, String> {
    let recorder = state.recorder.clone();
    tokio::task::spawn_blocking(move || recorder.set_title(title))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn keep_temporary_recording(
    state: State<'_, AppState>,
) -> Result<RecordingSnapshot, String> {
    let recorder = state.recorder.clone();
    tokio::task::spawn_blocking(move || recorder.keep_temporary_recording())
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn extend_recording_silence(state: State<'_, AppState>) {
    state.recorder.reset_silence_timer();
}

#[tauri::command]
pub fn get_recording_status(state: State<'_, AppState>) -> RecordingSnapshot {
    state.recorder.snapshot()
}

#[tauri::command]
pub fn list_audio_devices() -> AudioDevices {
    list_devices()
}

#[tauri::command]
pub fn check_audio_permissions() -> AudioPermissions {
    check_permissions()
}

#[tauri::command]
pub fn request_audio_permission(kind: String) -> AudioPermissions {
    request_permission(&kind)
}

#[tauri::command]
pub fn get_watcher_status(state: State<'_, AppState>) -> WatcherSnapshot {
    state.recorder.watcher_snapshot()
}

#[tauri::command]
pub fn list_llm_providers(state: State<'_, AppState>) -> Vec<ProviderInfo> {
    let cfg = LlmConfig::from(&state.settings.read().unwrap().llm);
    detect_providers(&cfg)
}

fn llm_config_with_override(
    llm: &meet_core::settings::LlmSettings,
    provider: Option<String>,
    model: Option<String>,
) -> LlmConfig {
    let mut cfg = LlmConfig::from(llm);
    if let Some(p) = provider.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        if p != cfg.provider {
            // При смене провайдера для разового запуска сбрасываем глобальную модель,
            // чтобы идентификатор модели от другого агента не попал в новый провайдер.
            cfg.model = None;
        }
        cfg.provider = p;
    }
    if let Some(m) = model.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        cfg.model = Some(m);
    }
    cfg
}

#[tauri::command]
pub async fn generate_summary(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    provider: Option<String>,
    model: Option<String>,
) -> Result<String, String> {
    let folder = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    let settings = state.settings.read().unwrap().clone();
    let cfg = llm_config_with_override(&settings.llm, provider, model);
    let store = state.store.clone();
    let rec_id = id.clone();
    let folder_bg = folder.clone();
    let md = tokio::task::spawn_blocking(move || {
        let out = llm_generate_summary(&folder_bg, &cfg).map_err(|e| e.to_string())?;
        let _ = store.reindex_id(&rec_id);
        Ok::<String, String>(out)
    })
    .await
    .map_err(|e| e.to_string())??;
    let title = state
        .store
        .get_recording_detail(&id)
        .ok()
        .and_then(|d| d.meta.title);
    let _ = crate::hooks::fire_hook(
        &state.paths,
        &settings,
        crate::hooks::HookEvent::PostSummary,
        &folder,
        &id,
        title.as_deref(),
        false,
    );
    let _ = app.emit("library:updated", &id);
    Ok(md)
}

#[tauri::command]
pub async fn generate_analysis(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    provider: Option<String>,
    model: Option<String>,
) -> Result<Analysis, String> {
    let folder = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    let cfg = llm_config_with_override(&state.settings.read().unwrap().llm, provider, model);
    let store = state.store.clone();
    let rec_id = id.clone();
    let analysis = tokio::task::spawn_blocking(move || {
        let out = llm_generate_analysis(&folder, &cfg).map_err(|e| e.to_string())?;
        let _ = store.reindex_id(&rec_id);
        Ok::<Analysis, String>(out)
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("library:updated", &id);
    Ok(analysis)
}

#[tauri::command]
pub async fn generate_title(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    provider: Option<String>,
    model: Option<String>,
) -> Result<String, String> {
    let folder = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    let cfg = llm_config_with_override(&state.settings.read().unwrap().llm, provider, model);
    let store = state.store.clone();
    let rec_id = id.clone();
    let title = tokio::task::spawn_blocking(move || {
        let out = llm_generate_title(&folder, &cfg).map_err(|e| e.to_string())?;
        let _ = store.reindex_id(&rec_id);
        Ok::<String, String>(out)
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("library:updated", &id);
    Ok(title)
}

#[tauri::command]
pub async fn improve_transcript(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    provider: Option<String>,
    model: Option<String>,
) -> Result<usize, String> {
    let folder = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    let cfg = llm_config_with_override(&state.settings.read().unwrap().llm, provider, model);
    let store = state.store.clone();
    let data_dir = state.paths.data_dir.clone();
    let rec_id = id.clone();
    let edited = tokio::task::spawn_blocking(move || {
        let gloss = meet_llm::load_lexicon_for_llm(&data_dir);
        let edits = llm_preview_improve_transcript(&folder, &cfg, gloss.as_deref(), "terms")
            .map_err(|e| e.to_string())?;
        let pairs: Vec<(usize, String)> = edits.into_iter().map(|e| (e.index, e.new_text)).collect();
        let indices: Vec<usize> = pairs.iter().map(|(idx, _)| *idx).collect();
        let out = llm_apply_improve_edits(&folder, &pairs).map_err(|e| e.to_string())?;
        if out > 0 {
            meet_store::speakers::invalidate_words_for_indices(&folder, &indices);
            if let Ok(raw) = std::fs::read_to_string(folder.join("transcript.json")) {
                if let Ok(tr) = serde_json::from_str::<meet_core::Transcript>(&raw) {
                    meet_store::speakers::sync_transcript_markdown(&folder, &tr.segments);
                }
            }
        }
        let _ = store.reindex_id(&rec_id);
        Ok::<usize, String>(out)
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("library:updated", &id);
    Ok(edited)
}

#[tauri::command]
pub async fn ask_assistant(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    message: String,
    quote: Option<String>,
    attachments: Option<Vec<String>>,
) -> Result<ChatEntry, String> {
    let folder = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    let att_paths: Vec<PathBuf> = attachments
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .collect();
    if att_paths.is_empty() && quote.as_deref().map(str::trim).unwrap_or("").is_empty() {
        if let Some(local_reply) = state
            .recorder
            .handle_local_slash_for_folder(Some(&folder), &message, true)?
        {
            let _ = state.store.reindex_id(&id);
            let _ = app.emit("library:updated", &id);
            return Ok(local_reply);
        }
    }
    let (cfg, profile, autonomy, kb_exclude) = {
        let s = state.settings.read().unwrap();
        (
            LlmConfig::from(&s.llm),
            s.assist.profile.clone(),
            s.assist.autonomy.clone(),
            s.assist.kb_exclude.clone(),
        )
    };
    let store = state.store.clone();
    let rec_id = id.clone();
    let app_for_stream = app.clone();
    let app_for_consent = app.clone();
    let stream_rec_id = id.clone();
    let consent_rec_id = id.clone();
    let pending_consents = state.pending_consents.clone();
    let reply = tokio::task::spawn_blocking(move || {
        let (_user, assistant) = llm_ask_assistant_interactive(
            &folder,
            &cfg,
            &profile,
            &autonomy,
            &kb_exclude,
            &message,
            quote.as_deref(),
            &att_paths,
            |ev| match ev {
                AssistantStreamEvent::TextDelta { delta } => {
                    let _ = app_for_stream.emit(
                        "assistant:chunk",
                        serde_json::json!({
                            "recording_id": stream_rec_id,
                            "delta": delta,
                        }),
                    );
                }
                AssistantStreamEvent::ToolUse { id, name, summary } => {
                    let _ = app_for_stream.emit(
                        "assistant:tool",
                        serde_json::json!({
                            "recording_id": stream_rec_id,
                            "phase": "use",
                            "id": id,
                            "name": name,
                            "summary": summary,
                        }),
                    );
                }
                AssistantStreamEvent::ToolResult { id, ok, preview } => {
                    let _ = app_for_stream.emit(
                        "assistant:tool",
                        serde_json::json!({
                            "recording_id": stream_rec_id,
                            "phase": "result",
                            "id": id,
                            "ok": ok,
                            "preview": preview,
                        }),
                    );
                }
            },
            |prompt| {
                wait_for_consent(
                    &app_for_consent,
                    "assistant:consent_request",
                    Some(&consent_rec_id),
                    &pending_consents,
                    prompt,
                )
            },
        )
        .map_err(|e| e.to_string())?;
        let _ = store.reindex_id(&rec_id);
        Ok::<ChatEntry, String>(assistant)
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("library:updated", &id);
    Ok(reply)
}

#[tauri::command]
pub fn respond_assistant_consent(
    state: State<'_, AppState>,
    request_id: String,
    allow: bool,
) -> bool {
    if let Ok(mut map) = state.pending_consents.lock() {
        if let Some(tx) = map.remove(&request_id) {
            return tx.send(allow).is_ok();
        }
    }
    false
}

#[tauri::command]
pub fn clear_assistant_chat(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
    let folder = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    llm_clear_chat(&folder).map_err(|e| e.to_string())?;
    let _ = state.store.reindex_id(&id);
    let _ = app.emit("library:updated", &id);
    Ok(())
}

#[tauri::command]
pub fn list_recording_speakers(
    state: State<'_, AppState>,
    id: String,
) -> Result<SpeakerPanelData, String> {
    state
        .store
        .list_recording_speakers(&id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn rename_recording_speaker(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    old_name: String,
    new_name: String,
    save_to_voice_db: Option<bool>,
) -> Result<usize, String> {
    let n = state
        .store
        .rename_recording_speaker(&id, &old_name, &new_name, save_to_voice_db.unwrap_or(false))
        .map_err(|e| e.to_string())?;
    let _ = app.emit("library:updated", &id);
    Ok(n)
}

#[tauri::command]
pub fn undo_speaker_edit(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<bool, String> {
    let ok = state
        .store
        .undo_speaker_edit(&id)
        .map_err(|e| e.to_string())?;
    if ok {
        let _ = app.emit("library:updated", &id);
    }
    Ok(ok)
}

#[tauri::command]
pub fn relabel_recording_segments(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    indices: Vec<usize>,
    new_speaker: String,
) -> Result<usize, String> {
    let n = state
        .store
        .relabel_recording_segments(&id, &indices, &new_speaker)
        .map_err(|e| e.to_string())?;
    if n > 0 {
        let _ = app.emit("library:updated", &id);
    }
    Ok(n)
}

#[tauri::command]
pub fn edit_segment_text(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    index: usize,
    text: String,
) -> Result<bool, String> {
    let ok = state
        .store
        .edit_segment_text(&id, index, &text)
        .map_err(|e| e.to_string())?;
    if ok {
        let _ = app.emit("library:updated", &id);
    }
    Ok(ok)
}

#[tauri::command]
pub fn export_to_kb(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    force: Option<bool>,
) -> Result<ExportResult, String> {
    let exp_settings = state.settings.read().unwrap().export.clone();
    let res = state
        .store
        .export_to_kb(&id, &exp_settings, force.unwrap_or(false))
        .map_err(|e| e.to_string())?;
    let _ = app.emit("library:updated", &id);
    Ok(res)
}

#[tauri::command]
pub fn preview_kb_relocate(state: State<'_, AppState>) -> Result<KbRelocatePreview, String> {
    let exp_settings = state.settings.read().unwrap().export.clone();
    state
        .store
        .preview_kb_relocate(&exp_settings)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn run_kb_relocate(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<KbRelocateResult, String> {
    let exp_settings = state.settings.read().unwrap().export.clone();
    let store = state.store.clone();
    let res = tokio::task::spawn_blocking(move || store.run_kb_relocate(&exp_settings))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    let _ = app.emit("library:updated", "");
    Ok(res)
}

#[tauri::command]
pub fn delete_recording(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
    state.pty.kill_for_recording(&id);
    state.store.delete_recording(&id).map_err(|e| e.to_string())?;
    let _ = app.emit("library:updated", "");
    Ok(())
}

// Оконные команды обязаны быть async: в Tauri 2 создание/изменение WebviewWindow
// из синхронной команды приводит к deadlock WebView2 на Windows.
#[tauri::command]
pub async fn open_live_hud(app: AppHandle) -> Result<(), String> {
    windows::open_live_hud(&app)
}

#[tauri::command]
pub async fn close_live_hud(app: AppHandle) {
    windows::close_live_hud(&app);
}

#[tauri::command]
pub async fn set_hud_mode(app: AppHandle, mode: String) -> Result<(), String> {
    windows::set_hud_mode(&app, &mode)
}

#[tauri::command]
pub async fn get_hud_mode(app: AppHandle) -> String {
    windows::get_hud_mode(&app)
}

#[tauri::command]
pub fn get_hud_protected() -> bool {
    windows::get_hud_protected()
}

#[tauri::command]
pub async fn set_hud_protected(app: AppHandle, protected: bool) -> Result<bool, String> {
    windows::set_hud_protected(&app, protected)
}

#[tauri::command]
pub async fn get_hud_screen_info(app: AppHandle) -> windows::HudScreenInfo {
    windows::get_hud_screen_info(&app)
}

#[tauri::command]
pub fn get_toast_payload() -> Option<windows::ToastPayload> {
    windows::get_toast_payload()
}

#[tauri::command]
pub async fn hide_protected_toast(app: AppHandle) {
    windows::hide_protected_toast(&app);
}

#[tauri::command]
pub async fn set_hud_pinned(app: AppHandle, pinned: bool) -> Result<bool, String> {
    windows::set_hud_pinned(&app, pinned)
}

#[tauri::command]
pub fn get_hud_pinned() -> bool {
    windows::is_hud_pinned()
}

#[tauri::command]
pub async fn toggle_hud_maximize(app: AppHandle) -> Result<bool, String> {
    windows::toggle_hud_maximize(&app)
}

#[tauri::command]
pub async fn pick_chat_attachment(app: AppHandle) -> Option<String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Приложить файл к вопросу")
        .pick_file(move |p| {
            let _ = tx.send(p);
        });
    rx.await
        .ok()
        .flatten()
        .and_then(|p| p.into_path().ok())
        .map(|p| p.to_string_lossy().into_owned())
}

#[tauri::command]
pub async fn show_main_window(app: AppHandle) {
    windows::hide_tray_panel(&app);
    windows::show_main_window(&app);
}

#[tauri::command]
pub async fn open_recording_in_main_window(app: AppHandle, recording_id: String) {
    windows::hide_tray_panel(&app);
    windows::show_main_window(&app);
    let _ = app.emit("nav:recording", &recording_id);
}

#[tauri::command]
pub async fn save_text_file(
    app: AppHandle,
    default_name: String,
    content: String,
) -> Result<bool, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Сохранить файл")
        .set_file_name(&default_name)
        .save_file(move |p| {
            let _ = tx.send(p);
        });
    let Some(file_path) = rx.await.ok().flatten() else {
        return Ok(false);
    };
    let path = file_path
        .into_path()
        .map_err(|_| "Не удалось определить путь для сохранения".to_string())?;
    tokio::task::spawn_blocking(move || std::fs::write(&path, content.as_bytes()))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("Не удалось записать файл: {e}"))?;
    Ok(true)
}

#[tauri::command]
pub async fn hide_tray_panel(app: AppHandle) {
    windows::hide_tray_panel(&app);
}

#[tauri::command]
pub fn get_live_segments(state: State<'_, AppState>) -> Vec<LiveSegment> {
    state.recorder.live_segments()
}

#[tauri::command]
pub fn get_live_chat(state: State<'_, AppState>) -> Vec<ChatEntry> {
    state.recorder.live_chat()
}

#[tauri::command]
pub fn get_live_summary(state: State<'_, AppState>) -> meet_llm::LiveSummaryState {
    state.recorder.live_summary()
}

#[tauri::command]
pub fn list_harness_commands(
    state: State<'_, AppState>,
    recording_id: Option<String>,
) -> meet_llm::HarnessCommandsPayload {
    let provider = {
        let s = state.settings.read().unwrap();
        s.llm.provider.clone()
    };
    let cwd = recording_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .and_then(|id| state.store.recording_dir(id).ok())
        .or_else(|| {
            let s = state.settings.read().unwrap();
            s.knowledge_dir()
        });
    meet_llm::discover_harness_commands(&provider, cwd.as_deref())
}

#[tauri::command]
pub fn get_live_dnd(state: State<'_, AppState>) -> bool {
    state.recorder.live_dnd()
}

#[tauri::command]
pub fn set_live_dnd(state: State<'_, AppState>, dnd: bool) {
    state.recorder.set_live_dnd(dnd);
}

#[tauri::command]
pub fn get_live_yolo(state: State<'_, AppState>) -> bool {
    state.recorder.live_yolo()
}

#[tauri::command]
pub fn set_live_yolo(state: State<'_, AppState>, on: bool) -> bool {
    state.recorder.set_live_yolo(on)
}

#[tauri::command]
pub fn clear_live_chat(state: State<'_, AppState>) -> Result<(), String> {
    state.recorder.clear_live_chat()
}

#[tauri::command]
pub fn save_pasted_image(
    state: State<'_, AppState>,
    recording_id: Option<String>,
    data_base64: String,
    ext: Option<String>,
) -> Result<String, String> {
    let clean_ext = ext
        .as_deref()
        .unwrap_or("png")
        .trim()
        .trim_start_matches('.')
        .to_ascii_lowercase();
    let safe_ext = match clean_ext.as_str() {
        "png" | "jpg" | "jpeg" | "webp" | "gif" => clean_ext.as_str(),
        _ => "png",
    };
    let payload = data_base64
        .split_once("base64,")
        .map(|(_, b)| b)
        .unwrap_or(data_base64.as_str());
    let bytes = decode_base64(payload).map_err(|e| format!("Некорректные данные изображения: {e}"))?;
    if bytes.is_empty() || bytes.len() > 25 * 1024 * 1024 {
        return Err("Размер вставленного изображения вне допустимого диапазона (до 25 МБ)".into());
    }
    let dir = if let Some(id) = recording_id.as_deref().filter(|s| !s.trim().is_empty()) {
        state
            .store
            .recording_dir(id)
            .map_err(|e| e.to_string())?
            .join("assistant")
            .join("files")
    } else {
        state.paths.data_dir.join("live-attachments")
    };
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let uid = &uuid::Uuid::new_v4().simple().to_string()[..6];
    let target = dir.join(format!("paste-{stamp}-{uid}.{safe_ext}"));
    std::fs::write(&target, &bytes).map_err(|e| e.to_string())?;
    Ok(target.to_string_lossy().into_owned())
}

fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in input.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return Err("недопустимый символ base64".into()),
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

#[tauri::command]
pub async fn ask_live_assistant(
    state: State<'_, AppState>,
    message: String,
    attachments: Option<Vec<String>>,
) -> Result<ChatEntry, String> {
    let recorder = state.recorder.clone();
    let att = attachments.unwrap_or_default();
    tokio::task::spawn_blocking(move || recorder.ask_live_assistant(message, att))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn click_live_button(
    state: State<'_, AppState>,
    label: String,
) -> Result<ChatEntry, String> {
    let recorder = state.recorder.clone();
    tokio::task::spawn_blocking(move || recorder.click_live_button(label))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn react_live_message(
    state: State<'_, AppState>,
    message_id: String,
    kind: String,
) -> Result<Option<ChatEntry>, String> {
    let recorder = state.recorder.clone();
    tokio::task::spawn_blocking(move || recorder.react_live_message(message_id, kind))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn refresh_live_summary(
    state: State<'_, AppState>,
) -> Result<meet_llm::LiveSummaryState, String> {
    let recorder = state.recorder.clone();
    tokio::task::spawn_blocking(move || recorder.refresh_live_summary())
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn pick_folder(app: AppHandle, title: Option<String>) -> Option<String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let mut dlg = app.dialog().file();
    if let Some(t) = title {
        dlg = dlg.set_title(t);
    }
    dlg.pick_folder(move |p| {
        let _ = tx.send(p);
    });
    rx.await
        .ok()
        .flatten()
        .and_then(|p| p.into_path().ok())
        .map(|p| p.to_string_lossy().into_owned())
}

#[tauri::command]
pub fn open_path(path: String) -> Result<(), String> {
    reveal_path(Path::new(&path))
}

#[tauri::command]
pub fn set_autostart(
    app: AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<Settings, String> {
    let actual = system::apply_autostart(enabled)?;
    let updated = {
        let mut guard = state.settings.write().unwrap();
        guard.ui.autostart = actual;
        guard.save(&state.paths).map_err(|e| e.to_string())?;
        guard.clone()
    };
    let _ = app.emit("settings:updated", &updated);
    Ok(updated)
}

#[tauri::command]
pub async fn check_audio_process_tap(seconds: Option<u32>) -> Result<ProcessTapCheck, String> {
    let secs = seconds.unwrap_or(3);
    tokio::task::spawn_blocking(move || check_process_tap(secs))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn get_hotwords(state: State<'_, AppState>) -> String {
    system::read_hotwords(&state.paths)
}

#[tauri::command]
pub fn save_hotwords(state: State<'_, AppState>, text: String) -> Result<(), String> {
    system::save_hotwords(&state.paths, &text)
}

#[tauri::command]
pub fn get_replacements(state: State<'_, AppState>) -> Vec<ReplacementRule> {
    system::read_replacements(&state.paths)
}

#[tauri::command]
pub fn save_replacements(
    state: State<'_, AppState>,
    rules: Vec<ReplacementRule>,
) -> Result<(), String> {
    system::save_replacements(&state.paths, &rules)
}

#[tauri::command]
pub fn apply_text_fix(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    find: String,
    replace: String,
    save_rule: Option<bool>,
) -> Result<usize, String> {
    let dir = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    let rule = ReplacementRule {
        find,
        replace,
        case_sensitive: false,
    };
    let changed = system::apply_replacements_to_folder(&dir, std::slice::from_ref(&rule));
    if save_rule.unwrap_or(false) && !rule.find.trim().is_empty() {
        let mut rules = system::read_replacements(&state.paths);
        let new_key = system::fold_yo(&rule.find.trim().to_lowercase());
        if !rules
            .iter()
            .any(|r| system::fold_yo(&r.find.trim().to_lowercase()) == new_key)
        {
            rules.push(rule);
            let _ = system::save_replacements(&state.paths, &rules);
        }
    }
    if changed > 0 {
        let _ = state.store.reindex_id(&id);
        let _ = app.emit("library:updated", &id);
    }
    Ok(changed)
}

#[tauri::command]
pub fn get_owner_voice(state: State<'_, AppState>) -> OwnerVoiceStatus {
    let s = state.settings.read().unwrap();
    system::get_owner_voice(&state.paths, &s)
}

#[tauri::command]
pub async fn enroll_owner_voice(
    state: State<'_, AppState>,
    seconds: Option<u32>,
) -> Result<OwnerVoiceStatus, String> {
    let paths = state.paths.clone();
    let settings = state.settings.read().unwrap().clone();
    let secs = seconds.unwrap_or(5);
    tokio::task::spawn_blocking(move || system::enroll_owner_voice(&paths, &settings, secs))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn delete_owner_voice(state: State<'_, AppState>) -> Result<OwnerVoiceStatus, String> {
    let s = state.settings.read().unwrap();
    system::delete_owner_voice(&state.paths, &s)
}

#[tauri::command]
pub async fn derive_owner_voice(
    state: State<'_, AppState>,
    recording_id: Option<String>,
) -> Result<OwnerVoiceStatus, String> {
    let paths = state.paths.clone();
    let settings = state.settings.read().unwrap().clone();
    let store = state.store.clone();
    tokio::task::spawn_blocking(move || {
        system::derive_owner_voice(&paths, &settings, &store, recording_id.as_deref())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn pick_and_set_voice_avatar(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
) -> Result<bool, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Выбрать фото для голоса")
        .add_filter("Изображения", &["png", "jpg", "jpeg", "webp"])
        .pick_file(move |p| {
            let _ = tx.send(p);
        });
    let Some(picked) = rx.await.ok().flatten().and_then(|p| p.into_path().ok()) else {
        return Ok(false);
    };
    state
        .store
        .set_voice_avatar(&name, &picked)
        .map_err(|e| e.to_string())?;
    let _ = app.emit("library:updated", "");
    Ok(true)
}

#[tauri::command]
pub fn delete_voice_avatar(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
) -> Result<(), String> {
    state
        .store
        .delete_voice_avatar(&name)
        .map_err(|e| e.to_string())?;
    let _ = app.emit("library:updated", "");
    Ok(())
}

#[tauri::command]
pub async fn list_llm_models(
    state: State<'_, AppState>,
    provider: Option<String>,
) -> Result<Vec<ModelOption>, String> {
    let cfg = LlmConfig::from(&state.settings.read().unwrap().llm);
    tokio::task::spawn_blocking(move || list_provider_models(&cfg, provider.as_deref()))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn test_llm_provider(
    state: State<'_, AppState>,
    provider: Option<String>,
) -> Result<ProviderCheckResult, String> {
    let cfg = LlmConfig::from(&state.settings.read().unwrap().llm);
    tokio::task::spawn_blocking(move || test_provider_connection(&cfg, provider.as_deref()))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn get_diagnostics(state: State<'_, AppState>) -> Result<DiagnosticsPayload, String> {
    let paths = state.paths.clone();
    let settings = state.settings.read().unwrap().clone();
    tokio::task::spawn_blocking(move || system::get_diagnostics(&paths, &settings))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn check_for_updates() -> Result<UpdateInfo, String> {
    tokio::task::spawn_blocking(system::check_for_updates)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn notify_update_available(app: AppHandle, version: String, is_prerelease: bool) {
    use tauri_plugin_notification::NotificationExt;
    let clean = version.trim();
    if clean.is_empty() {
        return;
    }
    let kind = if is_prerelease {
        "тестовая версия"
    } else {
        "новая версия"
    };
    let title = format!("Доступен Meet {clean}");
    let body = format!("Вышла {kind} Meet {clean}. Откройте приложение, чтобы обновиться.");
    let _ = app.notification().builder().title(&title).body(&body).show();
}

#[tauri::command]
pub async fn download_and_install_update(
    app: AppHandle,
    state: State<'_, AppState>,
    asset_url: String,
    asset_name: String,
    checksums_url: Option<String>,
) -> Result<system::UpdateInstallResult, String> {
    if state.recorder.is_recording() {
        return Err("Остановите текущую запись, чтобы установить обновление".into());
    }
    let app_prog = app.clone();
    let res = tokio::task::spawn_blocking(move || {
        system::download_and_install_update(
            &asset_url,
            &asset_name,
            checksums_url.as_deref(),
            |p| {
                let _ = app_prog.emit("update:progress", &p);
            },
        )
    })
    .await
    .map_err(|e| e.to_string())??;

    if res.restarting {
        let app_exit = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(450));
            app_exit.exit(0);
        });
    }
    Ok(res)
}

#[tauri::command]
pub async fn scan_legacy_cleanup(
    state: State<'_, AppState>,
) -> Result<system::LegacyCleanupReport, String> {
    let paths = state.paths.clone();
    let settings = state.settings.read().unwrap().clone();
    tokio::task::spawn_blocking(move || system::scan_legacy_artifacts(&paths, &settings))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn run_legacy_cleanup(
    state: State<'_, AppState>,
    selected_ids: Option<Vec<String>>,
) -> Result<system::LegacyCleanupResult, String> {
    let paths = state.paths.clone();
    let settings = state.settings.read().unwrap().clone();
    tokio::task::spawn_blocking(move || {
        system::clean_legacy_artifacts_selected(&paths, &settings, selected_ids.as_deref())
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn create_backup(
    state: State<'_, AppState>,
    target_dir: Option<String>,
) -> Result<system::BackupResult, String> {
    let paths = state.paths.clone();
    let settings = state.settings.read().unwrap().clone();
    let dir_opt = target_dir
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    tokio::task::spawn_blocking(move || system::create_backup(&paths, &settings, dir_opt.as_deref()))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn get_glossary(state: State<'_, AppState>) -> String {
    system::read_glossary(&state.paths)
}

#[tauri::command]
pub fn save_glossary(state: State<'_, AppState>, text: String) -> Result<(), String> {
    system::write_glossary(&state.paths, &text)
}

#[tauri::command]
pub async fn test_hook(
    state: State<'_, AppState>,
    event: Option<String>,
    recording_id: Option<String>,
) -> Result<crate::hooks::HookRunReport, String> {
    let paths = state.paths.clone();
    let settings = state.settings.read().unwrap().clone();
    let ev = crate::hooks::HookEvent::parse(event.as_deref().unwrap_or("post_record"));
    let (rec_id, folder, title) = if let Some(id) = recording_id.filter(|s| !s.trim().is_empty()) {
        let dir = state
            .store
            .recording_dir(&id)
            .unwrap_or_else(|_| settings.recordings_dir(&paths).join(&id));
        let t = state
            .store
            .get_recording_detail(&id)
            .ok()
            .and_then(|d| d.meta.title);
        (id, dir, t)
    } else if let Ok(list) = state.store.list_recordings(&LibraryQuery {
        limit: Some(1),
        ..Default::default()
    }) {
        if let Some(first) = list.first() {
            let dir = state
                .store
                .recording_dir(&first.id)
                .unwrap_or_else(|_| settings.recordings_dir(&paths).join(&first.id));
            (first.id.clone(), dir, Some(first.title.clone()))
        } else {
            let sample_id = "2026-12-16_12-00".to_string();
            (
                sample_id.clone(),
                settings.recordings_dir(&paths).join(&sample_id),
                Some("Тестовая встреча".into()),
            )
        }
    } else {
        let sample_id = "2026-12-16_12-00".to_string();
        (
            sample_id.clone(),
            settings.recordings_dir(&paths).join(&sample_id),
            Some("Тестовая встреча".into()),
        )
    };
    tokio::task::spawn_blocking(move || {
        crate::hooks::fire_hook(&paths, &settings, ev, &folder, &rec_id, title.as_deref(), true)
            .ok_or_else(|| "Не удалось выполнить тестовый запуск хука".to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn get_hook_history() -> Vec<crate::hooks::HookRunReport> {
    crate::hooks::recent_hook_runs()
}

#[tauri::command]
pub fn get_cli_status() -> system::CliInstallStatus {
    system::cli_install_status()
}

#[tauri::command]
pub async fn install_cli_in_path() -> Result<system::CliInstallStatus, String> {
    tokio::task::spawn_blocking(system::install_cli_in_path)
        .await
        .map_err(|e| e.to_string())?
}

#[derive(Debug, Deserialize)]
pub struct ImproveEditInput {
    pub index: usize,
    pub new_text: String,
}

#[derive(Debug, Deserialize)]
pub struct SplitAssignmentInput {
    pub index: usize,
    pub speaker: String,
}

#[tauri::command]
pub async fn preview_improve_transcript(
    state: State<'_, AppState>,
    id: String,
    scope: Option<String>,
    provider: Option<String>,
    model: Option<String>,
) -> Result<Vec<ImproveEdit>, String> {
    let folder = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    let cfg = llm_config_with_override(&state.settings.read().unwrap().llm, provider, model);
    let data_dir = state.paths.data_dir.clone();
    let scope_val = scope.unwrap_or_else(|| "terms".to_string());
    tokio::task::spawn_blocking(move || {
        let gloss = meet_llm::load_lexicon_for_llm(&data_dir);
        llm_preview_improve_transcript(&folder, &cfg, gloss.as_deref(), &scope_val)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn apply_improve_edits(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    edits: Vec<ImproveEditInput>,
) -> Result<usize, String> {
    let folder = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    let store = state.store.clone();
    let rec_id = id.clone();
    let pairs: Vec<(usize, String)> = edits.into_iter().map(|e| (e.index, e.new_text)).collect();
    let applied = tokio::task::spawn_blocking(move || {
        let indices: Vec<usize> = pairs.iter().map(|(idx, _)| *idx).collect();
        let out = llm_apply_improve_edits(&folder, &pairs).map_err(|e| e.to_string())?;
        if out > 0 {
            meet_store::speakers::invalidate_words_for_indices(&folder, &indices);
            if let Ok(raw) = std::fs::read_to_string(folder.join("transcript.json")) {
                if let Ok(tr) = serde_json::from_str::<meet_core::Transcript>(&raw) {
                    meet_store::speakers::sync_transcript_markdown(&folder, &tr.segments);
                }
            }
        }
        let _ = store.reindex_id(&rec_id);
        Ok::<usize, String>(out)
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("library:updated", &id);
    Ok(applied)
}

#[tauri::command]
pub fn cancel_job(state: State<'_, AppState>, recording_id: String) -> bool {
    state.jobs.cancel_job(&recording_id)
}

#[tauri::command]
pub fn rediarize_recording(
    state: State<'_, AppState>,
    id: String,
    voice_threshold: Option<f32>,
    force_audio: Option<bool>,
) -> Result<JobInfo, String> {
    let dir = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    let settings = state.settings.read().unwrap().clone();
    state.jobs.enqueue_rediarize(
        id,
        dir,
        &state.paths,
        &settings,
        voice_threshold,
        force_audio.unwrap_or(false),
    )
}

#[tauri::command]
pub async fn preview_split_speaker(
    state: State<'_, AppState>,
    id: String,
    speaker_name: String,
) -> Result<SplitPreview, String> {
    let dir = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    let models_dir = state.settings.read().unwrap().models_dir(&state.paths);
    tokio::task::spawn_blocking(move || {
        meet_ml::preview_split_speaker(&models_dir, &dir, &speaker_name)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn apply_split_speaker(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    assignments: Vec<SplitAssignmentInput>,
) -> Result<usize, String> {
    let dir = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    let store = state.store.clone();
    let rec_id = id.clone();
    let pairs: Vec<(usize, String)> = assignments
        .into_iter()
        .map(|a| (a.index, a.speaker))
        .collect();
    let changed = tokio::task::spawn_blocking(move || {
        let out = meet_ml::apply_split_speaker(&dir, &pairs).map_err(|e| e.to_string())?;
        let _ = store.reindex_id(&rec_id);
        Ok::<usize, String>(out)
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("library:updated", &id);
    Ok(changed)
}

#[tauri::command]
pub async fn split_recording_speaker(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    speaker_name: String,
) -> Result<serde_json::Value, String> {
    let dir = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    let models_dir = state.settings.read().unwrap().models_dir(&state.paths);
    let store = state.store.clone();
    let rec_id = id.clone();
    let (name_a, name_b, moved) = tokio::task::spawn_blocking(move || {
        meet_ml::split_speaker_in_recording(&models_dir, &dir, &speaker_name)
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = store.reindex_id(&rec_id);
    let _ = app.emit("library:updated", &rec_id);
    Ok(serde_json::json!({
        "name_a": name_a,
        "name_b": name_b,
        "moved": moved,
    }))
}

#[tauri::command]
pub fn set_recording_group(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    group_id: Option<String>,
) -> Result<RecordingSummary, String> {
    let summary = state
        .store
        .set_group(&id, group_id)
        .map_err(|e| e.to_string())?;
    let _ = app.emit("library:updated", &id);
    Ok(summary)
}

#[tauri::command]
pub async fn merge_recordings(
    app: AppHandle,
    state: State<'_, AppState>,
    ids: Vec<String>,
    title: Option<String>,
    keep_originals: Option<bool>,
) -> Result<RecordingSummary, String> {
    let store = state.store.clone();
    let bitrate = state.settings.read().unwrap().recording.opus_bitrate_kbps;
    let keep = keep_originals.unwrap_or(true);
    if !keep {
        for id in &ids {
            state.pty.kill_for_recording(id);
        }
    }
    let summary = tokio::task::spawn_blocking(move || {
        system::merge_recordings(&store, &ids, title, keep, bitrate)
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("library:updated", &summary.id);
    Ok(summary)
}

#[tauri::command]
pub fn list_categories(state: State<'_, AppState>) -> Vec<CategoryDef> {
    system::list_categories(&state.paths)
}

#[tauri::command]
pub fn save_categories(
    app: AppHandle,
    state: State<'_, AppState>,
    categories: Vec<CategoryDef>,
) -> Result<(), String> {
    system::save_categories(&state.paths, &categories)?;
    let _ = app.emit("library:updated", "");
    Ok(())
}

#[tauri::command]
pub fn list_groups(state: State<'_, AppState>) -> Vec<GroupDef> {
    let rec_dir = state.store.recordings_dir();
    system::list_groups(&state.paths, &rec_dir)
}

#[tauri::command]
pub fn save_groups(
    app: AppHandle,
    state: State<'_, AppState>,
    groups: Vec<GroupDef>,
) -> Result<(), String> {
    let rec_dir = state.store.recordings_dir();
    system::save_groups(&state.paths, &rec_dir, &groups)?;
    let _ = app.emit("library:updated", "");
    Ok(())
}

#[tauri::command]
pub async fn pick_and_import_audio(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Option<RecordingSummary>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Импортировать аудио или видеофайл")
        .add_filter(
            "Аудио и видео",
            &[
                "opus", "wav", "mp3", "m4a", "ogg", "flac", "webm", "mp4", "mov", "mkv",
            ],
        )
        .pick_file(move |p| {
            let _ = tx.send(p);
        });
    let picked = rx.await.ok().flatten();
    let Some(file_path) = picked else {
        return Ok(None);
    };
    let path = file_path
        .into_path()
        .map_err(|e| format!("Некорректный путь файла: {e}"))?;
    let store = state.store.clone();
    let summary = tokio::task::spawn_blocking(move || {
        store.import_audio_file(&path).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("library:updated", &summary.id);
    if let Ok(dir) = state.store.recording_dir(&summary.id) {
        let settings = state.settings.read().unwrap().clone();
        let _ = state
            .jobs
            .enqueue_transcribe(summary.id.clone(), dir, &state.paths, &settings);
    }
    Ok(Some(summary))
}

fn current_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    }
}

fn reveal_path(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(path)
            .spawn()
            .map_err(|e| format!("Не удалось открыть Finder: {e}"))?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("explorer")
            .arg(path)
            .spawn()
            .map_err(|e| format!("Не удалось открыть Проводник: {e}"))?;
        Ok(())
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map_err(|e| format!("Не удалось открыть папку: {e}"))?;
        Ok(())
    }
}

#[tauri::command]
pub async fn pty_spawn(
    app: AppHandle,
    state: State<'_, AppState>,
    recording_id: String,
    provider: String,
    cols: u16,
    rows: u16,
    resume: Option<bool>,
) -> Result<String, String> {
    let folder = state
        .store
        .recording_dir(&recording_id)
        .map_err(|e| e.to_string())?;
    let paths = state.paths.clone();
    let settings = state.settings.read().unwrap().clone();
    let pty = state.pty.clone();
    let do_resume = resume.unwrap_or(false);
    tokio::task::spawn_blocking(move || {
        pty.spawn(
            app,
            recording_id,
            folder,
            &provider,
            cols,
            rows,
            do_resume,
            &paths,
            &settings,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn pty_write(
    state: State<'_, AppState>,
    session_id: String,
    data: String,
) -> Result<(), String> {
    state.pty.write(&session_id, &data)
}

#[tauri::command]
pub fn pty_resize(
    state: State<'_, AppState>,
    session_id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    state.pty.resize(&session_id, cols, rows)
}

#[tauri::command]
pub fn pty_kill(state: State<'_, AppState>, session_id: String) {
    state.pty.kill(&session_id);
}

// ── Брифинг по голосу ─────────────────────────────────────────────────────

#[tauri::command]
pub fn get_live_briefings(state: State<'_, AppState>) -> Vec<meet_core::SpeakerBriefing> {
    state.recorder.live_briefings()
}

#[tauri::command]
pub fn get_speaker_briefing(
    state: State<'_, AppState>,
    name: String,
) -> Result<Option<meet_core::SpeakerBriefing>, String> {
    state
        .store
        .build_speaker_briefing(&name, 0.0)
        .map_err(|e| e.to_string())
}

// ── Зрение ассистента и автослайды экрана ─────────────────────────────────

#[derive(serde::Serialize)]
pub struct CapturedSlideResponse {
    pub slide: meet_core::SlideCapture,
    pub path: String,
}

#[tauri::command]
pub async fn capture_live_slide(
    state: State<'_, AppState>,
    caption: Option<String>,
) -> Result<CapturedSlideResponse, String> {
    let rec = state.recorder.clone();
    tokio::task::spawn_blocking(move || {
        let (slide, path) = rec.capture_live_slide(true, caption)?;
        Ok(CapturedSlideResponse {
            slide,
            path: path.to_string_lossy().into_owned(),
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn get_live_slides(state: State<'_, AppState>) -> Vec<meet_core::SlideCapture> {
    state.recorder.live_slides()
}

#[tauri::command]
pub fn get_live_auto_slides(state: State<'_, AppState>) -> bool {
    state.recorder.live_auto_slides()
}

#[tauri::command]
pub fn set_live_auto_slides(state: State<'_, AppState>, on: bool) -> bool {
    state.recorder.set_live_auto_slides(on)
}

#[tauri::command]
pub fn get_recording_slides(
    state: State<'_, AppState>,
    recording_id: String,
) -> Result<Vec<meet_core::SlideCapture>, String> {
    state
        .store
        .list_recording_slides(&recording_id)
        .map_err(|e| e.to_string())
}

// ── Живая повестка встречи ────────────────────────────────────────────────

#[tauri::command]
pub fn get_live_agenda(state: State<'_, AppState>) -> Vec<meet_core::AgendaItem> {
    state.recorder.live_agenda()
}

#[tauri::command]
pub fn set_live_agenda(
    state: State<'_, AppState>,
    items: Vec<meet_core::AgendaItem>,
) -> Result<Vec<meet_core::AgendaItem>, String> {
    state.recorder.set_live_agenda(items)
}

#[tauri::command]
pub fn toggle_live_agenda_item(
    state: State<'_, AppState>,
    id: String,
    done: bool,
) -> Result<Vec<meet_core::AgendaItem>, String> {
    state.recorder.toggle_live_agenda_item(&id, done)
}

#[tauri::command]
pub fn get_recording_agenda(
    state: State<'_, AppState>,
    recording_id: String,
) -> Result<Vec<meet_core::AgendaItem>, String> {
    state
        .store
        .get_recording_agenda(&recording_id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn save_recording_agenda(
    state: State<'_, AppState>,
    recording_id: String,
    items: Vec<meet_core::AgendaItem>,
) -> Result<(), String> {
    state
        .store
        .save_recording_agenda(&recording_id, &items)
        .map_err(|e| e.to_string())
}

fn launch_terminal_at(dir: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .args(["-a", "Terminal"])
            .arg(dir)
            .spawn()
            .map_err(|e| format!("Не удалось открыть Терминал: {e}"))?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        // Предпочитаем Windows Terminal, при отсутствии — PowerShell
        if Command::new("wt")
            .arg("-d")
            .arg(dir)
            .spawn()
            .is_err()
        {
            let escaped_dir = dir.display().to_string().replace('\'', "''");
            Command::new("cmd")
                .args(["/C", "start", "powershell", "-NoExit", "-Command"])
                .arg(format!("Set-Location -LiteralPath '{escaped_dir}'"))
                .spawn()
                .map_err(|e| format!("Не удалось открыть терминал: {e}"))?;
        }
        Ok(())
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let _ = dir;
        Err("Открытие терминала пока поддерживается на macOS и Windows".into())
    }
}
