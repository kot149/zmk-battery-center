use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows::Win32::UI::WindowsAndMessaging::{BM_CLICK, PostMessageW};
use windows_core::{Error, IUnknown, IUnknownImpl, Interface, Result, implement};

// Explorer's cross-process child is otherwise exposed as a generic window.
#[implement(IRawElementProviderSimple, IInvokeProvider)]
struct WidgetButton(isize);

impl WidgetButton {
    fn provider(hwnd: HWND) -> IRawElementProviderSimple {
        // COM can share the provider across threads. The handle is an opaque ID.
        Self(hwnd.0 as isize).into()
    }

    fn hwnd(&self) -> HWND {
        HWND(self.0 as _)
    }
}

impl IRawElementProviderSimple_Impl for WidgetButton_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider | ProviderOptions_UseComThreading)
    }

    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        if pattern == UIA_InvokePatternId {
            self.to_interface::<IInvokeProvider>().cast()
        } else {
            // UIA expects S_OK and a null interface for unsupported patterns.
            Err(Error::empty())
        }
    }

    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        if property == UIA_ControlTypePropertyId {
            Ok(UIA_ButtonControlTypeId.0.into())
        } else if property == UIA_IsKeyboardFocusablePropertyId {
            Ok(true.into())
        } else if property == UIA_HasKeyboardFocusPropertyId {
            Ok((unsafe { GetFocus() } == self.hwnd()).into())
        } else {
            // The HWND provider supplies the live window title and bounds.
            Ok(VARIANT::default())
        }
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        unsafe { UiaHostProviderFromHwnd(self.hwnd()) }
    }
}

impl IInvokeProvider_Impl for WidgetButton_Impl {
    fn Invoke(&self) -> Result<()> {
        unsafe { PostMessageW(Some(self.hwnd()), BM_CLICK, WPARAM(0), LPARAM(0)) }
    }
}

pub(super) fn get_object(hwnd: HWND, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
    if l.0 as i32 != UiaRootObjectId {
        return None;
    }
    let provider = WidgetButton::provider(hwnd);
    Some(unsafe { UiaReturnRawElementProvider(hwnd, w, l, &provider) })
}

pub(super) fn invoked(hwnd: HWND) {
    if unsafe { UiaClientsAreListening() }.as_bool() {
        let provider = WidgetButton::provider(hwnd);
        if let Err(error) = unsafe { UiaRaiseAutomationEvent(&provider, UIA_Invoke_InvokedEventId) }
        {
            log::warn!("event=taskbar_invoke_event_failed error={error}");
        }
    }
}

pub(super) fn disconnect(hwnd: HWND) {
    unsafe {
        let _ = UiaReturnRawElementProvider(hwnd, WPARAM(0), LPARAM(0), None);
    }
}
