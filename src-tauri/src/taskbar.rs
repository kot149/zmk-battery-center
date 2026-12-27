mod accessibility;
mod host;
mod placement;

use crate::tray_battery_payload::{TrayBatteryPayload, TrayIconComponent};
use host::Host;
use std::cell::{Cell, OnceCell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use tauri::{AppHandle, Manager};
use windows::Win32::Foundation::{
    COLORREF, E_FAIL, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, SetFocus, VK_ESCAPE, VK_RETURN, VK_SPACE, VK_TAB,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

const FOCUS_WIDGET: u32 = WM_APP + 1;
static EXITING: AtomicBool = AtomicBool::new(false);

thread_local! {
    // Tauri thread
    static REVISION: Cell<Option<u64>> = const { Cell::new(None) };
    static WORKER: RefCell<Option<Worker>> = const { RefCell::new(None) };
    static FOCUS_ITEM: OnceCell<tauri::menu::MenuItem<tauri::Wry>> = const { OnceCell::new() };
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    static MENU_MOUSE: Cell<bool> = const { Cell::new(false) };
    // Taskbar thread
    static WIDGET: RefCell<Option<Widget>> = const { RefCell::new(None) };
    static BOUNDS: Cell<Option<RECT>> = const { Cell::new(None) };
    static FOCUS_VISIBLE: Cell<bool> = const { Cell::new(false) };
    static MOUSE_FOCUS: Cell<bool> = const { Cell::new(false) };
}

// Parenting the button to Explorer joins input queues. Keep Tauri's UI thread separate.
struct Worker {
    id: u32,
    updates: mpsc::Sender<TrayBatteryPayload>,
    stopping: Arc<AtomicBool>,
}

impl Worker {
    fn spawn(app: AppHandle) -> Result<Self, Box<dyn std::error::Error>> {
        let (ready, id) = mpsc::sync_channel(1);
        let (updates, pending) = mpsc::channel();
        let stopping = Arc::new(AtomicBool::new(false));
        let stop = stopping.clone();
        thread::Builder::new()
            .name("taskbar".into())
            .spawn(move || {
                let mut msg = MSG::default();
                unsafe {
                    // PostThreadMessageW requires the receiving queue to exist.
                    let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                }
                let mut host = match Host::new() {
                    Ok(host) => host,
                    Err(error) => {
                        log::warn!("event=taskbar_host_failed error={error}");
                        return;
                    }
                };
                if ready.send(unsafe { GetCurrentThreadId() }).is_err() {
                    return;
                }
                let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
                while next_message(&mut msg, &stop) {
                    match msg.message {
                        WM_APP if msg.hwnd.is_invalid() => {
                            if let Some(payload) = pending.try_iter().last() {
                                update(&app, payload, &host);
                            }
                        }
                        FOCUS_WIDGET if msg.hwnd.is_invalid() => {
                            let hwnd = WIDGET.with_borrow(|slot| slot.as_ref().map(|w| w.window.0));
                            if let Some(hwnd) = hwnd.filter(|h| !h.is_invalid()) {
                                unsafe {
                                    let _ = SetForegroundWindow(GetAncestor(hwnd, GA_ROOT));
                                    MOUSE_FOCUS.set(msg.wParam.0 == 0);
                                    let _ = SetFocus(Some(hwnd));
                                    if GetFocus() == hwnd && focus_frame_changed(WM_SETFOCUS) {
                                        paint(hwnd);
                                    }
                                    MOUSE_FOCUS.set(false);
                                }
                            }
                        }
                        _ if host.handle(&msg) => {}
                        _ => unsafe {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        },
                    }
                }
                report_bounds(&app, None);
                drop(host);
                drop(WIDGET.take());
                if initialized {
                    unsafe { CoUninitialize() };
                }
            })?;
        Ok(Self {
            id: id.recv()?,
            updates,
            stopping,
        })
    }

    fn send(&self, payload: TrayBatteryPayload) -> Result<(), Box<dyn std::error::Error>> {
        self.updates.send(payload)?;
        unsafe { PostThreadMessageW(self.id, WM_APP, WPARAM(0), LPARAM(0))? };
        Ok(())
    }
}

fn next_message(msg: &mut MSG, stop: &AtomicBool) -> bool {
    !stop.load(Ordering::Relaxed) && unsafe { GetMessageW(msg, None, 0, 0) }.0 > 0
}

pub(crate) fn supported() -> bool {
    supports_widget(tauri_plugin_os::version())
}

fn supports_widget(version: tauri_plugin_os::Version) -> bool {
    matches!(
        version,
        tauri_plugin_os::Version::Semantic(10, _, 22000..)
            | tauri_plugin_os::Version::Semantic(11.., _, _)
    )
}

pub fn add_focus_item(
    app: &AppHandle,
    menu: &tauri::menu::Submenu<tauri::Wry>,
) -> tauri::Result<()> {
    if supported() {
        let item = tauri::menu::MenuItem::with_id(
            app,
            "focus_taskbar",
            "Focus taskbar widget",
            false,
            None::<&str>,
        )?;
        menu.append(&item)?;
        let _ = FOCUS_ITEM.with(|slot| slot.set(item));
    }
    Ok(())
}

fn report_bounds(app: &AppHandle, bounds: Option<RECT>) {
    use tauri::{PhysicalPosition, PhysicalSize, Rect, tray::TrayIconEvent};

    if BOUNDS.replace(bounds) == bounds {
        return;
    }
    let id = unsafe { GetCurrentThreadId() };
    let handle = app.clone();
    if let Err(error) = app.run_on_main_thread(move || {
        // Detaching is asynchronous. Ignore callbacks from a replaced worker.
        if WORKER.with_borrow(|worker| worker.as_ref().is_some_and(|w| w.id == id)) {
            if let Some(r) = bounds {
                let position = PhysicalPosition::new(r.left, r.top);
                crate::tray::record_tray_position(
                    &handle,
                    &TrayIconEvent::Move {
                        id: "taskbar".into(),
                        position: position.cast(),
                        rect: Rect {
                            position: position.into(),
                            size: PhysicalSize::new(
                                (r.right - r.left) as u32,
                                (r.bottom - r.top) as u32,
                            )
                            .into(),
                        },
                    },
                );
            }
            set_widget_active(&handle, bounds.is_some());
        }
    }) {
        log::warn!("event=taskbar_visibility_failed error={error}");
    }
}

fn set_tray_visible(app: &AppHandle, visible: bool) {
    if let Some(tray) = app.tray_by_id("tray_icon")
        && let Err(error) = tray.set_visible(visible)
    {
        log::warn!("event=tray_visibility_failed error={error}");
    }
}

fn set_widget_active(app: &AppHandle, active: bool) {
    if EXITING.load(Ordering::Relaxed) || ACTIVE.replace(active) == active {
        return;
    }
    set_tray_visible(app, !active);
    if !active {
        // tray-icon does not propagate Shell_NotifyIconW failures during shell transitions.
        let handle = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            let app = handle.clone();
            if let Err(error) = handle.run_on_main_thread(move || {
                if !ACTIVE.get() && !EXITING.load(Ordering::Relaxed) {
                    set_tray_visible(&app, true);
                }
            }) {
                log::warn!("event=tray_restore_failed error={error}");
            }
        });
    }
    FOCUS_ITEM.with(|slot| {
        if let Some(item) = slot.get() {
            let _ = item.set_enabled(active);
        }
    });
}

pub fn focus() {
    let keyboard = !MENU_MOUSE.replace(false);
    request_focus(keyboard);
}

fn request_focus(keyboard: bool) {
    if let Some(id) = WORKER.with_borrow(|slot| slot.as_ref().map(|w| w.id))
        && let Err(error) =
            unsafe { PostThreadMessageW(id, FOCUS_WIDGET, WPARAM(keyboard as usize), LPARAM(0)) }
    {
        log::warn!("event=taskbar_focus_failed error={error}");
    }
}

struct Widget {
    app: AppHandle,
    payload: TrayBatteryPayload,
    window: NativeWindow,
}

#[derive(Default)]
struct NativeWindow(HWND);

impl Drop for NativeWindow {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }
}

fn battery_text(payload: &TrayBatteryPayload) -> String {
    use std::fmt::Write;

    let mut text = String::from("Show or hide ZMK Battery Center: ");
    if payload.disconnected {
        text.push_str("Offline");
        if payload.central_percent.is_none()
            && (payload.row_count < 2 || payload.peripheral_percent.is_none())
        {
            return text;
        }
        text.push_str(", last known: ");
    }
    let rows = [
        (&payload.central_label, payload.central_percent),
        (&payload.peripheral_label, payload.peripheral_percent),
    ];
    for (index, (label, level)) in rows.into_iter().take(payload.row_count.into()).enumerate() {
        if index != 0 {
            text.push('\n');
        }
        if let Some(label) = label {
            text.push_str(label);
            text.push(' ');
        }
        match level {
            Some(percent) => write!(text, "{percent}%").unwrap(),
            None => text.push_str("--"),
        }
    }
    text
}

fn accept_revision(revision: u64) -> bool {
    if REVISION.get().is_some_and(|previous| previous >= revision) {
        return false;
    }
    REVISION.set(Some(revision));
    true
}

pub fn refresh(
    app: &AppHandle,
    revision: u64,
    payload: Option<TrayBatteryPayload>,
) -> Result<(), String> {
    let handle = app.clone();
    app.run_on_main_thread(move || {
        // Snapshot publishing is asynchronous and can finish out of order.
        if EXITING.load(Ordering::Relaxed) || !accept_revision(revision) {
            return;
        }
        let Some(payload) = payload else {
            shutdown();
            set_widget_active(&handle, false);
            return;
        };
        if WORKER.with_borrow(Option::is_none) {
            if !supported() {
                return;
            }
            match Worker::spawn(handle.clone()) {
                Ok(worker) => WORKER.set(Some(worker)),
                Err(error) => {
                    log::warn!("event=taskbar_worker_failed error={error}");
                    return;
                }
            }
        }
        if let Err(error) = WORKER.with_borrow(|worker| worker.as_ref().unwrap().send(payload)) {
            log::warn!("event=taskbar_send_failed error={error}");
            shutdown();
            set_widget_active(&handle, false);
        }
    })
    .map_err(|error| error.to_string())
}

pub fn begin_exit(app: &AppHandle) -> bool {
    if EXITING.swap(true, Ordering::Relaxed) {
        return false;
    }
    if let Err(error) = app.run_on_main_thread(shutdown) {
        log::warn!("event=taskbar_shutdown_failed error={error}");
    }
    true
}

pub fn shutdown() {
    if let Some(worker) = WORKER.take() {
        // A full message queue can reject WM_QUIT, but already has work to wake the loop.
        worker.stopping.store(true, Ordering::Relaxed);
        // Detaching can synchronously message Tauri's windows. Never join from the UI thread.
        if let Err(error) = unsafe { PostThreadMessageW(worker.id, WM_QUIT, WPARAM(0), LPARAM(0)) }
        {
            log::warn!("event=taskbar_stop_failed error={error}");
        }
    }
}

#[derive(Debug, PartialEq)]
enum Update {
    Repaint,
    Resize,
}

fn update_payload(current: &mut TrayBatteryPayload, next: TrayBatteryPayload) -> Option<Update> {
    if *current == next {
        return None;
    }
    let resize = Layout::new(current).width() != Layout::new(&next).width();
    *current = next;
    Some(if resize {
        Update::Resize
    } else {
        Update::Repaint
    })
}

fn update(app: &AppHandle, payload: TrayBatteryPayload, host: &Host) {
    let Some(mut widget) = WIDGET.take() else {
        WIDGET.set(Some(Widget {
            app: app.clone(),
            payload,
            window: NativeWindow::default(),
        }));
        host.request();
        return;
    };
    let change = update_payload(&mut widget.payload, payload);
    let hwnd = widget.window.0;
    let title = (change.is_some() && !hwnd.is_invalid()).then(|| battery_text(&widget.payload));
    WIDGET.set(Some(widget));
    if let Some(title) = title
        && let Err(error) = unsafe { SetWindowTextW(hwnd, &HSTRING::from(title)) }
    {
        log::warn!("event=taskbar_text_failed error={error}");
    }
    match change {
        Some(Update::Resize) => host.request(),
        Some(Update::Repaint) if !hwnd.is_invalid() => paint(hwnd),
        _ => {}
    }
}

fn hide_widget() {
    if let Some(mut widget) = WIDGET.take() {
        report_bounds(&widget.app, None);
        widget.window = NativeWindow::default();
        WIDGET.set(Some(widget));
    }
}

fn place_widget(bar: HWND, space: placement::Space) -> windows::core::Result<()> {
    let Some(mut widget) = WIDGET.take() else {
        return Ok(());
    };
    let width = Layout::new(&widget.payload).width();
    let Some(target) = space.fit(width) else {
        WIDGET.set(Some(widget));
        hide_widget();
        return Ok(());
    };

    // SetParent and SetWindowPos can synchronously dispatch window messages.
    if widget.window.0.is_invalid() || unsafe { GetParent(widget.window.0) }.ok() != Some(bar) {
        match NativeWindow::new(bar, &battery_text(&widget.payload)) {
            Ok(window) => widget.window = window,
            Err(error) => {
                WIDGET.set(Some(widget));
                return Err(error);
            }
        }
    }
    let hwnd = widget.window.0;
    WIDGET.set(Some(widget));
    unsafe {
        let mut current = RECT::default();
        GetWindowRect(hwnd, &mut current)?;
        if current != target || !IsWindowVisible(hwnd).as_bool() {
            let mut origin = POINT {
                x: target.left,
                y: target.top,
            };
            ScreenToClient(bar, &mut origin).ok()?;
            SetWindowPos(
                hwnd,
                Some(HWND_TOP),
                origin.x,
                origin.y,
                target.right - target.left,
                target.bottom - target.top,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )?;
        }
    }
    paint(hwnd);
    Ok(())
}

impl NativeWindow {
    fn new(bar: HWND, text: &str) -> windows::core::Result<Self> {
        unsafe {
            let window = Self(CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
                w!("BUTTON"),
                &HSTRING::from(text),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(GetModuleHandleW(None)?.into()),
                None,
            )?);
            SetWindowSubclass(window.0, Some(window_proc), 1, 0).ok()?;
            SetWindowLongPtrW(window.0, GWL_STYLE, (WS_CHILD | WS_TABSTOP).0 as isize);
            // A successful SetParent also returns NULL when the previous parent was the desktop.
            let _ = SetParent(window.0, Some(bar));
            if GetParent(window.0)? != bar {
                return Err(windows::core::Error::new(
                    E_FAIL,
                    "Taskbar attachment failed",
                ));
            }
            Ok(window)
        }
    }
}

unsafe extern "system" fn menu_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if msg == WM_MENUSELECT && l.0 != 0 {
        MENU_MOUSE.set((w.0 >> 16) as u32 & MF_MOUSESELECT.0 != 0);
    }
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}

fn show_tray_menu(app: &AppHandle, point: POINT, keyboard: bool) -> tauri::Result<()> {
    use tauri::menu::{ContextMenu, Menu};

    let Some(tray) = app.tray_by_id("tray_icon") else {
        return Ok(());
    };
    let Some(menu) = app.try_state::<Menu<tauri::Wry>>() else {
        return Ok(());
    };
    // Use the tray's command handler even before the main WebView exists.
    let owner = HWND(tray.with_inner_tray_icon(|icon| icon.window_handle() as isize)? as _);
    let popup = HMENU(menu.hpopupmenu()? as _);
    unsafe {
        let _ = SetForegroundWindow(owner);
        MENU_MOUSE.set(!keyboard);
        let _ = SetWindowSubclass(owner, Some(menu_proc), 1, 0);
        let command = TrackPopupMenu(
            popup,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD,
            point.x,
            point.y,
            None,
            owner,
            None,
        );
        let _ = RemoveWindowSubclass(owner, Some(menu_proc), 1);
        if command.0 != 0 {
            let _ = PostMessageW(
                Some(owner),
                WM_COMMAND,
                WPARAM(command.0 as usize),
                LPARAM(0),
            );
        } else if keyboard && GetForegroundWindow() == owner {
            request_focus(true);
        }
        let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
    }
    Ok(())
}

fn activate(hwnd: HWND, context_menu: Option<LPARAM>) {
    let Some(bounds) = BOUNDS.get() else { return };
    let Some(app) = WIDGET.with_borrow(|slot| {
        slot.as_ref()
            .filter(|widget| widget.window.0 == hwnd)
            .map(|widget| widget.app.clone())
    }) else {
        return;
    };
    let center = POINT {
        x: bounds.left + (bounds.right - bounds.left) / 2,
        y: bounds.top + (bounds.bottom - bounds.top) / 2,
    };
    let point = match context_menu {
        // WM_CONTEXTMENU uses (-1, -1) for keyboard invocation.
        Some(LPARAM(coords)) if coords != -1 => POINT {
            x: coords as i16 as i32,
            y: (coords >> 16) as i16 as i32,
        },
        _ => center,
    };
    let handle = app.clone();
    if let Err(error) = app.run_on_main_thread(move || {
        if EXITING.load(Ordering::Relaxed) {
            return;
        }
        if let Some(coords) = context_menu {
            if let Err(error) = show_tray_menu(&handle, point, coords.0 == -1) {
                log::warn!("event=taskbar_menu_failed error={error}");
            }
        } else {
            crate::window::toggle_main_window(&handle);
        }
    }) {
        log::warn!("event=taskbar_activate_failed error={error}");
    } else if context_menu.is_none() {
        accessibility::invoked(hwnd);
    }
}

fn focus_frame_changed(msg: u32) -> bool {
    let visible = match msg {
        WM_SETFOCUS => !MOUSE_FOCUS.get(),
        WM_KILLFOCUS | WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP | WM_RBUTTONDOWN
        | WM_RBUTTONDBLCLK | WM_RBUTTONUP => false,
        _ => return false,
    };
    FOCUS_VISIBLE.replace(visible) != visible
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if focus_frame_changed(msg) {
        paint(hwnd);
    }
    match msg {
        WM_PAINT => {
            unsafe {
                let _ = ValidateRect(Some(hwnd), None);
            }
            return LRESULT(0);
        }
        WM_SETTINGCHANGE => {
            paint(hwnd);
            return LRESULT(0);
        }
        WM_GETOBJECT => {
            if let Some(result) = accessibility::get_object(hwnd, w, l) {
                return result;
            }
        }
        WM_DESTROY => accessibility::disconnect(hwnd),
        WM_ERASEBKGND => return LRESULT(1),
        WM_SETCURSOR => unsafe {
            if let Ok(cursor) = LoadCursorW(None, IDC_HAND) {
                SetCursor(Some(cursor));
                return LRESULT(1);
            }
        },
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_SETFOCUS | WM_KILLFOCUS | WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN
        | WM_RBUTTONDBLCLK => return LRESULT(0),
        WM_RBUTTONUP => return unsafe { DefWindowProcW(hwnd, msg, w, l) },
        WM_CONTEXTMENU => {
            activate(hwnd, Some(l));
            return LRESULT(0);
        }
        WM_LBUTTONUP | BM_CLICK => {
            activate(hwnd, None);
            return LRESULT(0);
        }
        WM_KEYDOWN | WM_KEYUP => {
            let key = w.0 as u16;
            if key == VK_RETURN.0 || key == VK_SPACE.0 {
                if msg == WM_KEYDOWN && l.0 & (1 << 30) == 0 {
                    activate(hwnd, None);
                }
                return LRESULT(0);
            }
            if key == VK_ESCAPE.0 || key == VK_TAB.0 {
                unsafe {
                    let _ = SetFocus(Some(GetAncestor(hwnd, GA_ROOT)));
                }
                return LRESULT(0);
            }
        }
        WM_NCDESTROY => WIDGET.with_borrow_mut(|slot| {
            // Explorer owns the parent and can destroy our button during a shell restart.
            if let Some(widget) = slot
                && widget.window.0 == hwnd
            {
                report_bounds(&widget.app, None);
                widget.window.0 = HWND::default();
            }
        }),
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}

fn paint(hwnd: HWND) {
    let mut bounds = RECT::default();
    let visible = unsafe { IsWindowVisible(hwnd).as_bool() }
        && unsafe { GetClientRect(hwnd, &mut bounds) }.is_ok()
        && bounds.right > 0
        && bounds.bottom > 0
        && paint_layer(hwnd, bounds)
            .inspect_err(|error| log::warn!("event=taskbar_paint_failed error={error}"))
            .unwrap_or(false)
        && unsafe { GetWindowRect(hwnd, &mut bounds) }.is_ok();
    if !visible {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
    WIDGET.with_borrow(|slot| {
        if let Some(widget) = slot
            && widget.window.0 == hwnd
        {
            report_bounds(&widget.app, visible.then_some(bounds));
        }
    });
}

fn light_taskbar() -> bool {
    let mut light = 0u32;
    let mut len = size_of::<u32>() as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut light).cast()),
            Some(&mut len),
        )
        .is_ok()
            && light != 0
    }
}

fn paint_layer(hwnd: HWND, bounds: RECT) -> windows::core::Result<bool> {
    let size = SIZE {
        cx: bounds.right,
        cy: bounds.bottom,
    };
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size.cx,
            biHeight: -size.cy,
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    unsafe {
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            let _ = DeleteObject(bitmap.into());
            return Err(windows::core::Error::from_thread());
        }
        let old = SelectObject(dc, bitmap.into());
        let count = size.cx as usize * size.cy as usize;
        bits.cast::<u32>().write_bytes(0, count);
        let drawn = WIDGET.with_borrow(|slot| {
            let Some(widget) = slot else {
                return false;
            };
            if !draw(dc, bounds, GetDpiForWindow(hwnd) as i32, &widget.payload) {
                return false;
            }
            let _ = GdiFlush();
            let pixels = std::slice::from_raw_parts_mut(bits.cast::<u32>(), count);
            apply_alpha(pixels, light_taskbar(), widget.payload.disconnected);
            true
        });
        let result = if drawn {
            UpdateLayeredWindow(
                hwnd,
                None,
                None,
                Some(&size),
                Some(dc),
                Some(&POINT::default()),
                COLORREF::default(),
                Some(&blend),
                ULW_ALPHA,
            )
        } else {
            Ok(())
        };
        SelectObject(dc, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
        result.map(|()| drawn)
    }
}

fn apply_alpha(pixels: &mut [u32], light: bool, disconnected: bool) {
    // White-on-black GDI coverage becomes premultiplied alpha. Keep the icon's own alpha.
    let opacity = match (disconnected, light) {
        (false, _) => 255,
        (true, false) => 128,
        (true, true) => 140, // Keep dark text legible on a light taskbar.
    };
    for pixel in pixels {
        if *pixel >> 24 != 0 {
            continue;
        }
        let alpha = (*pixel & 0xff) * opacity / 255;
        // Windows passes clicks through fully transparent pixels, including spaces between glyphs.
        *pixel = (alpha.max(1) << 24) | if light { 0 } else { alpha * 0x010101 };
    }
}

// Column widths include spacing, in logical pixels.
struct Layout {
    app: i32,
    label: i32,
    battery: i32,
    percent: i32,
}

impl Layout {
    fn new(payload: &TrayBatteryPayload) -> Self {
        use TrayIconComponent::*;
        let width = |item, size| {
            if payload.components.contains(&item) {
                size
            } else {
                0
            }
        };
        let max_level = if payload.row_count > 1 {
            payload.central_percent.max(payload.peripheral_percent)
        } else {
            payload.central_percent
        };
        // Allow 7px per digit. "--" fits the smallest column.
        let percent = match max_level.unwrap_or(0) {
            0..=9 => 22,
            10..=99 => 29,
            100.. => 36,
        };
        Self {
            app: width(AppIcon, 26),
            label: width(RoleLabel, 16),
            battery: width(BatteryIcon, 24),
            percent: width(BatteryPercent, percent),
        }
    }

    fn label_advance(&self) -> i32 {
        // Adjacent text columns share padding without narrowing either glyph's drawing area.
        if self.label > 0 && self.battery == 0 && self.percent > 0 {
            self.label - 4
        } else {
            self.label
        }
    }

    fn width(&self) -> i32 {
        self.app + self.label_advance() + self.battery + self.percent + 10
    }
}

fn draw(dc: HDC, mut bounds: RECT, dpi: i32, payload: &TrayBatteryPayload) -> bool {
    let layout = Layout::new(payload);
    let rows = i32::from(payload.row_count);
    let fit = |width: i32, height: i32| {
        (dpi as f64 / 96.0)
            .min(bounds.right as f64 / width as f64)
            .min(bounds.bottom as f64 / height as f64)
    };
    // Match the taskbar clock's 12 DIP text and 16 DIP line spacing.
    let line_height = 16;
    let horizontal_height = (line_height * rows + 4).max(if layout.app > 0 { 26 } else { 0 });
    let horizontal = fit(layout.width(), horizontal_height);
    let split = layout.percent > 0 && layout.label + layout.battery > 0;
    let stacked_row = if split { 2 * line_height } else { line_height };
    let stacked_height = layout.app + stacked_row * rows + 4;
    let vertical = fit(48, stacked_height);
    let stacked = vertical > horizontal;
    let (scale, height, header, row_height) = if stacked {
        (vertical, stacked_height, layout.app, stacked_row)
    } else {
        (horizontal, horizontal_height, 0, line_height)
    };
    let px = |value: i32| (value as f64 * scale).round() as i32;
    let size = px(12);
    let height = px(height);
    unsafe {
        if size < 6 {
            return false;
        }
        if FOCUS_VISIBLE.get() {
            FrameRect(dc, &bounds, HBRUSH(GetStockObject(WHITE_BRUSH).0));
        }
        bounds.top = (bounds.bottom - height) / 2;
        bounds.bottom = bounds.top + height;
        let mut x = (bounds.right - px(layout.width())) / 2 + px(5);
        if layout.app > 0 {
            let id = tauri::utils::platform::WINDOWS_APP_ICON_RESOURCE_ID;
            if let Ok(module) = GetModuleHandleW(None)
                && let Ok(icon) = LoadIconW(Some(module.into()), PCWSTR(id as usize as _))
            {
                let left = if stacked {
                    (bounds.right - px(20)) / 2
                } else {
                    x + px(2)
                };
                let top = if stacked {
                    bounds.top + px(2)
                } else {
                    (bounds.bottom + bounds.top - px(20)) / 2
                };
                let _ = DrawIconEx(dc, left, top, icon, px(20), px(20), 0, None, DI_NORMAL);
            }
            if !stacked {
                x += px(layout.app);
            }
        }
        let brush = GetStockObject(WHITE_BRUSH);
        SetTextColor(dc, COLORREF(0xffffff));
        SetBkMode(dc, TRANSPARENT);
        let mut metrics = NONCLIENTMETRICSW {
            cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
            ..Default::default()
        };
        if let Err(error) = SystemParametersInfoW(
            SPI_GETNONCLIENTMETRICS,
            metrics.cbSize,
            Some((&raw mut metrics).cast()),
            Default::default(),
        ) {
            log::warn!("event=taskbar_font_failed error={error}");
            return false;
        }
        let mut status_font = metrics.lfStatusFont;
        status_font.lfHeight = -size;
        status_font.lfQuality = ANTIALIASED_QUALITY;
        let font = CreateFontIndirectW(&status_font);
        let old_font = SelectObject(dc, font.into());
        let parts = [
            (payload.central_label.as_deref(), payload.central_percent),
            (
                payload.peripheral_label.as_deref(),
                payload.peripheral_percent,
            ),
        ];
        let top = bounds.top + (height + px(header) - px(rows * row_height)) / 2;
        for (i, (label, level)) in parts.into_iter().take(rows as usize).enumerate() {
            let y = top + px(i as i32 * row_height + line_height / 2);
            let mut left = if stacked {
                (bounds.right - px(layout.label + layout.battery)) / 2
            } else {
                x
            };
            if layout.label > 0 {
                draw_text(
                    dc,
                    left,
                    y,
                    px(layout.label),
                    size,
                    DT_CENTER,
                    label.unwrap_or_default(),
                );
                left += px(layout.label_advance());
            }
            if layout.battery > 0 {
                draw_battery(dc, HBRUSH(brush.0), left + px(1), y, px(22), px(10), level);
                left += px(layout.battery);
            }
            if layout.percent > 0 {
                if stacked {
                    left = (bounds.right - px(layout.percent)) / 2;
                }
                let percent = level.map(|n| format!("{n}%"));
                draw_text(
                    dc,
                    left,
                    y + if stacked && split { px(line_height) } else { 0 },
                    px(layout.percent),
                    size,
                    DT_RIGHT,
                    percent.as_deref().unwrap_or("--"),
                );
            }
        }
        SelectObject(dc, old_font);
        let _ = DeleteObject(font.into());
    }
    true
}

fn draw_text(dc: HDC, x: i32, y: i32, width: i32, size: i32, align: DRAW_TEXT_FORMAT, text: &str) {
    let mut buf = [0; 8];
    let mut len = 0;
    for (dest, unit) in buf.iter_mut().zip(text.encode_utf16()) {
        *dest = unit;
        len += 1;
    }
    let mut rect = RECT {
        left: x,
        top: y - size,
        right: x + width,
        bottom: y + size,
    };
    unsafe {
        DrawTextW(
            dc,
            &mut buf[..len],
            &mut rect,
            align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
}

fn draw_battery(
    dc: HDC,
    brush: HBRUSH,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    level: Option<u8>,
) {
    let inset = (height / 5).max(2);
    let body = RECT {
        left: x,
        top: y - height / 2,
        right: x + width - inset,
        bottom: y + height / 2 + 1,
    };
    let cap = RECT {
        left: body.right,
        top: y - inset,
        right: x + width,
        bottom: y + inset + 1,
    };
    unsafe {
        let pen = SelectObject(dc, GetStockObject(WHITE_PEN));
        let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
        let corner = 2 * inset + 1;
        let _ = RoundRect(
            dc,
            body.left,
            body.top,
            body.right,
            body.bottom,
            corner,
            corner,
        );
        FillRect(dc, &cap, brush);
        if let Some(n @ 1..) = level {
            let filled = ((body.right - x - 2 * inset) * i32::from(n) / 100).max(1);
            let fill = RECT {
                left: x + inset,
                top: body.top + inset,
                right: x + inset + filled,
                bottom: body.bottom - inset,
            };
            let corner = (inset + 1).min(filled).min(fill.bottom - fill.top);
            if corner < 3 {
                FillRect(dc, &fill, brush);
            } else {
                SelectObject(dc, brush.into());
                let _ = RoundRect(
                    dc,
                    fill.left,
                    fill.top,
                    fill.right,
                    fill.bottom,
                    corner,
                    corner,
                );
            }
        }
        SelectObject(dc, old_brush);
        SelectObject(dc, pen);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(components: Vec<TrayIconComponent>) -> TrayBatteryPayload {
        TrayBatteryPayload {
            enabled: true,
            components,
            row_count: 2,
            central_label: Some("L".into()),
            central_percent: Some(0),
            peripheral_label: Some("R".into()),
            peripheral_percent: None,
            disconnected: false,
        }
    }

    #[test]
    fn window_title_distinguishes_zero_missing_and_disconnected() {
        let mut payload = payload(vec![TrayIconComponent::BatteryPercent]);
        assert!(battery_text(&payload).ends_with("L 0%\nR --"));
        payload.peripheral_percent = Some(100);
        assert!(battery_text(&payload).ends_with("L 0%\nR 100%"));
        payload.row_count = 1;
        assert!(battery_text(&payload).ends_with("L 0%"));
        payload.disconnected = true;
        assert!(battery_text(&payload).ends_with("Offline, last known: L 0%"));
        payload.row_count = 2;
        assert!(battery_text(&payload).ends_with("Offline, last known: L 0%\nR 100%"));
        payload.central_percent = None;
        payload.peripheral_percent = None;
        assert!(battery_text(&payload).ends_with("Offline"));
    }

    #[test]
    fn supports_windows_11_from_build_22000() {
        use tauri_plugin_os::Version::Semantic;
        assert!(!supports_widget(Semantic(10, 0, 21999)));
        assert!(supports_widget(Semantic(10, 0, 22000)));
        assert!(supports_widget(Semantic(11, 0, 0)));
    }

    #[test]
    fn stale_updates_cannot_reenable_a_disabled_widget() {
        assert!(accept_revision(0));
        assert!(accept_revision(12));
        assert!(!accept_revision(11));
        assert!(!accept_revision(12));
        assert!(accept_revision(13));
    }

    #[test]
    fn shutdown_does_not_depend_on_a_quit_message() {
        let mut msg = MSG::default();
        unsafe {
            let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
            PostThreadMessageW(GetCurrentThreadId(), WM_APP, WPARAM(0), LPARAM(0)).unwrap();
        }
        assert!(!next_message(&mut msg, &AtomicBool::new(true)));
    }

    #[test]
    fn selected_components_get_exactly_their_own_columns() {
        use TrayIconComponent::*;
        for (components, expected) in [
            (vec![AppIcon, BatteryPercent], [true, false, false, true]),
            (vec![RoleLabel], [false, true, false, false]),
            (vec![BatteryIcon], [false, false, true, false]),
            (vec![BatteryPercent], [false, false, false, true]),
            (
                vec![AppIcon, RoleLabel, BatteryIcon, BatteryPercent],
                [true; 4],
            ),
        ] {
            let layout = Layout::new(&payload(components));
            assert_eq!(
                [layout.app, layout.label, layout.battery, layout.percent].map(|w| w > 0),
                expected
            );
        }
    }

    #[test]
    fn transparent_gaps_remain_clickable_and_glyphs_contrast_with_the_taskbar() {
        let mut pixels = [0, 0x00808080, 0x00ffffff, 0xff1270ae];
        let mut light = pixels;
        apply_alpha(&mut pixels, false, false);
        apply_alpha(&mut light, true, false);
        assert_eq!(pixels, [0x01000000, 0x80808080, 0xffffffff, 0xff1270ae]);
        assert_eq!(light, [0x01000000, 0x80000000, 0xff000000, 0xff1270ae]);
        for (light, glyph) in [(false, 0x80808080), (true, 0x8c000000)] {
            let mut offline = [0, 0x00ffffff, 0xff1270ae];
            apply_alpha(&mut offline, light, true);
            assert_eq!(offline, [0x01000000, glyph, 0xff1270ae]);
        }
    }

    fn percent_pixels(data: &TrayBatteryPayload) -> Vec<COLORREF> {
        let bounds = RECT {
            right: 48,
            bottom: 48,
            ..Default::default()
        };
        unsafe {
            let dc = CreateCompatibleDC(None);
            let bitmap = CreateBitmap(48, 48, 1, 32, None);
            let old = SelectObject(dc, bitmap.into());
            FillRect(dc, &bounds, HBRUSH(GetStockObject(BLACK_BRUSH).0));
            assert!(draw(dc, bounds, 96, data));
            let pixels = (0..48 * 48).map(|i| GetPixel(dc, i % 48, i / 48)).collect();
            SelectObject(dc, old);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
            pixels
        }
    }

    #[test]
    fn percentages_share_the_right_edge_and_fit_the_widest_visible_value() {
        let mut data = payload(vec![TrayIconComponent::BatteryPercent]);
        data.peripheral_percent = Some(9);
        let single = Layout::new(&data).width();
        data.peripheral_percent = Some(10);
        let double = Layout::new(&data).width();
        data.central_percent = Some(99);
        assert_eq!(Layout::new(&data).width(), double);
        data.central_percent = Some(100);
        let triple = Layout::new(&data).width();
        assert!(single < double && double < triple);

        data.peripheral_percent = Some(8);
        let pixels = percent_pixels(&data);
        let right_edge = |row: &[COLORREF]| {
            row.as_chunks::<48>()
                .0
                .iter()
                .filter_map(|line| line.iter().rposition(|pixel| *pixel != COLORREF(0)))
                .max()
                .unwrap()
        };
        let (top, bottom) = pixels.split_at(48 * 24);
        assert_eq!(right_edge(top), right_edge(bottom));

        data.central_percent = Some(8);
        data.peripheral_percent = Some(100);
        data.row_count = 1;
        assert_eq!(Layout::new(&data).width(), single);
    }

    #[test]
    fn percent_changes_resize_only_when_the_column_width_changes() {
        let mut data = payload(vec![TrayIconComponent::BatteryPercent]);
        data.row_count = 1;
        let mut pixels = percent_pixels(&data);
        assert!(pixels.contains(&COLORREF(0xffffff)));
        for (percent, expected) in [
            (9, Update::Repaint),
            (10, Update::Resize),
            (99, Update::Repaint),
            (100, Update::Resize),
            (37, Update::Resize),
            (8, Update::Resize),
        ] {
            let mut next = data.clone();
            next.central_percent = Some(percent);
            assert_eq!(update_payload(&mut data, next), Some(expected));
            assert!(battery_text(&data).ends_with(&format!("L {percent}%")));
            let updated = percent_pixels(&data);
            assert!(updated.contains(&COLORREF(0xffffff)));
            assert_ne!(updated, pixels);
            pixels = updated;
        }
    }

    #[test]
    fn focus_frame_is_removed_on_mouse_input_and_blur() {
        let data = payload(vec![TrayIconComponent::BatteryPercent]);
        let normal = percent_pixels(&data);
        assert_eq!(normal[0], COLORREF(0));
        MOUSE_FOCUS.set(true);
        assert!(!focus_frame_changed(WM_SETFOCUS));
        assert_eq!(percent_pixels(&data), normal);
        MOUSE_FOCUS.set(false);
        for msg in [WM_LBUTTONDOWN, WM_RBUTTONDOWN, WM_KILLFOCUS] {
            assert!(focus_frame_changed(WM_SETFOCUS));
            assert_eq!(percent_pixels(&data)[0], COLORREF(0xffffff));
            assert!(focus_frame_changed(msg));
            assert_eq!(percent_pixels(&data), normal);
        }
    }

    #[test]
    fn constrained_slots_still_show_battery_content() {
        use TrayIconComponent::*;
        let data = payload(vec![AppIcon, RoleLabel, BatteryIcon, BatteryPercent]);
        unsafe {
            let dc = CreateCompatibleDC(None);
            let bitmap = CreateBitmap(49, 48, 1, 32, None);
            let old = SelectObject(dc, bitmap.into());
            let too_small = RECT {
                right: 40,
                bottom: 40,
                ..Default::default()
            };
            assert!(!draw(dc, too_small, 96, &data));
            for right in [47, 48, 49] {
                let bounds = RECT {
                    right,
                    bottom: 48,
                    ..Default::default()
                };
                FillRect(dc, &bounds, HBRUSH(GetStockObject(BLACK_BRUSH).0));
                assert!(draw(dc, bounds, 96, &data));
                assert!(
                    (0..right).any(|x| (0..48).any(|y| GetPixel(dc, x, y) == COLORREF(0xffffff))),
                    "no battery pixels at {right}px"
                );
            }
            SelectObject(dc, old);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
        }
    }
}
