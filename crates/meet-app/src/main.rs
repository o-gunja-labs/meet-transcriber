#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod commands;
mod hooks;
mod icons;
mod jobs;
mod media;
mod pty;
mod recorder;
mod screen;
mod system;
mod windows;

use commands::AppState;
use jobs::JobManager;
use meet_core::{AppPaths, Settings};
use meet_store::Store;
use recorder::RecorderManager;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
#[cfg(target_os = "macos")]
use tauri::menu::Submenu;
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent};

/// Флаг явного выхода («Выход» в трее или `Cmd+Q`), отличающий завершение приложения
/// от закрытия главного окна крестиком (которое сворачивает Meet в трей).
struct ExitGuard(Arc<AtomicBool>);

fn init_logging(paths: &AppPaths) {
    use std::fs::{self, OpenOptions};
    use std::io::{self, Write};
    use std::sync::Mutex;
    use tracing_subscriber::fmt::writer::MakeWriterExt;

    let logs_dir = paths.data_dir.join("logs");
    let _ = fs::create_dir_all(&logs_dir);
    let log_path = logs_dir.join("meet.log");
    // Простая ротация при старте: если лог > 5 МБ, сдвигаем в meet.log.1
    if let Ok(meta) = fs::metadata(&log_path) {
        if meta.len() > 5 * 1024 * 1024 {
            let _ = fs::rename(&log_path, logs_dir.join("meet.log.1"));
        }
    }
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "meet_app=info,meet_store=info,meet_audio=info,meet_ml=info".into());

    if let Ok(file) = OpenOptions::new().create(true).append(true).open(&log_path) {
        let shared = Arc::new(Mutex::new(file));
        let file_writer = move || -> Box<dyn Write + Send> {
            struct SharedFile(Arc<Mutex<std::fs::File>>);
            impl Write for SharedFile {
                fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                    if let Ok(mut f) = self.0.lock() {
                        let _ = f.write_all(buf);
                    }
                    Ok(buf.len())
                }
                fn flush(&mut self) -> io::Result<()> {
                    if let Ok(mut f) = self.0.lock() {
                        let _ = f.flush();
                    }
                    Ok(())
                }
            }
            Box::new(SharedFile(Arc::clone(&shared)))
        };
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_ansi(false)
            .with_writer(io::stderr.and(file_writer))
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }
}

fn main() {
    system::adopt_login_path();
    let paths = AppPaths::discover();
    let _ = paths.ensure_base_dirs();
    init_logging(&paths);
    let settings = Arc::new(RwLock::new(Settings::load(&paths)));
    let store = Arc::new(
        Store::open(&paths, &settings.read().unwrap())
            .expect("Не удалось открыть SQLite-индекс Meet"),
    );
    let pending_consents: commands::ConsentMap =
        Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    let jobs = JobManager::start(store.clone(), settings.clone());
    let recorder = RecorderManager::new(
        paths.clone(),
        settings.clone(),
        store.clone(),
        jobs.clone(),
        pending_consents.clone(),
    );

    let rt = tokio::runtime::Runtime::new().expect("Не удалось запустить tokio runtime");
    let media_srv = rt
        .block_on(media::start_media_server(
            paths.clone(),
            settings.clone(),
            store.clone(),
            recorder.clone(),
        ))
        .expect("Не удалось запустить локальный медиа-сервер");

    {
        let dev = settings.read().unwrap().developer.clone();
        if dev.http_api_enabled {
            let api_port = dev.http_api_port;
            let s = store.clone();
            let cfg = settings.clone();
            let rec = recorder.clone();
            let j = jobs.clone();
            rt.spawn(async move {
                api::spawn_http_api(api_port, s, cfg, rec, j).await;
            });
        }
    }

    // Храним runtime живым всё время жизни приложения
    let _rt_guard = Box::leak(Box::new(rt));

    let exit_guard = ExitGuard(Arc::new(AtomicBool::new(false)));

    let app_state = AppState {
        paths,
        settings,
        store,
        jobs,
        recorder,
        media_port: media_srv.port,
        media_token: media_srv.token,
        pending_consents,
        pty: pty::PtyManager::new(),
    };

    #[allow(unused_mut)]
    let mut builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // При повторном запуске с `--autostart` окно не выдёргиваем поверх пользователя
            if args.iter().any(|a| a == "--autostart") {
                return;
            }
            windows::show_main_window(app);
        }))
        .plugin(
            tauri_plugin_window_state::Builder::new()
                .with_denylist(&[windows::HUD_LABEL, windows::TRAY_LABEL, windows::TOAST_LABEL])
                .with_state_flags(
                    tauri_plugin_window_state::StateFlags::all()
                        - tauri_plugin_window_state::StateFlags::VISIBLE,
                )
                .build(),
        )
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .manage(exit_guard)
        .manage(app_state);

    #[cfg(target_os = "macos")]
    {
        builder = builder
            .menu(build_macos_menu)
            .on_menu_event(|app, event| match event.id().as_ref() {
                "app_quit" => request_graceful_quit(app),
                "app_settings" => {
                    windows::show_main_window(app);
                    let _ = app.emit("nav:settings", &true);
                }
                "app_record" => {
                    let recorder = app.state::<AppState>().recorder.clone();
                    tauri::async_runtime::spawn_blocking(move || {
                        if recorder.is_recording() {
                            let _ = recorder.stop_recording(false);
                        } else {
                            let _ = recorder.start_recording(None, false, true);
                        }
                    });
                }
                "app_hud" => {
                    let handle = app.clone();
                    tauri::async_runtime::spawn_blocking(move || {
                        let _ = windows::open_live_hud(&handle);
                    });
                }
                "app_data_dir" => {
                    let dir = app.state::<AppState>().paths.data_dir.clone();
                    let _ = commands::open_path(dir.to_string_lossy().into_owned());
                }
                _ => {}
            });
    }

    let app = builder
        .on_window_event(|window, event| {
            if window.label() == windows::MAIN_LABEL {
                match event {
                    WindowEvent::CloseRequested { api, .. } => {
                        let quitting = window
                            .app_handle()
                            .try_state::<ExitGuard>()
                            .is_some_and(|g| g.0.load(Ordering::SeqCst));
                        if !quitting {
                            // Крестик главного окна сворачивает Meet в трей, сохраняя идущую запись и автозапись.
                            api.prevent_close();
                            let _ = window.hide();
                        }
                    }
                    WindowEvent::Focused(true) => {
                        windows::hide_tray_panel(window.app_handle());
                    }
                    _ => {}
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_bootstrap,
            commands::get_settings,
            commands::patch_settings,
            commands::sync_library,
            commands::list_recordings,
            commands::get_recording_detail,
            commands::rename_recording,
            commands::set_recording_category,
            commands::list_voices,
            commands::set_voice_role,
            commands::rename_voice,
            commands::delete_voice,
            commands::merge_voices,
            commands::open_in_folder,
            commands::open_in_terminal,
            commands::open_config_file,
            commands::list_models,
            commands::download_model,
            commands::download_default_models,
            commands::delete_model,
            commands::transcribe_recording,
            commands::import_audio_file,
            commands::pick_and_import_audio,
            commands::list_jobs,
            commands::start_recording,
            commands::stop_recording,
            commands::set_recording_title,
            commands::keep_temporary_recording,
            commands::extend_recording_silence,
            commands::get_recording_status,
            commands::list_audio_devices,
            commands::check_audio_permissions,
            commands::request_audio_permission,
            commands::get_watcher_status,
            commands::list_llm_providers,
            commands::generate_summary,
            commands::generate_analysis,
            commands::generate_title,
            commands::improve_transcript,
            commands::preview_improve_transcript,
            commands::apply_improve_edits,
            commands::cancel_job,
            commands::ask_assistant,
            commands::respond_assistant_consent,
            commands::clear_assistant_chat,
            commands::list_recording_speakers,
            commands::rename_recording_speaker,
            commands::relabel_recording_segments,
            commands::undo_speaker_edit,
            commands::edit_segment_text,
            commands::export_to_kb,
            commands::preview_kb_relocate,
            commands::run_kb_relocate,
            commands::delete_recording,
            commands::open_live_hud,
            commands::close_live_hud,
            commands::set_hud_mode,
            commands::get_hud_mode,
            commands::get_hud_protected,
            commands::set_hud_protected,
            commands::get_hud_screen_info,
            commands::get_toast_payload,
            commands::hide_protected_toast,
            commands::set_hud_pinned,
            commands::get_hud_pinned,
            commands::toggle_hud_maximize,
            commands::pick_chat_attachment,
            commands::save_pasted_image,
            commands::show_main_window,
            commands::open_recording_in_main_window,
            commands::save_text_file,
            commands::hide_tray_panel,
            commands::get_live_segments,
            commands::get_live_chat,
            commands::get_live_summary,
            commands::list_harness_commands,
            commands::get_live_dnd,
            commands::set_live_dnd,
            commands::get_live_yolo,
            commands::set_live_yolo,
            commands::clear_live_chat,
            commands::ask_live_assistant,
            commands::click_live_button,
            commands::react_live_message,
            commands::refresh_live_summary,
            commands::pick_folder,
            commands::open_path,
            commands::set_autostart,
            commands::check_audio_process_tap,
            commands::get_hotwords,
            commands::save_hotwords,
            commands::get_glossary,
            commands::save_glossary,
            commands::test_hook,
            commands::get_hook_history,
            commands::get_cli_status,
            commands::install_cli_in_path,
            commands::get_replacements,
            commands::save_replacements,
            commands::apply_text_fix,
            commands::get_owner_voice,
            commands::enroll_owner_voice,
            commands::delete_owner_voice,
            commands::derive_owner_voice,
            commands::pick_and_set_voice_avatar,
            commands::delete_voice_avatar,
            commands::list_llm_models,
            commands::test_llm_provider,
            commands::get_diagnostics,
            commands::check_for_updates,
            commands::notify_update_available,
            commands::download_and_install_update,
            commands::scan_legacy_cleanup,
            commands::run_legacy_cleanup,
            commands::create_backup,
            commands::rediarize_recording,
            commands::split_recording_speaker,
            commands::preview_split_speaker,
            commands::apply_split_speaker,
            commands::set_recording_group,
            commands::merge_recordings,
            commands::list_categories,
            commands::save_categories,
            commands::list_groups,
            commands::save_groups,
            commands::pty_spawn,
            commands::pty_write,
            commands::pty_resize,
            commands::pty_kill,
            commands::get_live_briefings,
            commands::get_speaker_briefing,
            commands::capture_live_slide,
            commands::get_live_slides,
            commands::get_live_auto_slides,
            commands::set_live_auto_slides,
            commands::get_recording_slides,
            commands::get_live_agenda,
            commands::set_live_agenda,
            commands::toggle_live_agenda_item,
            commands::get_recording_agenda,
            commands::save_recording_agenda,
        ])
        .setup(|app| {
            let st = app.state::<AppState>();
            st.jobs.attach_app(app.handle().clone());
            st.recorder.attach_app(app.handle().clone());
            let autostarted = std::env::args().any(|a| a == "--autostart");
            let aurora = st.settings.read().unwrap().ui.aurora.clone();
            create_main_window(app.handle(), !autostarted)?;
            icons::apply_app_accent_icon(app.handle(), &aurora);
            setup_tray(app.handle())?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Ошибка запуска Meet");

    app.run(|app_handle, event| match event {
        // Закрытие всех окон (например, крестик главного окна или закрытие HUD)
        // не завершает процесс: Meet продолжает жить в трее и следить за звонками.
        RunEvent::ExitRequested { api, code, .. } => {
            let quitting = app_handle
                .try_state::<ExitGuard>()
                .is_some_and(|g| g.0.load(Ordering::SeqCst));
            if code.is_none() && !quitting {
                api.prevent_exit();
            }
        }
        // Системное завершение (выключение ПК, «Завершить» из Dock): аккуратно
        // финализируем идущую запись, чтобы аудио и meta.json не потерялись.
        RunEvent::Exit => {
            if let Some(st) = app_handle.try_state::<AppState>() {
                st.pty.kill_all();
                if st.recorder.is_recording() {
                    let _ = st.recorder.stop_recording(false);
                }
            }
        }
        // macOS: клик по иконке в Dock возвращает скрытое главное окно.
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => {
            windows::show_main_window(app_handle);
        }
        _ => {}
    });
}

fn request_graceful_quit(app: &tauri::AppHandle) {
    if let Some(guard) = app.try_state::<ExitGuard>() {
        guard.0.store(true, Ordering::SeqCst);
    }
    let recorder = app.state::<AppState>().recorder.clone();
    let pty = app.state::<AppState>().pty.clone();
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        pty.kill_all();
        if recorder.is_recording() {
            let _ = recorder.stop_recording(false);
        }
        handle.exit(0);
    });
}

#[cfg(target_os = "macos")]
fn build_macos_menu(app: &tauri::AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let about = PredefinedMenuItem::about(app, Some("О Meet"), None)?;
    let sep0 = PredefinedMenuItem::separator(app)?;
    let settings = MenuItem::with_id(app, "app_settings", "Настройки…", true, Some("CmdOrCtrl+,"))?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let hide = PredefinedMenuItem::hide(app, Some("Скрыть Meet"))?;
    let hide_others = PredefinedMenuItem::hide_others(app, Some("Скрыть остальные"))?;
    let show_all = PredefinedMenuItem::show_all(app, Some("Показать все"))?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "app_quit", "Завершить Meet", true, Some("CmdOrCtrl+Q"))?;
    let app_sub = Submenu::with_items(
        app,
        "Meet",
        true,
        &[&about, &sep0, &settings, &sep1, &hide, &hide_others, &show_all, &sep2, &quit],
    )?;

    let toggle_rec = MenuItem::with_id(
        app,
        "app_record",
        "Начать / остановить запись",
        true,
        Some("CmdOrCtrl+Shift+R"),
    )?;
    let open_hud = MenuItem::with_id(
        app,
        "app_hud",
        "Живой ассистент (HUD)",
        true,
        Some("CmdOrCtrl+Shift+A"),
    )?;
    let sep_f = PredefinedMenuItem::separator(app)?;
    let open_data = MenuItem::with_id(app, "app_data_dir", "Открыть папку данных", true, None::<&str>)?;
    let file_sub = Submenu::with_items(
        app,
        "Файл",
        true,
        &[&toggle_rec, &open_hud, &sep_f, &open_data],
    )?;

    let undo = PredefinedMenuItem::undo(app, Some("Отменить"))?;
    let redo = PredefinedMenuItem::redo(app, Some("Повторить"))?;
    let sep_e = PredefinedMenuItem::separator(app)?;
    let cut = PredefinedMenuItem::cut(app, Some("Вырезать"))?;
    let copy = PredefinedMenuItem::copy(app, Some("Скопировать"))?;
    let paste = PredefinedMenuItem::paste(app, Some("Вставить"))?;
    let select_all = PredefinedMenuItem::select_all(app, Some("Выделить всё"))?;
    let edit_sub = Submenu::with_items(
        app,
        "Правка",
        true,
        &[&undo, &redo, &sep_e, &cut, &copy, &paste, &select_all],
    )?;

    let minimize = PredefinedMenuItem::minimize(app, Some("Свернуть"))?;
    let close_win = PredefinedMenuItem::close_window(app, Some("Закрыть окно"))?;
    let win_sub = Submenu::with_items(app, "Окно", true, &[&minimize, &close_win])?;

    Menu::with_items(app, &[&app_sub, &file_sub, &edit_sub, &win_sub])
}

fn create_main_window(app: &tauri::AppHandle, visible: bool) -> tauri::Result<()> {
    #[allow(unused_mut)]
    let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("Meet")
        .inner_size(1220.0, 780.0)
        .min_inner_size(680.0, 520.0)
        .visible(visible)
        .resizable(true)
        .center();

    #[cfg(target_os = "macos")]
    {
        builder = builder
            .title_bar_style(tauri::TitleBarStyle::Overlay)
            .hidden_title(true);
    }

    builder.build()?;
    Ok(())
}

/// Собрать контекстное меню трея под текущее состояние записи и автозаписи.
/// Действия «Начать запись» (`start_record`) и «Остановить запись» (`stop_record`)
/// разделены по ID, чтобы клик по устаревшему пункту никогда не начал новую запись случайно.
pub(crate) fn build_tray_menu(
    app: &tauri::AppHandle,
    recording: bool,
    temporary: bool,
    auto_record: bool,
) -> tauri::Result<Menu<tauri::Wry>> {
    let status_text = if recording && temporary {
        "Идёт временная запись"
    } else if recording {
        "Идёт запись"
    } else {
        "Запись не идёт"
    };
    let status = MenuItem::with_id(app, "status_label", status_text, false, None::<&str>)?;
    let sep_top = PredefinedMenuItem::separator(app)?;
    let open = MenuItem::with_id(app, "open", "Открыть Meet", true, None::<&str>)?;
    let open_hud = MenuItem::with_id(app, "open_hud", "Живой ассистент (HUD)", true, None::<&str>)?;
    let toggle_auto = CheckMenuItem::with_id(
        app,
        "toggle_auto_record",
        "Автозапись звонков",
        true,
        auto_record,
        None::<&str>,
    )?;
    let sep_bottom = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "Выход", true, None::<&str>)?;

    if recording {
        let stop_rec = MenuItem::with_id(app, "stop_record", "Остановить запись", true, None::<&str>)?;
        if temporary {
            let keep_temp = MenuItem::with_id(
                app,
                "keep_temp",
                "Сохранить временную встречу",
                true,
                None::<&str>,
            )?;
            Menu::with_items(
                app,
                &[
                    &status,
                    &sep_top,
                    &open,
                    &open_hud,
                    &stop_rec,
                    &keep_temp,
                    &toggle_auto,
                    &sep_bottom,
                    &quit,
                ],
            )
        } else {
            Menu::with_items(
                app,
                &[
                    &status,
                    &sep_top,
                    &open,
                    &open_hud,
                    &stop_rec,
                    &toggle_auto,
                    &sep_bottom,
                    &quit,
                ],
            )
        }
    } else {
        let start_rec = MenuItem::with_id(
            app,
            "start_record",
            "Начать запись (без ассистента)",
            true,
            None::<&str>,
        )?;
        let start_rec_assist = MenuItem::with_id(
            app,
            "start_record_assist",
            "Начать запись с ассистентом",
            true,
            None::<&str>,
        )?;
        let temp_rec = MenuItem::with_id(
            app,
            "temp_record",
            "Временная встреча (без сохранения)",
            true,
            None::<&str>,
        )?;
        Menu::with_items(
            app,
            &[
                &status,
                &sep_top,
                &open,
                &open_hud,
                &start_rec,
                &start_rec_assist,
                &temp_rec,
                &toggle_auto,
                &sep_bottom,
                &quit,
            ],
        )
    }
}

fn setup_tray(app: &tauri::AppHandle) -> tauri::Result<()> {
    let auto_enabled = app
        .try_state::<AppState>()
        .map(|st| st.settings.read().unwrap().auto_record.enabled)
        .unwrap_or(true);
    let menu = build_tray_menu(app, false, false, auto_enabled)?;

    let mut tray = TrayIconBuilder::with_id("main-tray")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .tooltip("Meet — запись не идёт")
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => windows::show_main_window(app),
            "open_hud" => {
                let handle = app.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    let _ = windows::open_live_hud(&handle);
                });
            }
            "start_record" => {
                let recorder = app.state::<AppState>().recorder.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    if !recorder.is_recording() {
                        let _ = recorder.start_recording(None, false, false);
                    }
                });
            }
            "start_record_assist" => {
                let recorder = app.state::<AppState>().recorder.clone();
                let handle = app.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    if !recorder.is_recording() {
                        let _ = recorder.start_recording(None, false, true);
                        let _ = windows::open_live_hud(&handle);
                    }
                });
            }
            "stop_record" => {
                let recorder = app.state::<AppState>().recorder.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    if recorder.is_recording() {
                        let _ = recorder.stop_recording(false);
                    }
                });
            }
            "temp_record" => {
                let recorder = app.state::<AppState>().recorder.clone();
                let handle = app.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    if !recorder.is_recording() {
                        let _ = recorder.start_recording(Some("Временная встреча".into()), true, true);
                        let _ = windows::open_live_hud(&handle);
                    }
                });
            }
            "keep_temp" => {
                let recorder = app.state::<AppState>().recorder.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    if recorder.is_recording() {
                        let _ = recorder.keep_temporary_recording();
                    }
                });
            }
            "toggle_auto_record" => {
                let st = app.state::<AppState>();
                let updated = {
                    let mut guard = st.settings.write().unwrap();
                    guard.auto_record.enabled = !guard.auto_record.enabled;
                    let _ = guard.save(&st.paths);
                    guard.clone()
                };
                st.recorder.reload_watcher_config();
                let _ = app.emit("settings:updated", &updated);
            }
            "quit" => request_graceful_quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                position,
                ..
            } = event
            {
                let handle = tray.app_handle().clone();
                let (px, py) = (position.x, position.y);
                tauri::async_runtime::spawn_blocking(move || {
                    windows::toggle_tray_panel(&handle, px, py);
                });
            }
        });

    let aurora = app
        .try_state::<AppState>()
        .map(|st| st.settings.read().unwrap().ui.aurora.clone())
        .unwrap_or_else(|| "blue".into());
    if let Some(icon) = icons::tinted_tray_idle_icon(&aurora) {
        tray = tray.icon(icon);
    } else if let Some(icon) = app.default_window_icon().cloned() {
        tray = tray.icon(icon);
    }
    tray.build(app)?;
    Ok(())
}
