use windows::Win32::Foundation::{E_FAIL, HWND, RECT};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, Result, w};

// All coordinates are physical screen pixels, including on monitors left of the primary.
pub(super) struct Space {
    bar: RECT,
    start: i32,
    end: i32,
    dpi: u32,
}

impl Space {
    pub fn fit(&self, width: i32) -> Option<RECT> {
        let length = (width * self.dpi as i32 + 95) / 96;
        let minimum = (24 * self.dpi as i32 + 95) / 96;
        if self.end <= self.start || length < minimum || minimum == 0 {
            return None;
        }
        let start = (self.end - length).max(self.start);
        let mut rect = self.bar;
        if vertical(rect) {
            rect.top = start;
            rect.bottom = self.end;
        } else {
            rect.left = start;
            rect.right = self.end;
        }
        (rect.right - rect.left >= minimum && rect.bottom - rect.top >= minimum).then_some(rect)
    }
}

fn vertical(bar: RECT) -> bool {
    bar.bottom - bar.top > bar.right - bar.left
}

fn bounds(hwnd: HWND) -> Result<RECT> {
    let mut rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rect)? };
    if rect.left >= rect.right || rect.top >= rect.bottom {
        return Err(Error::new(E_FAIL, "Taskbar layout is not ready"));
    }
    Ok(rect)
}

pub(super) fn owner(hwnd: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    pid
}

// Run only on the MTA thread. Never query the widget or other processes' hosted windows:
// a UIA provider can synchronously wait on the thread which owns the window.
pub(super) fn measure(taskbar: HWND) -> Result<Space> {
    let bar = bounds(taskbar)?;
    let shell = owner(taskbar);
    let axis = |r: RECT| {
        if vertical(bar) {
            (r.top, r.bottom)
        } else {
            (r.left, r.right)
        }
    };
    let tray = unsafe { FindWindowExW(Some(taskbar), None, w!("TrayNotifyWnd"), None)? };
    let mut end = axis(bounds(tray)?).0.min(axis(bar).1);
    let mut start = None;
    unsafe {
        let uia: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        let condition = uia.CreateTrueCondition()?;
        let cache = uia.CreateCacheRequest()?;
        for property in [
            UIA_AutomationIdPropertyId,
            UIA_BoundingRectanglePropertyId,
            UIA_ProcessIdPropertyId,
            UIA_ControlTypePropertyId,
            UIA_IsOffscreenPropertyId,
        ] {
            cache.AddProperty(property)?;
        }
        cache.SetAutomationElementMode(AutomationElementMode_None)?;
        let mut previous = None;
        while let Ok(child) = FindWindowExW(Some(taskbar), previous, None, None) {
            previous = Some(child);
            if owner(child) != shell || !IsWindowVisible(child).as_bool() {
                continue;
            }
            let root = uia.ElementFromHandle(child)?;
            let elements = root.FindAllBuildCache(TreeScope_Subtree, &condition, &cache)?;
            for i in 0..elements.Length()? {
                let element = elements.GetElement(i)?;
                let r = element.CachedBoundingRectangle()?;
                let (left, right) = axis(r);
                if left >= right
                    || left >= end
                    || right <= axis(bar).0
                    || r.top >= bar.bottom
                    || r.bottom <= bar.top
                    || r.left >= bar.right
                    || r.right <= bar.left
                {
                    continue;
                }
                // The visible tray icons can start before the TrayNotifyWnd rectangle.
                let id = element.CachedAutomationId()?;
                if id == "SystemTrayIcon" || id == "NotifyItemIcon" {
                    end = left;
                } else if element.CachedProcessId()? == shell as i32
                    && element.CachedControlType()? == UIA_ButtonControlTypeId
                    && !element.CachedIsOffscreen()?.as_bool()
                {
                    start = Some(start.map_or(right, |edge: i32| edge.max(right)));
                }
            }
        }
        Ok(Space {
            bar,
            start: start.ok_or_else(|| Error::new(E_FAIL, "Taskbar buttons are not ready"))?,
            end,
            dpi: GetDpiForWindow(taskbar),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_between_buttons_and_tray_at_fractional_dpi() {
        let mut space = Space {
            bar: RECT {
                left: -1920,
                top: -60,
                right: 0,
                bottom: 0,
            },
            start: -800,
            end: -300,
            dpi: 120,
        };
        assert_eq!(space.fit(114).unwrap().left, -443);
        space.start = -348;
        let slot = space.fit(114).unwrap();
        assert_eq!((slot.left, slot.right), (-348, -300));
        space.start = -330;
        assert!(space.fit(26).is_some());
        space.start = -329;
        assert!(space.fit(26).is_none());
        space.start = -348;
        space.bar.top = -29;
        assert!(space.fit(26).is_none());
        space.start = -299;
        assert!(space.fit(114).is_none());
    }

    #[test]
    fn uses_vertical_space_without_moving_across_the_bar() {
        let space = Space {
            bar: RECT {
                left: 1872,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            start: 400,
            end: 800,
            dpi: 96,
        };
        assert_eq!(
            space.fit(100),
            Some(RECT {
                left: 1872,
                top: 700,
                right: 1920,
                bottom: 800
            })
        );
    }
}
