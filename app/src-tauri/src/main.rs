// Оболочка meet: иконка в трее, уведомления, окно приложения по требованию.
//
// Логики записи здесь нет и быть не должно — она вся в резиденте (Python),
// который оболочка запускает дочерним процессом без окна (`resident.rs`) и с
// которым говорит по HTTP (`api.rs`). Rust отвечает за то, чего веб-страница не
// может: трей, уведомления Windows, жизненный цикл резидента.
//
// IMPORTANT: webview создаётся только из обработчиков трея/меню (главный
// поток) или через `app.run_on_main_thread`. Создание окна из команды
// (рабочий поток) роняло приложение на Windows целиком (exit -1).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod app_icon;
mod app_menu;
mod appearance;
mod autostart;
mod close_guard;
mod dock;
mod engine;
mod hf_token;
mod install_wait;
mod live_panel;
mod logs;
mod mac_install;
mod mac_update;
mod netproxy;
mod platform;
mod pty;
mod resident;
mod storage;
mod storage_app;
mod tray;
mod tray_panel;
mod updater;
mod upgrade;
mod windows;

use std::time::Duration;

use tauri::{Manager, RunEvent, WindowEvent};

use resident::Supervisor;

/// Сколько оболочка ждёт резидента, когда приложение завершает система
/// (выход из сеанса, выключение, перезагрузка, «Завершить» из Dock):
/// дольше система ждать не станет, а держать выход нельзя.
const SYSTEM_EXIT_LIMIT: Duration = Duration::from_secs(10);

fn main() {
    let args: Vec<String> = std::env::args().collect();
    // macOS: шаг обновления от администратора (`mac_install::ADMIN_SCRIPT`
    // запускает им проверенную копию новой версии): обмен, запуск от имени
    // пользователя, откат. Единственный режим, который работает от root.
    #[cfg(target_os = "macos")]
    if let Some((pid, uid, older)) = mac_install::privileged_requested(&args) {
        std::process::exit(mac_update::run_privileged(pid, uid, older));
    }
    // Всё остальное от root не запускается никогда — ни приложение, ни
    // помощники: иначе неизвестный будущей версии флаг из шага
    // администратора поднял бы окна и резидент с правами root.
    #[cfg(unix)]
    // SAFETY: geteuid без аргументов, ошибок не бывает.
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("meet: от root не запускается");
        std::process::exit(64);
    }
    // Помощник установщика (`windows/hooks.nsh`): ждёт процессы из папки
    // установки и выходит, не поднимая ни Tauri, ни окон.
    if let Some((mode, root)) = install_wait::requested(&args) {
        std::process::exit(install_wait::run(mode, &root));
    }
    // macOS: помощник обновления на месте (`mac_update.rs`) — ждёт выхода
    // приложения и меняет пакет, тоже без Tauri и окон.
    #[cfg(target_os = "macos")]
    if let Some(job) = mac_update::Apply::from_args(&args) {
        std::process::exit(mac_update::run_helper(&job));
    }
    // macOS: PATH терминала (оболочки входа) — до любых потоков и детей:
    // из Finder и Dock приложение видит только PATH launchd, и Claude Code
    // с Codex «не находились».
    #[cfg(unix)]
    platform::adopt_login_path();
    let builder = tauri::Builder::default();
    // macOS: своё меню приложения (`app_menu.rs`) вместо стандартного Tauri —
    // «Настройки…» по Cmd+, и «Завершить Meet» через вопрос и штатную
    // остановку резидента. На Windows у окон меню нет.
    #[cfg(target_os = "macos")]
    let builder = builder
        .menu(app_menu::build)
        .on_menu_event(|app, event| app_menu::on_event(app, event.id().as_ref()));
    let mut app = builder
        // Первым: второй экземпляр должен выйти до того, как другие плагины и
        // `setup` успеют что-то сделать (второй трей, второй резидент). Колбэк
        // приходит в первый экземпляр внутри WM_COPYDATA, пока второй ждёт
        // ответа, — окно строим позже, отдельной задачей главного потока.
        // IMPORTANT: `run_on_main_thread`, вызванный с главного потока,
        // выполняет задачу на месте, то есть внутри WM_COPYDATA: WebView2 там
        // не создаётся, и виснут оба экземпляра. Поэтому зовём его из другого
        // потока — задача уходит в очередь цикла событий.
        //
        // Второй запуск с `--autostart` (две записи автозапуска) окна не
        // открывает: при входе в Windows — только трей.
        //
        // `--quit` (установщик новой версии перед заменой файлов) — тот же
        // «Выход», что в трее: резидент сохраняет запись и гасится, затем
        // выходит оболочка. Установщик ждёт, пока процесс не исчезнет.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if upgrade::quit_requested(&args) {
                logs::shell_log!("выход по просьбе установщика (--quit)");
                tray::quit(app);
                return;
            }
            let recording = windows::recording_arg(&args);
            if recording.is_none() && autostart::autostarted(&args) {
                return;
            }
            let handle = app.clone();
            std::thread::spawn(move || {
                let main = handle.clone();
                let _ =
                    handle.run_on_main_thread(move || windows::open_main(&main, recording, None));
            });
        }))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        // Автозапуск при входе в Windows (переключатель мастера,
        // `autostart::set_autostart`): `--autostart` — признак такого запуска.
        // macOS — LaunchAgent в ~/Library/LaunchAgents (умолчание плагина,
        // задано явно): SMAppService без привязки к Objective-C недоступен.
        // Путь в нём переписывается при старте (`restore_at_startup`),
        // выключение в «Объектах входа» видно окну (`autostart_blocked`).
        .plugin({
            let builder = tauri_plugin_autostart::Builder::new().arg(autostart::AUTOSTART_ARG);
            #[cfg(target_os = "macos")]
            let builder =
                builder.macos_launcher(tauri_plugin_autostart::MacosLauncher::LaunchAgent);
            builder.build()
        })
        .plugin(
            // Геометрию панели ассистента оболочка ведёт сама
            // (`live_panel.rs`, `live_window.json`): ей нужна ещё высота
            // развёрнутой панели и «поверх всех окон», а позиция с
            // отключённого монитора — в угол.
            tauri_plugin_window_state::Builder::default()
                .with_denylist(&[live_panel::LIVE_LABEL])
                .build(),
        )
        .manage(live_panel::LivePanel::default())
        .manage(tray_panel::TrayPanel::default())
        .invoke_handler(tauri::generate_handler![
            windows::endpoint,
            windows::open_folder,
            windows::save_text,
            windows::pick_media,
            windows::pick_folder,
            windows::pick_chat_files,
            windows::open_material,
            windows::open_user_path,
            windows::resident_status,
            // Плавающая панель ассистента: вид, размер, перетаскивание.
            live_panel::live_window_state,
            live_panel::live_set_expanded,
            live_panel::live_set_maximized,
            live_panel::live_set_pinned,
            live_panel::live_start_drag,
            live_panel::live_panel_hide,
            live_panel::live_panel_show,
            // Панель записи под значком в строке меню macOS.
            tray_panel::tray_panel_fit,
            tray_panel::tray_panel_hide,
            tray_panel::tray_panel_open,
            // Мастер первого запуска: движок расшифровки, страницы HF.
            engine::engine_status,
            engine::install_engine,
            engine::reinstall_engine,
            engine::retry_gigaam_install,
            engine::retry_mlx_install,
            engine::gpu_info,
            // macOS: токен Hugging Face в связке ключей от имени Meet.app.
            hf_token::hf_token_save,
            hf_token::hf_token_delete,
            // «Где хранить движок и модели»: проверка, перенос, отмена,
            // «Вернуть на системный диск» при отключённом диске.
            storage_app::storage_status,
            storage_app::storage_check,
            storage_app::storage_move,
            storage_app::storage_cancel,
            storage_app::storage_abandon,
            storage_app::storage_reset,
            storage_app::storage_repoint,
            storage_app::storage_retry,
            storage_app::models_storage_check,
            storage_app::models_storage_move,
            storage_app::models_storage_abandon,
            storage_app::models_storage_reset,
            windows::open_url,
            windows::mark_wizard_done,
            windows::open_logs,
            windows::open_privacy_pane,
            autostart::set_autostart,
            autostart::get_autostart,
            autostart::autostart_blocked,
            // «О программе»: обновление по кнопке с GitHub.
            updater::check_update,
            updater::install_update,
            updater::list_releases,
            updater::cancel_update,
            tray::set_settings_dirty,
            appearance::set_appearance,
            close_guard::settings_close_ack,
            close_guard::settings_close_stay,
            close_guard::settings_close_go,
            updater::releases_page,
            updater::update_status,
            updater::move_to_applications,
            // Вкладка «Агент»: Claude Code / Codex во встроенном терминале.
            pty::agent_spawn,
            pty::agent_write,
            pty::agent_resize,
            pty::agent_kill,
            pty::agent_kill_recording
        ])
        // Агенты вкладки «Агент» живут, пока открыто главное окно (и при
        // переходе к другой записи или разделу): закрытое или перезагруженное
        // окно их гасит — само оно этого уже не сделает.
        .on_window_event(|window, event| {
            if window.label() == "main" && matches!(event, WindowEvent::Destroyed) {
                pty::kill_all();
            }
            // macOS: закрылось главное окно — Meet снова только в строке меню.
            if matches!(event, WindowEvent::Destroyed) {
                dock::sync(
                    window.app_handle(),
                    dock::WindowChange::Destroyed(window.label()),
                );
            }
            // Крестик главного окна при несохранённых настройках (решает оболочка).
            close_guard::on_window_event(window, event);
            // Панель ассистента запоминает, где и какого размера её оставили.
            live_panel::on_window_event(window, event);
            // Панель записи прячется, когда щёлкнули мимо неё.
            tray_panel::on_window_event(window, event);
        })
        .on_page_load(|webview, payload| {
            if webview.label() == "main"
                && payload.event() == tauri::webview::PageLoadEvent::Started
            {
                pty::kill_all();
                close_guard::on_page_started();
            }
        })
        .setup(|app| {
            let args: Vec<String> = std::env::args().collect();
            // `--quit`, а приложение не запущено (иначе плагин single-instance
            // уже передал флаг ему и завершил этот процесс): выходить некому —
            // выходим сами, не поднимая ни трей, ни резидент.
            if upgrade::quit_requested(&args) {
                std::process::exit(0);
            }
            // Прерванный перенос движка и моделей — откатить или довести до
            // того, как надзор будет искать движок (`storage.rs`).
            storage_app::recover_at_startup();
            // Брошенные прерванным обновлением копии рядом с Meet.app.
            #[cfg(target_os = "macos")]
            mac_update::sweep_siblings();
            // Движок, собранный из другого колеса той же версии, и движок
            // новой версии после обновления приложения ставятся в фоне;
            // резидент ждёт конца, чтобы не подняться из старого кода.
            let upkeep = engine::plan_upkeep(app.handle());
            let engine_upkeep = upkeep.holds_resident();
            Supervisor::start(app.handle(), engine_upkeep);
            // Автозапуск, снятый деинсталлятором прежней версии, — вернуть;
            // ведущий в другую папку (Windows и macOS) — переписать.
            autostart::restore_at_startup(app.handle());
            tray::build(app)?;
            // macOS: запущен не из «Программ» (App Translocation, образ,
            // «Загрузки») — один раз предложить переместить.
            #[cfg(target_os = "macos")]
            mac_update::offer_move_at_startup(app.handle());
            // Версия сменилась (установщик поверх прежней) — одно уведомление.
            upgrade::note_version_at_startup(app.handle());
            engine::run_upkeep_in_background(app.handle(), upkeep);
            // Обычный запуск — только трей. `--recording <id>` (например, из
            // уведомления) — сразу окно на этой записи; первый запуск без
            // движка — окно с мастером; автозапуск при входе в систему —
            // только трей, без окон.
            if let Some(recording) = windows::recording_arg(&args) {
                windows::open_main(app.handle(), Some(recording), None);
            } else if autostart::autostarted(&args) {
                logs::shell_log!("автозапуск при входе в систему: только трей");
            } else {
                windows::open_wizard_on_first_run(app.handle(), engine_upkeep);
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("оболочка meet не запустилась");
    // macOS: без главного окна — без значка в Dock (`dock.rs`).
    dock::at_startup(&mut app);
    app.run(|app, event| match event {
        // Закрытие последнего окна не завершает приложение: оно живёт в
        // трее. Выход — «Выход» и «Завершить Meet» (app.exit(0), у него
        // code = Some); начатый выход закрытие окон не держит.
        RunEvent::ExitRequested { api, code, .. }
            if tray::keeps_running(
                code,
                app.try_state::<Supervisor>()
                    .is_some_and(|supervisor| supervisor.is_quitting()),
            ) =>
        {
            api.prevent_exit()
        }
        // Сюда приходит и выход, начатый системой, мимо `ExitRequested`:
        // macOS — выход из сеанса, выключение, перезагрузка, «Завершить»
        // из Dock (`applicationWillTerminate`); Windows — конец сеанса
        // (`WM_ENDSESSION`). После обработчика процесс завершается, поэтому
        // резидент гасится здесь, со сроком: запись сохраняется, а выход
        // системы не задерживается дольше `SYSTEM_EXIT_LIMIT`. После
        // «Выхода» резидент уже погашен, и это мгновенно. Отдельная
        // подписка на уведомление о выключении (NSWorkspace) не нужна:
        // выключение приходит этим же путём.
        // Job object агентов и так закроет Windows; гасим явно и раньше.
        // Геометрию панели ассистента, ждущую отложенной записи, — в файл.
        RunEvent::Exit => {
            if let Some(supervisor) = app.try_state::<Supervisor>() {
                supervisor.shutdown_within(SYSTEM_EXIT_LIMIT);
            }
            live_panel::flush(app);
            pty::kill_all();
            // macOS: job object нет — установку движка гасим сами.
            engine::kill_installs();
        }
        // macOS: щелчок по значку в Dock, когда окно закрыто или спрятано,
        // открывает его снова (без этого Dock молчал — окно только из трея).
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => tray::reopen_from_dock(app),
        _ => {}
    });
}
