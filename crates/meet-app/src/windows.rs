//! Управление окнами приложения Meet 1.0:
//! - `main` — основное окно библиотеки и карточки встречи;
//! - `live-hud` — плавающее always-on-top окно живого ассистента (пилюля / чат / широкий режим);
//! - `tray-panel` — компактная всплывающая панель у иконки трея / Menu Bar.

use tauri::{AppHandle, LogicalPosition, LogicalSize, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent};

pub const MAIN_LABEL: &str = "main";
pub const HUD_LABEL: &str = "live-hud";
pub const TRAY_LABEL: &str = "tray-panel";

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

    let mut builder = WebviewWindowBuilder::new(
        app,
        HUD_LABEL,
        WebviewUrl::App("index.html?window=hud".into()),
    )
    .title("Meet — Живой ассистент")
    .inner_size(440.0, 560.0)
    .min_inner_size(300.0, 48.0)
    .always_on_top(true)
    .decorations(false)
    .resizable(true)
    .shadow(true);

    #[cfg(target_os = "macos")]
    {
        builder = builder.visible_on_all_workspaces(true);
    }

    let win = builder.build().map_err(|e| e.to_string())?;
    // Размещаем справа внизу/по центру, чтобы не перекрывать центр созвона
    if let Ok(Some(mon)) = win.current_monitor() {
        let scale = mon.scale_factor();
        let sw = mon.size().width as f64 / scale;
        let sh = mon.size().height as f64 / scale;
        let x = (sw - 464.0).max(24.0);
        let y = (sh - 600.0).max(48.0);
        let _ = win.set_position(LogicalPosition::new(x, y));
    }
    Ok(())
}

/// Переключить геометрию HUD: "pill" (1 строка), "chat" (440×560), "wide" (780×560 с живой расшифровкой).
pub fn set_hud_mode(app: &AppHandle, mode: &str) -> Result<(), String> {
    let Some(w) = app.get_webview_window(HUD_LABEL) else {
        return Ok(());
    };
    let (width, height) = match mode {
        "pill" => (340.0, 52.0),
        "wide" => (780.0, 560.0),
        _ => (440.0, 560.0),
    };
    w.set_size(LogicalSize::new(width, height))
        .map_err(|e| e.to_string())?;
    Ok(())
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
    .inner_size(308.0, 336.0)
    .resizable(false)
    .decorations(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .shadow(true)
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
    let panel_w = 308.0;
    let panel_h = 336.0;

    let (x, y) = if cfg!(target_os = "macos") {
        // На macOS Menu Bar сверху — открываем панель чуть ниже иконки
        ((lx - panel_w / 2.0).max(12.0), (ly + 10.0).max(30.0))
    } else {
        // На Windows панель задач обычно снизу — открываем выше иконки
        ((lx - panel_w / 2.0).max(12.0), (ly - panel_h - 12.0).max(12.0))
    };
    let _ = w.set_position(LogicalPosition::new(x, y));
}
