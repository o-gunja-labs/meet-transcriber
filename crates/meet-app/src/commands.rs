//! Типизированные команды Tauri IPC для фронтенда Meet 1.0.

use meet_core::{
    AppPaths, LibraryQuery, LibraryStats, RecordingDetail, RecordingSummary, Settings, VoiceProfile,
};
use meet_store::Store;
use serde::Serialize;
use serde_json::Value;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, RwLock};
use tauri::{AppHandle, Emitter, State};

pub struct AppState {
    pub paths: AppPaths,
    pub settings: RwLock<Settings>,
    pub store: Arc<Store>,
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
        version: env!("CARGO_PKG_VERSION").to_string(),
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
    let _ = app.emit("settings:updated", &updated);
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
