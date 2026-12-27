use tauri::Manager;
use tauri_plugin_autostart::MacosLauncher;

mod ble;
mod common;
mod diagnostics;
mod external_integration;
mod history;
mod licenses;
mod monitor;
mod notification;
mod storage;
#[cfg(windows)]
mod taskbar;
mod tray;
mod tray_battery_payload;
#[cfg(target_os = "macos")]
mod tray_native_macos;
mod update;
mod window;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "linux")]
    {
        // Force GTK to use the X11 backend only under a Wayland session, where
        // absolute window coordinates cannot be queried for the manual window
        // positioning feature. Native X11 sessions already provide coordinates,
        // and forcing X11 on a Wayland-only system (no XWayland) prevents the
        // GTK window from starting at all. Must run before any GTK init.
        if std::env::var("XDG_SESSION_TYPE")
            .map(|v| v.eq_ignore_ascii_case("wayland"))
            .unwrap_or(false)
        {
            // SAFETY: Called from main before Tauri or any worker threads start.
            unsafe { std::env::set_var("GDK_BACKEND", "x11") };
        }
    }

    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
        .expect("failed to create async runtime");
    tauri::async_runtime::set(runtime.handle().clone());

    let mut app = tauri::Builder::default()
        .plugin(tauri_plugin_os::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec![]),
        ))
        .plugin(tauri_plugin_store::Builder::new().build())
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            window::show_main_window(app);
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_positioner::init())
        .manage(external_integration::ExternalIntegrationState::default())
        .invoke_handler(tauri::generate_handler![
            diagnostics::get_log_level_state,
            diagnostics::set_log_level,
            diagnostics::open_app_folder,
            common::exit_app,
            ble::list_battery_devices,
            ble::get_battery_info,
            ble::start_battery_notification_monitor,
            ble::stop_battery_notification_monitor,
            ble::stop_all_battery_monitors,
            external_integration::start_external_battery_source_session,
            external_integration::publish_external_battery_snapshot,
            window::get_windows_text_scale_factor,
            window::dismiss_main_window,
            window::window_ready,
            window::position_main_window_at_tray,
            monitor::get_monitor_state,
            monitor::monitor_update_config,
            monitor::monitor_is_update_dismissed,
            monitor::monitor_dismiss_update,
            monitor::monitor_add_device,
            monitor::monitor_remove_device,
            monitor::monitor_set_device_display_name,
            monitor::monitor_set_part_label,
            monitor::monitor_set_device_collapsed,
            monitor::monitor_reorder_devices,
            monitor::monitor_reload,
            notification::send_notification,
            licenses::get_licenses,
            storage::get_dev_store_path,
            history::append_battery_history,
            history::read_battery_history,
            history::read_battery_history_snapshot,
            tray::update_tray_battery_icon,
            tray::update_manual_positioning,
            tray::update_pin_window,
            update::check_for_update,
        ])
        .setup(|app| {
            app.manage(tray::TrayState {
                manual_positioning: std::sync::atomic::AtomicBool::new(false),
                pin_window: std::sync::atomic::AtomicBool::new(false),
                #[cfg(not(target_os = "linux"))]
                checks: std::sync::Mutex::new(None),
                #[cfg(target_os = "linux")]
                tray_handle: std::sync::Mutex::new(None),
            });

            app.manage(window::WindowState::default());
            diagnostics::initialize(app.handle()).map_err(std::io::Error::other)?;
            monitor::initialize(app.handle()).map_err(std::io::Error::other)?;
            tray::init_tray(app.handle().clone());

            #[cfg(target_os = "macos")]
            {
                app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            }

            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main"
                && let tauri::WindowEvent::CloseRequested { api, .. } = event
            {
                api.prevent_close();
                window::hide_main_window(window.app_handle());
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building tauri application");
    // Raw input left pending in the queue stalls the tray context menu loop on Windows.
    app.set_device_event_filter(tauri::DeviceEventFilter::Always);
    app.run(|app, event| match event {
        tauri::RunEvent::ExitRequested {
            api, code: None, ..
        } => api.prevent_exit(),
        tauri::RunEvent::WindowEvent {
            label,
            event: tauri::WindowEvent::Destroyed,
            ..
        } if label == "main" => window::on_main_destroyed(app),
        #[cfg(windows)]
        tauri::RunEvent::Exit => taskbar::shutdown(),
        _ => {}
    });
}
