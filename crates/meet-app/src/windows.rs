//! Управление окнами приложения Meet 1.0:
//! - `main` — основное окно библиотеки и карточки встречи;
//! - `live-hud` — плавающее прозрачное окно живого ассистента (пилюля / чат / широкий режим),
//!   без внешнего квадрата системной тени, с запоминанием позиции и закреплением поверх окон;
//! - `tray-panel` — компактная прозрачная всплывающая панель у иконки трея / Menu Bar.

use meet_core::paths::write_atomic;
use meet_core::AppPaths;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use tauri::{
    AppHandle, LogicalPosition, LogicalSize, Manager, PhysicalPosition, WebviewUrl,
    WebviewWindowBuilder, WindowEvent,
};

pub const MAIN_LABEL: &str = "main";
pub const HUD_LABEL: &str = "live-hud";
pub const TRAY_LABEL: &str = "tray-panel";

const LIVE_STATE_FILE: &str = "live_window.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct LiveWindowState {
    x: Option<i32>,
    y: Option<i32>,
    width: f64,
    height: f64,
    pinned: bool,
}

impl Default for LiveWindowState {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            width: 440.0,
            height: 560.0,
            pinned: true,
        }
    }
}

fn live_state_path() -> PathBuf {
    AppPaths::discover().data_dir.join(LIVE_STATE_FILE)
}

fn load_live_state() -> LiveWindowState {
    fs::read_to_string(live_state_path())
        .ok()
        .and_then(|s| serde_json::from_str::<LiveWindowState>(&s).ok())
        .unwrap_or_default()
}

fn save_live_state(st: &LiveWindowState) {
    if let Ok(bytes) = serde_json::to_vec_pretty(st) {
        let _ = write_atomic(&live_state_path(), &bytes);
    }
}

pub fn show_main_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(MAIN_LABEL) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Открыть или поднять плавающее окно живого ассистента (HUD поверх звонка).
pub fn open_live_hud(app: &AppHandle) -> Result<(), String> {
    if let Some(w) = app.get_webview_window(HUD_LABEL) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return Ok(());
    }

    let saved = load_live_state();
    let w_init = saved.width.clamp(320.0, 1200.0);
    let h_init = saved.height.clamp(56.0, 960.0);

    #[allow(unused_mut)]
    let mut builder = WebviewWindowBuilder::new(
        app,
        HUD_LABEL,
        WebviewUrl::App("index.html?window=hud".into()),
    )
    .title("Meet — Живой ассистент")
    .inner_size(w_init, h_init)
    .min_inner_size(300.0, 52.0)
    .always_on_top(saved.pinned)
    .decorations(false)
    .transparent(true)
    .resizable(true)
    .maximizable(true)
    // Выключаем системную тень окна: у frameless transparent-окна она рисует
    // полупрозрачный прямоугольный квадрат вокруг скруглённой карточки.
    .shadow(false);

    #[cfg(target_os = "macos")]
    {
        builder = builder.visible_on_all_workspaces(true);
    }

    let win = builder.build().map_err(|e| e.to_string())?;

    let restored = saved
        .x
        .zip(saved.y)
        .filter(|&(x, y)| position_is_visible(&win, x, y));

    if let Some((x, y)) = restored {
        let _ = win.set_position(PhysicalPosition::new(x, y));
    } else if let Ok(Some(mon)) = win.current_monitor().or_else(|_| win.primary_monitor()) {
        let scale = mon.scale_factor();
        let area = mon.work_area();
        let ax = area.position.x as f64 / scale;
        let ay = area.position.y as f64 / scale;
        let sw = area.size.width as f64 / scale;
        let sh = area.size.height as f64 / scale;
        let x = ax + (sw - w_init - 20.0).max(20.0);
        let y = ay + (sh - h_init - 36.0).max(40.0);
        let _ = win.set_position(LogicalPosition::new(x, y));
    }

    let _ = win.show();
    let _ = win.set_focus();

    // Запоминаем перемещение и размер окна HUD (игнорируем Windows -32000 при сворачивании)
    let win_track = win.clone();
    win.on_window_event(move |ev| match ev {
        WindowEvent::Moved(pos) => {
            if pos.x <= -10_000
                || pos.y <= -10_000
                || win_track.is_minimized().unwrap_or(false)
            {
                return;
            }
            let mut st = load_live_state();
            st.x = Some(pos.x);
            st.y = Some(pos.y);
            save_live_state(&st);
        }
        WindowEvent::Resized(size) => {
            if size.width == 0 || size.height == 0 || win_track.is_minimized().unwrap_or(false) {
                return;
            }
            if let Ok(scale) = win_track.scale_factor() {
                let lw = size.width as f64 / scale;
                let lh = size.height as f64 / scale;
                // Не перезаписываем развёрнутую высоту мини-пилюлей
                if lh >= 240.0 {
                    let mut st = load_live_state();
                    st.width = lw;
                    st.height = lh;
                    save_live_state(&st);
                }
            }
        }
        _ => {}
    });

    Ok(())
}

/// Проверить, что сохранённая точка (левый верхний угол окна) попадает в видимую область
/// хотя бы одного подключённого монитора (защита от `-32000` на Windows и отключённых экранов).
fn position_is_visible(win: &tauri::WebviewWindow, x: i32, y: i32) -> bool {
    if x <= -10_000 || y <= -10_000 {
        return false;
    }
    let Ok(monitors) = win.available_monitors() else {
        return false;
    };
    if monitors.is_empty() {
        return false;
    }
    monitors.iter().any(|m| {
        let area = m.work_area();
        let left = area.position.x - 80;
        let top = area.position.y - 20;
        let right = area.position.x + area.size.width as i32 - 80;
        let bottom = area.position.y + area.size.height as i32 - 48;
        x >= left && x <= right && y >= top && y <= bottom
    })
}

/// Переключить геометрию HUD: "pill" (1 строка), "chat" (440×560), "wide" (800×560 с живой расшифровкой).
pub fn set_hud_mode(app: &AppHandle, mode: &str) -> Result<(), String> {
    let Some(w) = app.get_webview_window(HUD_LABEL) else {
        return Ok(());
    };
    if w.is_maximized().unwrap_or(false) {
        let _ = w.unmaximize();
    }
    let (width, height) = match mode {
        "pill" => (360.0, 56.0),
        "wide" => (800.0, 560.0),
        _ => (440.0, 560.0),
    };
    w.set_size(LogicalSize::new(width, height))
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn set_hud_pinned(app: &AppHandle, pinned: bool) -> Result<bool, String> {
    if let Some(w) = app.get_webview_window(HUD_LABEL) {
        w.set_always_on_top(pinned).map_err(|e| e.to_string())?;
    }
    let mut st = load_live_state();
    st.pinned = pinned;
    save_live_state(&st);
    Ok(pinned)
}

pub fn is_hud_pinned() -> bool {
    load_live_state().pinned
}

pub fn toggle_hud_maximize(app: &AppHandle) -> Result<bool, String> {
    let Some(w) = app.get_webview_window(HUD_LABEL) else {
        return Ok(false);
    };
    let is_max = w.is_maximized().unwrap_or(false);
    if is_max {
        w.unmaximize().map_err(|e| e.to_string())?;
        Ok(false)
    } else {
        w.maximize().map_err(|e| e.to_string())?;
        Ok(true)
    }
}

pub fn close_live_hud(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(HUD_LABEL) {
        let _ = w.close();
    }
}

/// Показать или скрыть всплывающую панель трея у координат клика.
pub fn toggle_tray_panel(app: &AppHandle, click_x: f64, click_y: f64) {
    if let Some(w) = app.get_webview_window(TRAY_LABEL) {
        if w.is_visible().unwrap_or(false) {
            let _ = w.hide();
            return;
        }
        position_tray_panel(&w, click_x, click_y);
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }

    let Ok(win) = WebviewWindowBuilder::new(
        app,
        TRAY_LABEL,
        WebviewUrl::App("index.html?window=tray".into()),
    )
    .title("Meet")
    .inner_size(316.0, 344.0)
    .resizable(false)
    .decorations(false)
    .transparent(true)
    .always_on_top(true)
    .skip_taskbar(true)
    .shadow(false)
    .build()
    else {
        show_main_window(app);
        return;
    };

    position_tray_panel(&win, click_x, click_y);

    // Автоскрытие панели трея при потере фокуса
    let win_clone = win.clone();
    win.on_window_event(move |ev| {
        if let WindowEvent::Focused(false) = ev {
            let _ = win_clone.hide();
        }
    });
}

pub fn hide_tray_panel(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(TRAY_LABEL) {
        let _ = w.hide();
    }
}

fn position_tray_panel(w: &tauri::WebviewWindow, click_x: f64, click_y: f64) {
    let scale = w.scale_factor().unwrap_or(1.0);
    let lx = click_x / scale;
    let ly = click_y / scale;
    let panel_w = 316.0;
    let panel_h = 344.0;

    let (x, y) = if cfg!(target_os = "macos") {
        // На macOS Menu Bar сверху — открываем панель чуть ниже иконки
        ((lx - panel_w / 2.0).max(12.0), (ly + 10.0).max(30.0))
    } else {
        // На Windows панель задач обычно снизу — открываем выше иконки
        ((lx - panel_w / 2.0).max(12.0), (ly - panel_h - 12.0).max(12.0))
    };
    let _ = w.set_position(LogicalPosition::new(x, y));
}
