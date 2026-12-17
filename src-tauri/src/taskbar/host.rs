use super::{NativeWindow, hide_widget, place_widget, placement};
use std::cell::Cell;
use std::sync::{LazyLock, mpsc};
use std::thread;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, Result, w};

const MEASURED: u32 = WM_APP + 3;
const REATTACH: u32 = WM_APP + 4;
const REFRESH: usize = 1;
const DEBOUNCE_MS: u32 = 180;
const WATCHDOG_MS: u32 = 60_000;

static TASKBAR_CREATED: LazyLock<u32> =
    LazyLock::new(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) });
static SHELL_HOOK: LazyLock<u32> =
    LazyLock::new(|| unsafe { RegisterWindowMessageW(w!("SHELLHOOK")) });

thread_local! {
    // Out-of-context WinEvents are delivered on the registering thread.
    static WATCH: Cell<Option<(HWND, HWND)>> = const { Cell::new(None) };
}

fn schedule(controller: HWND, delay: u32) {
    unsafe { SetTimer(Some(controller), REFRESH, delay, None) };
}

unsafe extern "system" fn win_event(
    _: HWINEVENTHOOK,
    _: u32,
    hwnd: HWND,
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    if let Some((controller, bar)) = WATCH.get()
        && !hwnd.is_invalid()
        && (hwnd == bar || unsafe { IsChild(bar, hwnd) }.as_bool())
    {
        schedule(controller, DEBOUNCE_MS);
    }
}

unsafe extern "system" fn controller_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    if msg == *TASKBAR_CREATED {
        let _ = unsafe { PostMessageW(Some(hwnd), REATTACH, WPARAM(0), LPARAM(0)) };
    } else if matches!(msg, WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_DPICHANGED)
        || (msg == *SHELL_HOOK
            && matches!(
                w.0 as u32,
                HSHELL_WINDOWCREATED
                    | HSHELL_WINDOWDESTROYED
                    | HSHELL_WINDOWREPLACED
                    | HSHELL_WINDOWREPLACING
            ))
    {
        schedule(hwnd, DEBOUNCE_MS);
    }
    unsafe { DefSubclassProc(hwnd, msg, w, l) }
}

// Keep broadcast notifications on a hidden top-level window. The visible button is a
// child of Explorer, so it neither receives broadcasts nor survives a shell restart.
pub(super) struct Host {
    controller: NativeWindow,
    hooks: Vec<HWINEVENTHOOK>,
    requests: mpsc::SyncSender<()>,
    results: mpsc::Receiver<Result<(isize, placement::Space)>>,
    retries: u8,
}

impl Host {
    pub fn new() -> Result<Self> {
        let controller = unsafe {
            let window = NativeWindow(CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("ZMK taskbar controller"),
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
            SetWindowSubclass(window.0, Some(controller_proc), 1, 0).ok()?;
            window
        };
        let (requests, pending) = mpsc::sync_channel(1);
        let (results_tx, results) = mpsc::channel();
        let thread_id = unsafe { GetCurrentThreadId() };
        // UI Automation can block on Explorer. Never block the button's message loop or
        // join this thread on shutdown. At most one additional scan can be pending.
        thread::Builder::new()
            .name("taskbar-layout".into())
            .spawn(move || {
                let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                for () in pending {
                    let result = initialized.ok().and_then(|_| {
                        let bar = unsafe { FindWindowW(w!("Shell_TrayWnd"), None)? };
                        placement::measure(bar).map(|space| (bar.0 as isize, space))
                    });
                    if results_tx.send(result).is_err() {
                        break;
                    }
                    let _ =
                        unsafe { PostThreadMessageW(thread_id, MEASURED, WPARAM(0), LPARAM(0)) };
                }
                if initialized.is_ok() {
                    unsafe { CoUninitialize() };
                }
            })
            .map_err(|e| Error::new(E_FAIL, e.to_string()))?;
        Ok(Self {
            controller,
            hooks: Vec::new(),
            requests,
            results,
            retries: 0,
        })
    }

    pub fn request(&self) {
        schedule(self.controller.0, WATCHDOG_MS);
        let _ = self.requests.try_send(());
    }

    pub fn handle(&mut self, msg: &MSG) -> bool {
        let controller = self.controller.0;
        match msg.message {
            WM_TIMER if msg.hwnd == controller && msg.wParam.0 == REFRESH => self.request(),
            REATTACH if msg.hwnd == controller => {
                self.unwatch();
                hide_widget();
                self.retries = 0;
                self.request();
            }
            MEASURED if msg.hwnd.is_invalid() => {
                if let Some(result) = self.results.try_iter().last() {
                    match result.and_then(|(bar, space)| self.apply(HWND(bar as _), space)) {
                        Ok(()) => self.retries = 0,
                        Err(error) => {
                            hide_widget();
                            if self.retries == 0 {
                                log::warn!("event=taskbar_layout_failed error={error}");
                            }
                            // TaskbarCreated can precede a usable notification area.
                            if self.retries < 5 {
                                self.retries += 1;
                                schedule(controller, 500);
                            }
                        }
                    }
                }
            }
            _ => return false,
        }
        true
    }

    fn apply(&mut self, bar: HWND, space: placement::Space) -> Result<()> {
        let pid = placement::owner(bar);
        if pid == 0 || unsafe { FindWindowW(w!("Shell_TrayWnd"), None)? } != bar {
            return Err(Error::new(
                E_FAIL,
                "Taskbar was replaced during measurement",
            ));
        }
        if WATCH.get() != Some((self.controller.0, bar)) {
            self.unwatch();
            // Shell notifications cover app buttons. WinEvents cover tray and bar geometry.
            if !unsafe { RegisterShellHookWindow(self.controller.0) }.as_bool() {
                log::warn!("event=taskbar_shell_hook_failed");
            }
            for (first, last) in [
                (EVENT_OBJECT_CREATE, EVENT_OBJECT_REORDER),
                (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
            ] {
                let hook = unsafe {
                    SetWinEventHook(
                        first,
                        last,
                        None,
                        Some(win_event),
                        pid,
                        0,
                        WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                    )
                };
                if hook.is_invalid() {
                    log::warn!("event=taskbar_event_hook_failed");
                } else {
                    self.hooks.push(hook);
                }
            }
            WATCH.set(Some((self.controller.0, bar)));
        }
        place_widget(bar, space)
    }

    fn unwatch(&mut self) {
        if WATCH.take().is_some() {
            let _ = unsafe { DeregisterShellHookWindow(self.controller.0) };
        }
        for hook in self.hooks.drain(..) {
            let _ = unsafe { UnhookWinEvent(hook) };
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.unwatch();
    }
}
