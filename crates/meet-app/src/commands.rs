//! Типизированные команды Tauri IPC для фронтенда Meet 1.0.

use crate::jobs::{JobInfo, JobManager};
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
    ask_assistant_streaming as llm_ask_assistant_streaming, clear_chat as llm_clear_chat,
    detect_providers, generate_analysis as llm_generate_analysis,
    generate_summary as llm_generate_summary, generate_title as llm_generate_title,
    improve_transcript as llm_improve_transcript, list_provider_models,
    preview_improve_transcript as llm_preview_improve_transcript, ImproveEdit, LlmConfig,
    ModelOption, ProviderInfo,
};
use meet_ml::models::ModelStatus;
use meet_ml::SplitPreview;
use meet_store::{ExportResult, SpeakerPanelData, Store};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, RwLock};
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_dialog::DialogExt;

pub struct AppState {
    pub paths: AppPaths,
    pub settings: Arc<RwLock<Settings>>,
    pub store: Arc<Store>,
    pub jobs: JobManager,
    pub recorder: Arc<RecorderManager>,
    pub media_port: u16,
    pub media_token: String,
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
    let updated = {
        let mut guard = state.settings.write().unwrap();
        guard.apply_patch(patch).map_err(|e| e.to_string())?;
        guard.save(&state.paths).map_err(|e| e.to_string())?;
        guard.clone()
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
    state: State<'_, AppState>,
    name: String,
    role: Option<String>,
) -> Result<(), String> {
    state
        .store
        .set_voice_role(&name, role)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn rename_voice(
    state: State<'_, AppState>,
    old_name: String,
    new_name: String,
) -> Result<(), String> {
    state
        .store
        .rename_voice(&old_name, &new_name)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn delete_voice(state: State<'_, AppState>, name: String) -> Result<(), String> {
    state.store.delete_voice(&name).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn merge_voices(
    state: State<'_, AppState>,
    from_name: String,
    to_name: String,
) -> Result<(), String> {
    state
        .store
        .merge_voices(&from_name, &to_name)
        .map_err(|e| e.to_string())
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
) -> Result<RecordingSnapshot, String> {
    let recorder = state.recorder.clone();
    let temp = temporary.unwrap_or(false);
    tokio::task::spawn_blocking(move || recorder.start_recording(title, temp))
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

#[tauri::command]
pub async fn generate_summary(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<String, String> {
    let folder = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    let cfg = LlmConfig::from(&state.settings.read().unwrap().llm);
    let store = state.store.clone();
    let rec_id = id.clone();
    let md = tokio::task::spawn_blocking(move || {
        let out = llm_generate_summary(&folder, &cfg).map_err(|e| e.to_string())?;
        let _ = store.reindex_id(&rec_id);
        Ok::<String, String>(out)
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = app.emit("library:updated", &id);
    Ok(md)
}

#[tauri::command]
pub async fn generate_analysis(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<Analysis, String> {
    let folder = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    let cfg = LlmConfig::from(&state.settings.read().unwrap().llm);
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
) -> Result<String, String> {
    let folder = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    let cfg = LlmConfig::from(&state.settings.read().unwrap().llm);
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
) -> Result<usize, String> {
    let folder = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    let cfg = LlmConfig::from(&state.settings.read().unwrap().llm);
    let store = state.store.clone();
    let rec_id = id.clone();
    let edited = tokio::task::spawn_blocking(move || {
        let out = llm_improve_transcript(&folder, &cfg, None).map_err(|e| e.to_string())?;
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
) -> Result<ChatEntry, String> {
    let folder = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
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
    let stream_rec_id = id.clone();
    let reply = tokio::task::spawn_blocking(move || {
        let (_user, assistant) = llm_ask_assistant_streaming(
            &folder,
            &cfg,
            &profile,
            &autonomy,
            &kb_exclude,
            &message,
            quote.as_deref(),
            |delta| {
                let _ = app_for_stream.emit(
                    "assistant:chunk",
                    serde_json::json!({
                        "recording_id": stream_rec_id,
                        "delta": delta,
                    }),
                );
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
pub fn delete_recording(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), String> {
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
pub fn clear_live_chat(state: State<'_, AppState>) -> Result<(), String> {
    state.recorder.clear_live_chat()
}

#[tauri::command]
pub async fn ask_live_assistant(
    state: State<'_, AppState>,
    message: String,
) -> Result<ChatEntry, String> {
    let recorder = state.recorder.clone();
    tokio::task::spawn_blocking(move || recorder.ask_live_assistant(message))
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
) -> Result<system::LegacyCleanupResult, String> {
    let paths = state.paths.clone();
    let settings = state.settings.read().unwrap().clone();
    tokio::task::spawn_blocking(move || system::clean_legacy_artifacts(&paths, &settings))
        .await
        .map_err(|e| e.to_string())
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
) -> Result<Vec<ImproveEdit>, String> {
    let folder = state.store.recording_dir(&id).map_err(|e| e.to_string())?;
    let cfg = LlmConfig::from(&state.settings.read().unwrap().llm);
    let hotwords = system::read_hotwords(&state.paths);
    let scope_val = scope.unwrap_or_else(|| "terms".to_string());
    tokio::task::spawn_blocking(move || {
        let gloss = if hotwords.trim().is_empty() {
            None
        } else {
            Some(hotwords.as_str())
        };
        llm_preview_improve_transcript(&folder, &cfg, gloss, &scope_val)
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
        let out = llm_apply_improve_edits(&folder, &pairs).map_err(|e| e.to_string())?;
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
    let keep = keep_originals.unwrap_or(true);
    let summary =
        tokio::task::spawn_blocking(move || system::merge_recordings(&store, &ids, title, keep))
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
        .set_title("Импортировать аудиофайл")
        .add_filter(
            "Аудиофайлы",
            &["opus", "wav", "mp3", "m4a", "ogg", "flac", "webm"],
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
            Command::new("cmd")
                .args(["/C", "start", "powershell", "-NoExit", "-Command"])
                .arg(format!("Set-Location -LiteralPath '{}'", dir.display()))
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
