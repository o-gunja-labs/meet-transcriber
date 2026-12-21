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
#[cfg(target_os = "macos")]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, WebviewUrl,
    WebviewWindowBuilder, WindowEvent,
};

pub const MAIN_LABEL: &str = "main";
pub const HUD_LABEL: &str = "live-hud";
pub const TRAY_LABEL: &str = "tray-panel";
pub const TOAST_LABEL: &str = "notify-toast";

const LIVE_STATE_FILE: &str = "live_window.json";
const TRAY_BLUR_DEBOUNCE_MS: u64 = 250;

static LAST_TRAY_BLUR_MS: AtomicU64 = AtomicU64::new(0);
static TOAST_GEN: AtomicU64 = AtomicU64::new(0);
static LAST_TOAST: Mutex<Option<ToastPayload>> = Mutex::new(None);
#[cfg(target_os = "macos")]
static TRAY_OUTSIDE_MONITOR_INSTALLED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToastPayload {
    pub title: String,
    pub body: String,
    pub recording: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HudScreenInfo {
    pub monitor_count: usize,
    pub single_monitor: bool,
    pub work_width: f64,
    pub work_height: f64,
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
struct LiveWindowState {
    x: Option<i32>,
    y: Option<i32>,
    width: f64,
    height: f64,
    pinned: bool,
    mode: String,
    protected: bool,
    mode_user_set: bool,
}

impl Default for LiveWindowState {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            width: 800.0,
            height: 560.0,
            pinned: true,
            mode: "wide".to_string(),
            protected: true,
            mode_user_set: false,
        }
    }
}

fn normalize_hud_mode(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "compact" => "compact",
        "chat" => "chat",
        _ => "wide",
    }
}

fn hud_mode_size(mode: &str, info: &HudScreenInfo) -> (f64, f64) {
    if info.single_monitor {
        match mode {
            "pill" => (300.0, 50.0),
            "compact" => (340.0, 440.0),
            "chat" => (380.0, 500.0),
            _ => (
                (info.work_width * 0.52).clamp(560.0, 720.0),
                (info.work_height * 0.62).clamp(420.0, 500.0),
            ),
        }
    } else {
        match mode {
            "pill" => (360.0, 56.0),
            "compact" => (340.0, 440.0),
            "chat" => (440.0, 560.0),
            _ => (800.0, 560.0),
        }
    }
}

pub fn get_hud_screen_info(app: &AppHandle) -> HudScreenInfo {
    let ref_win = app
        .get_webview_window(HUD_LABEL)
        .or_else(|| app.get_webview_window(MAIN_LABEL));
    let monitor_count = ref_win
        .as_ref()
        .and_then(|w| w.available_monitors().ok())
        .map(|m| m.len())
        .unwrap_or(1);
    let mon = ref_win.as_ref().and_then(|w| {
        w.current_monitor()
            .ok()
            .flatten()
            .or_else(|| w.primary_monitor().ok().flatten())
    });
    let (work_width, work_height) = if let Some(m) = mon {
        let scale = m.scale_factor().max(0.5);
        let area = m.work_area();
        (area.size.width as f64 / scale, area.size.height as f64 / scale)
    } else {
        (1440.0, 900.0)
    };
    HudScreenInfo {
        monitor_count,
        single_monitor: monitor_count <= 1,
        work_width,
        work_height,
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
        let _ = w.set_content_protected(load_live_state().protected);
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return Ok(());
    }

    let saved = load_live_state();
    let screen_info = get_hud_screen_info(app);
    let mode = if !saved.mode_user_set && screen_info.single_monitor {
        "compact"
    } else {
        normalize_hud_mode(&saved.mode)
    };
    let (default_w, default_h) = hud_mode_size(mode, &screen_info);
    let (mut w_init, mut h_init) = if !saved.mode_user_set && screen_info.single_monitor {
        (default_w, default_h)
    } else {
        let min_width_for_mode = match mode {
            "wide" => 560.0,
            "compact" => 280.0,
            _ => 320.0,
        };
        (
            saved.width.max(min_width_for_mode).clamp(280.0, 1200.0),
            saved.height.clamp(56.0, 960.0),
        )
    };
    if mode == "wide" && screen_info.single_monitor {
        w_init = w_init.min((screen_info.work_width * 0.52).max(560.0));
        h_init = h_init.min((screen_info.work_height * 0.62).max(420.0));
    }

    #[allow(unused_mut)]
    let mut builder = WebviewWindowBuilder::new(
        app,
        HUD_LABEL,
        WebviewUrl::App("index.html?window=hud".into()),
    )
    .title("Meet — Живой ассистент")
    .inner_size(w_init, h_init)
    .min_inner_size(280.0, 48.0)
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
    let _ = win.set_content_protected(saved.protected);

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
        let margin = if screen_info.single_monitor { 16.0 } else { 20.0 };
        let x = ax + (sw - w_init - margin).max(16.0);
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
    let Ok(monitors) = win.available_monitors() else {
        return false;
    };
    let rects: Vec<(i32, i32, u32, u32)> = monitors
        .iter()
        .map(|m| {
            let area = m.work_area();
            (
                area.position.x,
                area.position.y,
                area.size.width,
                area.size.height,
            )
        })
        .collect();
    position_is_visible_in_rects(x, y, &rects)
}

pub(crate) fn position_is_visible_in_rects(
    x: i32,
    y: i32,
    rects: &[(i32, i32, u32, u32)],
) -> bool {
    if x <= -10_000 || y <= -10_000 || rects.is_empty() {
        return false;
    }
    rects.iter().any(|&(rx, ry, rw, rh)| {
        let left = rx - 80;
        let top = ry - 20;
        let right = rx + rw as i32 - 80;
        let bottom = ry + rh as i32 - 48;
        x >= left && x <= right && y >= top && y <= bottom
    })
}

/// Переключить геометрию HUD: "pill" (1 строка), "compact" (340×440), "chat" (380/440×500/560), "wide" (с живой расшифровкой).
/// Последний развёрнутый режим сохраняется в `live_window.json` (Issue #10).
pub fn set_hud_mode(app: &AppHandle, mode: &str) -> Result<(), String> {
    let info = get_hud_screen_info(app);
    let (width, height) = hud_mode_size(mode, &info);
    if matches!(mode, "compact" | "chat" | "wide") {
        let mut st = load_live_state();
        st.mode = mode.to_string();
        st.mode_user_set = true;
        st.width = width;
        st.height = height;
        save_live_state(&st);
    }
    let Some(w) = app.get_webview_window(HUD_LABEL) else {
        return Ok(());
    };
    if w.is_maximized().unwrap_or(false) {
        let _ = w.unmaximize();
    }
    w.set_size(LogicalSize::new(width, height))
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn get_hud_mode(app: &AppHandle) -> String {
    let st = load_live_state();
    if !st.mode_user_set && get_hud_screen_info(app).single_monitor {
        "compact".to_string()
    } else {
        normalize_hud_mode(&st.mode).to_string()
    }
}

pub fn get_hud_protected() -> bool {
    load_live_state().protected
}

pub fn set_hud_protected(app: &AppHandle, protected: bool) -> Result<bool, String> {
    if let Some(w) = app.get_webview_window(HUD_LABEL) {
        w.set_content_protected(protected)
            .map_err(|e| e.to_string())?;
    }
    let mut st = load_live_state();
    st.protected = protected;
    save_live_state(&st);
    let _ = app.emit("hud:protected_updated", protected);
    Ok(protected)
}

pub fn get_toast_payload() -> Option<ToastPayload> {
    LAST_TOAST.lock().ok().and_then(|g| g.clone())
}

pub fn hide_protected_toast(app: &AppHandle) {
    TOAST_GEN.fetch_add(1, Ordering::SeqCst);
    if let Some(w) = app.get_webview_window(TOAST_LABEL) {
        let _ = w.hide();
    }
}

/// Показать компактный защищённый тост в правом верхнем углу монитора (`set_content_protected(true)`),
/// который не виден на демонстрации экрана и не крадёт фокус у активного звонка.
pub fn show_protected_toast(
    app: &AppHandle,
    title: &str,
    body: &str,
    recording: bool,
    auto_dismiss_ms: u64,
) {
    let payload = ToastPayload {
        title: title.to_string(),
        body: body.to_string(),
        recording,
    };
    if let Ok(mut g) = LAST_TOAST.lock() {
        *g = Some(payload.clone());
    }
    let my_gen = TOAST_GEN.fetch_add(1, Ordering::SeqCst) + 1;

    let app_handle = app.clone();
    std::thread::spawn(move || {
        let toast_w = 340.0;
        let toast_h = 84.0;
        let win = if let Some(existing) = app_handle.get_webview_window(TOAST_LABEL) {
            existing
        } else {
            #[allow(unused_mut)]
            let mut builder = WebviewWindowBuilder::new(
                &app_handle,
                TOAST_LABEL,
                WebviewUrl::App("index.html?window=toast".into()),
            )
            .title("Meet")
            .inner_size(toast_w, toast_h)
            .visible(false)
            .resizable(false)
            .decorations(false)
            .transparent(true)
            .always_on_top(true)
            .skip_taskbar(true)
            .shadow(false)
            .focused(false);
            #[cfg(target_os = "macos")]
            {
                builder = builder.visible_on_all_workspaces(true);
            }
            match builder.build() {
                Ok(w) => w,
                Err(e) => {
                    tracing::warn!(error = %e, "Не удалось создать защищённый тост");
                    return;
                }
            }
        };

        let _ = win.set_content_protected(true);
        let mon = app_handle
            .get_webview_window(MAIN_LABEL)
            .and_then(|m| m.current_monitor().ok().flatten())
            .or_else(|| win.primary_monitor().ok().flatten());
        if let Some(m) = mon {
            let scale = m.scale_factor().max(0.5);
            let area = m.work_area();
            let ax = area.position.x as f64 / scale;
            let ay = area.position.y as f64 / scale;
            let sw = area.size.width as f64 / scale;
            let x = ax + (sw - toast_w - 16.0).max(16.0);
            let y = ay + 16.0;
            let _ = win.set_position(LogicalPosition::new(x, y));
        }

        let _ = app_handle.emit_to(TOAST_LABEL, "toast:show", &payload);

        #[cfg(target_os = "macos")]
        {
            let win_show = win.clone();
            let _ = app_handle.run_on_main_thread(move || {
                if let Ok(ptr) = win_show.ns_window() {
                    use objc2_app_kit::NSWindow;
                    // SAFETY: `ns_window()` возвращает валидный указатель на `NSWindow` на главном потоке AppKit.
                    unsafe {
                        let ns_win = &*(ptr as *const NSWindow);
                        ns_win.setLevel(25);
                        ns_win.setHidesOnDeactivate(false);
                        ns_win.orderFrontRegardless();
                    }
                } else {
                    let _ = win_show.show();
                }
            });
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = win.show();
        }
    });

    if auto_dismiss_ms > 0 {
        let app_hide = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(auto_dismiss_ms));
            if TOAST_GEN.load(Ordering::SeqCst) == my_gen {
                if let Some(w) = app_hide.get_webview_window(TOAST_LABEL) {
                    let _ = w.hide();
                }
            }
        });
    }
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
/// На macOS панель показывается через `NSWindow::orderFrontRegardless()` без активации
/// всего приложения, чтобы клик по иконке трея не вытаскивал главное окно поверх других программ.
pub fn toggle_tray_panel(app: &AppHandle, click_x: f64, click_y: f64) {
    if let Some(w) = app.get_webview_window(TRAY_LABEL) {
        if w.is_visible().unwrap_or(false) {
            let _ = w.hide();
            return;
        }
        // Защита от двойного срабатывания: клик по иконке трея сначала прячет открытую панель
        // (через Focused(false) или глобальный монитор кликов), а следом приходит TrayIconEvent::Click.
        let since_blur = now_epoch_ms().saturating_sub(LAST_TRAY_BLUR_MS.load(Ordering::Relaxed));
        if since_blur < TRAY_BLUR_DEBOUNCE_MS {
            return;
        }
        position_tray_panel(&w, click_x, click_y);
        present_tray_panel(app, &w);
        return;
    }

    let Ok(win) = WebviewWindowBuilder::new(
        app,
        TRAY_LABEL,
        WebviewUrl::App("index.html?window=tray".into()),
    )
    .title("Meet")
    .inner_size(316.0, 344.0)
    .visible(false)
    .resizable(false)
    .decorations(false)
    .transparent(true)
    .always_on_top(true)
    .skip_taskbar(true)
    .shadow(false)
    .build()
    else {
        tracing::warn!("Не удалось создать окно панели трея");
        return;
    };

    position_tray_panel(&win, click_x, click_y);
    present_tray_panel(app, &win);

    // Автоскрытие панели трея при потере фокуса (Windows/Linux и локальный фокус macOS)
    let win_clone = win.clone();
    win.on_window_event(move |ev| {
        if let WindowEvent::Focused(false) = ev {
            LAST_TRAY_BLUR_MS.store(now_epoch_ms(), Ordering::Relaxed);
            let _ = win_clone.hide();
        }
    });
}

/// Показать панель трея поверх текущего пространства, не поднимая главное окно `main`.
fn present_tray_panel(app: &AppHandle, w: &tauri::WebviewWindow) {
    #[cfg(target_os = "macos")]
    {
        let _ = w.set_visible_on_all_workspaces(true);
        let win_for_main = w.clone();
        let app_for_main = app.clone();
        let _ = app.run_on_main_thread(move || {
            use block2::RcBlock;
            use objc2_app_kit::{NSEvent, NSEventMask, NSWindow};
            use std::ptr::NonNull;

            if let Ok(ptr) = win_for_main.ns_window() {
                // SAFETY: `ns_window()` возвращает валидный указатель на `NSWindow` на главном потоке AppKit.
                unsafe {
                    let ns_win = &*(ptr as *const NSWindow);
                    // NSStatusWindowLevel = 25 — поверх обычных окон и рядом с Menu Bar.
                    ns_win.setLevel(25);
                    ns_win.setHidesOnDeactivate(false);
                    // Показываем только панель трея без `NSApp.activateIgnoringOtherApps`,
                    // чтобы главное окно Meet не вылезало поверх активного приложения.
                    ns_win.orderFrontRegardless();
                }
            } else {
                let _ = win_for_main.show();
            }

            if !TRAY_OUTSIDE_MONITOR_INSTALLED.swap(true, Ordering::SeqCst) {
                let app_for_cb = app_for_main.clone();
                let block = RcBlock::new(move |_ev: NonNull<NSEvent>| {
                    if let Some(panel) = app_for_cb.get_webview_window(TRAY_LABEL) {
                        if panel.is_visible().unwrap_or(false) {
                            LAST_TRAY_BLUR_MS.store(now_epoch_ms(), Ordering::Relaxed);
                            let _ = panel.hide();
                        }
                    }
                });
                let mask = NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown;
                // Монитор живёт на всё время процесса (возвращаемый handle намеренно удерживаем).
                let monitor = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &block);
                std::mem::forget(monitor);
            }
        });
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        let _ = w.show();
        let _ = w.set_focus();
    }
}

pub fn hide_tray_panel(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(TRAY_LABEL) {
        let _ = w.hide();
    }
}

fn position_tray_panel(w: &tauri::WebviewWindow, click_x: f64, click_y: f64) {
    let scale = w.scale_factor().unwrap_or(1.0);
    let work_area = find_monitor_for_point(w, click_x as i32, click_y as i32)
        .or_else(|| w.current_monitor().ok().flatten())
        .or_else(|| w.primary_monitor().ok().flatten())
        .map(|mon| {
            let s = mon.scale_factor();
            let area = mon.work_area();
            (
                area.position.x as f64 / s,
                area.position.y as f64 / s,
                area.size.width as f64 / s,
                area.size.height as f64 / s,
            )
        });
    let (x, y) = compute_tray_panel_pos(
        click_x,
        click_y,
        scale,
        316.0,
        344.0,
        work_area,
        cfg!(target_os = "macos"),
    );
    let _ = w.set_position(LogicalPosition::new(x, y));
}

fn find_monitor_for_point(
    w: &tauri::WebviewWindow,
    px: i32,
    py: i32,
) -> Option<tauri::Monitor> {
    let monitors = w.available_monitors().ok()?;
    monitors.into_iter().find(|m| {
        let pos = m.position();
        let size = m.size();
        px >= pos.x
            && px < pos.x + size.width as i32
            && py >= pos.y
            && py < pos.y + size.height as i32
    })
}

/// Вычислить логическую позицию панели трея с ограничением по рабочей области монитора,
/// чтобы панель не уезжала за правый/левый/нижний край экрана.
pub(crate) fn compute_tray_panel_pos(
    click_x: f64,
    click_y: f64,
    scale: f64,
    panel_w: f64,
    panel_h: f64,
    work_area: Option<(f64, f64, f64, f64)>,
    is_macos: bool,
) -> (f64, f64) {
    let s = if scale > 0.0 { scale } else { 1.0 };
    let lx = click_x / s;
    let ly = click_y / s;
    let margin = 10.0;

    let raw_x = lx - panel_w / 2.0;
    let raw_y = if is_macos {
        ly + 10.0
    } else {
        ly - panel_h - 12.0
    };

    if let Some((ax, ay, aw, ah)) = work_area {
        let min_x = ax + margin;
        let max_x = (ax + aw - panel_w - margin).max(min_x);
        let min_y = ay + margin;
        let max_y = (ay + ah - panel_h - margin).max(min_y);
        (raw_x.clamp(min_x, max_x), raw_y.clamp(min_y, max_y))
    } else {
        let min_y = if is_macos { 30.0 } else { 12.0 };
        (raw_x.max(12.0), raw_y.max(min_y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn position_is_visible_rejects_windows_minus_32000_and_disconnected_monitors() {
        let primary = (0, 0, 1920, 1080);
        let left_monitor = (-1920, 0, 1920, 1080);

        // Нормальная позиция на основном мониторе
        assert!(position_is_visible_in_rects(1200, 300, &[primary]));
        // Отрицательная X-координата на левом подключённом мониторе — допустима
        assert!(position_is_visible_in_rects(-1400, 200, &[primary, left_monitor]));
        // Windows минимизированное окно (-32000, -32000) — всегда отклоняется
        assert!(!position_is_visible_in_rects(-32000, -32000, &[primary, left_monitor]));
        // Позиция на отключённом правом мониторе (x = 2400) — отклоняется
        assert!(!position_is_visible_in_rects(2400, 200, &[primary]));
        // Пустой список мониторов — отклоняется
        assert!(!position_is_visible_in_rects(100, 100, &[]));
    }

    #[test]
    fn tray_panel_position_clamps_inside_work_area_on_macos_and_windows() {
        // macOS Retina 2x, клик у самого правого края экрана 1440×900 (phys x = 2840 -> log x = 1420)
        let (mx, my) = compute_tray_panel_pos(
            2840.0,
            40.0,
            2.0,
            316.0,
            344.0,
            Some((0.0, 25.0, 1440.0, 875.0)),
            true,
        );
        assert!(mx + 316.0 <= 1440.0 - 10.0 + 0.1, "macOS panel overflowed right edge: x={mx}");
        assert!(my >= 35.0);

        // Windows 100% scale, клик у правого нижнего угла 1920×1040 (x = 1900, y = 1040)
        let (wx, wy) = compute_tray_panel_pos(
            1900.0,
            1040.0,
            1.0,
            316.0,
            344.0,
            Some((0.0, 0.0, 1920.0, 1040.0)),
            false,
        );
        assert!(wx + 316.0 <= 1920.0 - 10.0 + 0.1, "Windows panel overflowed right edge: x={wx}");
        assert!(wy >= 10.0 && wy + 344.0 <= 1040.0 - 10.0 + 0.1);
    }
}
