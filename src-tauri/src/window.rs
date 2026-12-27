use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_positioner::{Position, WindowExt};
#[cfg(target_os = "windows")]
use windows::UI::ViewManagement::UISettings;

#[cfg(target_os = "windows")]
mod suspension;

#[derive(Default)]
pub struct WindowState {
    requested_visible: AtomicBool,
    ready: AtomicBool,
    generation: AtomicU64,
    pub tray_position_known: AtomicBool,
}

fn position_main_window(app: &AppHandle, window: &WebviewWindow) -> tauri::Result<()> {
    let config = crate::monitor::current_config(app);
    if config["manualWindowPositioning"].as_bool().unwrap_or(false) {
        let x = config["windowPosition"]["x"].as_f64().unwrap_or(0.0);
        let y = config["windowPosition"]["y"].as_f64().unwrap_or(0.0);
        #[cfg(target_os = "macos")]
        window.set_position(tauri::LogicalPosition::new(x, y))?;
        #[cfg(not(target_os = "macos"))]
        window.set_position(tauri::PhysicalPosition::new(x, y))?;
    } else if app
        .state::<WindowState>()
        .tray_position_known
        .load(Ordering::Relaxed)
    {
        #[cfg(windows)]
        let size = window.outer_size()?;
        window.move_window(Position::TrayCenter)?;
        // Windows can resize the popup during a move across monitors with different DPI.
        #[cfg(windows)]
        if window.outer_size()? != size {
            window.move_window(Position::TrayCenter)?;
        }
    } else {
        window.center()?;
    }
    Ok(())
}

pub fn main_window_requested(app: &AppHandle) -> bool {
    app.state::<WindowState>()
        .requested_visible
        .load(Ordering::SeqCst)
}

fn reveal_main_window(app: &AppHandle, window: &WebviewWindow) -> tauri::Result<()> {
    #[cfg(target_os = "windows")]
    suspension::resume(window);
    let config = crate::monitor::current_config(app);
    if let Err(error) = window.set_always_on_top(config["pinWindow"].as_bool().unwrap_or(false)) {
        log::warn!("event=window_pin_failed error={error}");
    }
    if let Err(error) = position_main_window(app, window) {
        log::warn!("event=window_position_failed error={error}");
    }
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;

        let gtk_window = window.gtk_window()?;
        // Tao queues show(), so an immediate set_focus() can still see a hidden window.
        gtk_window.show_all();
        // D-Bus tray clicks do not update GTK's last user interaction timestamp.
        let timestamp = gtk_window
            .window()
            .and_then(|window| window.downcast::<gdkx11::X11Window>().ok())
            .map(|window| gdkx11::functions::x11_get_server_time(&window))
            .unwrap_or(gtk::gdk::ffi::GDK_CURRENT_TIME as u32);
        gtk_window.present_with_time(timestamp);
    }
    #[cfg(not(target_os = "linux"))]
    {
        window.show()?;
        if let Err(error) = window.set_focus() {
            log::warn!("event=window_focus_failed error={error}");
        }
    }
    let _ = app.emit_to("main", "main-window-shown", ());
    Ok(())
}

pub fn show_main_window(app: &AppHandle) {
    let handle = app.clone();
    if let Err(error) = app.run_on_main_thread(move || {
        let state = handle.state::<WindowState>();
        state.generation.fetch_add(1, Ordering::SeqCst);
        state.requested_visible.store(true, Ordering::SeqCst);
        if let Some(window) = handle.get_webview_window("main") {
            if state.ready.load(Ordering::SeqCst)
                && let Err(error) = reveal_main_window(&handle, &window)
            {
                log::error!("event=window_show_failed error={error}");
            }
            return;
        }
        state.ready.store(false, Ordering::SeqCst);
        let result = WebviewWindowBuilder::from_config(&handle, &handle.config().app.windows[0])
            .and_then(|builder| {
                let builder = if let Some(snapshot) = crate::monitor::current_snapshot() {
                    builder.initialization_script(format!(
                        "window.__INITIAL_MONITOR_STATE__ = {};",
                        serde_json::to_string(&snapshot)?
                    ))
                } else {
                    builder
                };
                let builder = builder.initialization_script(format!(
                    "window.__INITIAL_LOG_LEVEL__ = {};",
                    serde_json::to_string(&crate::diagnostics::get_log_level_state(
                        handle.clone()
                    ))?
                ));
                builder.visible(false).build()
            });
        if let Err(error) = result {
            state.requested_visible.store(false, Ordering::SeqCst);
            log::error!("event=window_create_failed error={error}");
        }
    }) {
        log::error!("event=window_create_schedule_failed error={error}");
    }
}

pub fn hide_main_window(app: &AppHandle) {
    let handle = app.clone();
    if let Err(error) = app.run_on_main_thread(move || {
        if let Some(window) = handle.get_webview_window("main")
            && let Err(error) = window.hide()
        {
            log::error!("event=window_hide_failed error={error}");
            return;
        }
        let state = handle.state::<WindowState>();
        state.requested_visible.store(false, Ordering::SeqCst);
        state.generation.fetch_add(1, Ordering::SeqCst);
        #[cfg(target_os = "windows")]
        suspension::schedule(&handle);
    }) {
        log::error!("event=window_dismiss_schedule_failed error={error}");
    }
}

#[cfg(any(target_os = "windows", test))]
fn should_suspend(
    scheduled_generation: u64,
    current_generation: u64,
    visible: bool,
    ready: bool,
) -> bool {
    scheduled_generation == current_generation && !visible && ready
}

pub fn on_main_destroyed(app: &AppHandle) {
    let state = app.state::<WindowState>();
    state.generation.fetch_add(1, Ordering::SeqCst);
    state.ready.store(false, Ordering::SeqCst);
    state.requested_visible.store(false, Ordering::SeqCst);
}

pub fn toggle_main_window(app: &AppHandle) {
    if main_window_requested(app) {
        hide_main_window(app);
    } else {
        show_main_window(app);
    }
}

pub fn refresh_main_window(app: &AppHandle) {
    let handle = app.clone();
    if let Err(error) = app.run_on_main_thread(move || {
        if let Some(window) = handle.get_webview_window("main") {
            let state = handle.state::<WindowState>();
            state.generation.fetch_add(1, Ordering::SeqCst);
            state.requested_visible.store(true, Ordering::SeqCst);
            #[cfg(target_os = "windows")]
            suspension::resume(&window);
            let was_ready = state.ready.swap(false, Ordering::SeqCst);
            if let Err(error) = window.reload() {
                state.ready.store(was_ready, Ordering::SeqCst);
                log::warn!("event=window_reload_failed error={error}");
            }
        }
        show_main_window(&handle);
    }) {
        log::error!("event=window_reload_schedule_failed error={error}");
    }
}

pub fn show_about_window(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let result = match handle.get_webview_window("about") {
            Some(window) => Ok(window),
            _ => WebviewWindowBuilder::new(
                &handle,
                "about",
                tauri::WebviewUrl::App("about.html".into()),
            )
            .title("zmk-battery-center - About")
            .inner_size(600.0, 500.0)
            .initialization_script(format!(
                "window.__INITIAL_LOG_LEVEL__ = {};",
                serde_json::to_string(&crate::diagnostics::get_log_level_state(handle.clone()))
                    .unwrap_or_default()
            ))
            .center()
            .build(),
        };
        match result {
            Ok(window) => {
                let _ = window.show();
                let _ = window.set_focus();
            }
            Err(error) => log::error!("event=about_window_open_failed error={error}"),
        }
    });
}

#[tauri::command]
pub async fn dismiss_main_window(app: AppHandle) {
    hide_main_window(&app);
}

#[tauri::command]
pub async fn window_ready(
    app: AppHandle,
    window: WebviewWindow,
    width: f64,
    height: f64,
) -> Result<(), String> {
    if window.label() != "main" {
        return Ok(());
    }
    let handle = app.clone();
    let (reply, result) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let state = handle.state::<WindowState>();
        if let Err(error) = resize_main_window(&window, width, height) {
            log::warn!("event=window_size_failed error={error}");
        }
        state.ready.store(true, Ordering::SeqCst);
        let revealed = if state.requested_visible.load(Ordering::SeqCst) {
            reveal_main_window(&handle, &window).map_err(|error| error.to_string())
        } else {
            #[cfg(target_os = "windows")]
            suspension::schedule(&handle);
            Ok(())
        };
        let _ = reply.send(revealed);
    })
    .map_err(|error| error.to_string())?;
    result.await.map_err(|error| error.to_string())?
}

fn resize_main_window(window: &WebviewWindow, width: f64, height: f64) -> Result<(), String> {
    let size = content_size(width, height, get_windows_text_scale_factor())?;
    window.set_size(size).map_err(|error| error.to_string())
}

fn content_size(width: f64, height: f64, scale: f64) -> Result<tauri::LogicalSize<f64>, String> {
    if [width, height, scale]
        .iter()
        .any(|value| !value.is_finite() || *value <= 0.0)
    {
        return Err("Content dimensions and scale must be positive and finite".into());
    }
    Ok(tauri::LogicalSize::new(width * scale, height * scale))
}

#[tauri::command]
pub async fn position_main_window_at_tray(
    app: AppHandle,
    window: WebviewWindow,
) -> Result<(), String> {
    if window.label() == "main" {
        position_main_window(&app, &window).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub fn get_windows_text_scale_factor() -> f64 {
    #[cfg(target_os = "windows")]
    {
        match UISettings::new() {
            Ok(settings) => match settings.TextScaleFactor() {
                Ok(factor) => {
                    log::debug!("event=text_scale_factor_read value={factor}");
                    factor
                }
                Err(e) => {
                    log::error!("event=text_scale_factor_read_failed error={e:?} using=1.0");
                    1.0
                }
            },
            Err(e) => {
                log::error!("event=ui_settings_create_failed error={e:?} using=1.0");
                1.0
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        log::info!("event=text_scale_factor_default reason=non_windows value=1.0");
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::{content_size, should_suspend};

    #[test]
    fn suspends_only_the_current_ready_hidden_window() {
        assert!(should_suspend(1, 1, false, true));
        assert!(!should_suspend(1, 2, false, true));
        assert!(!should_suspend(1, 1, true, true));
        assert!(!should_suspend(1, 2, true, true));
        assert!(!should_suspend(1, 1, false, false));
    }

    #[test]
    fn scales_content_for_text_scale() {
        assert_eq!(
            content_size(360.0, 200.0, 1.25).unwrap(),
            tauri::LogicalSize::new(450.0, 250.0)
        );
        assert_eq!(
            content_size(360.0, 200.0, 1.0).unwrap(),
            tauri::LogicalSize::new(360.0, 200.0)
        );
    }

    #[test]
    fn rejects_invalid_content_dimensions() {
        for invalid in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(content_size(invalid, 200.0, 1.0).is_err());
            assert!(content_size(360.0, invalid, 1.0).is_err());
            assert!(content_size(360.0, 200.0, invalid).is_err());
        }
    }
}
