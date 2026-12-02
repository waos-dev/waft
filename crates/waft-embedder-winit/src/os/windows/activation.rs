//! Bringing a window to the front with the input focus, as a Windows app may: Chromium's
//! `HWNDMessageHandler::Activate`. Windows gives the foreground only to a process the user is
//! working with, or one such a process let take it; asked by any other, `SetForegroundWindow`
//! leaves the foreground where it is and flashes the window's taskbar button instead, which draws
//! the user's attention to it. And the keys given to a window, as Flutter's `FlutterWindow::Focus`
//! gives them: `SetFocus` moves them among the windows of the app's thread, and activates one of
//! them only within what Windows lets the app, so it never takes the foreground.
//!
//! The invariant a later editor could break: nothing here gets round that rule. winit's
//! `focus_window` does, faking an Alt key press so that the system takes the app for the one the
//! user is working with, which is what the rule forbids.

use windows::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    HWND_TOP, IsIconic, IsWindowVisible, SW_RESTORE, SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow,
    SetWindowPos, ShowWindow,
};

/// Restores `hwnd` where it is minimized, puts it on top of its band and asks for the foreground
/// for it, which Windows grants or answers with a flash of its taskbar button. A hidden window
/// stays as it is, as winit leaves it: it has no taskbar button, and the focus would go nowhere
/// the user sees.
pub(super) fn activate(hwnd: HWND) {
    let hwnd = hwnd.0;
    // SAFETY: the calls take the window's handle alone, and a handle no longer valid only fails them.
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return;
        }
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0, SWP_NOSIZE | SWP_NOMOVE);
        SetForegroundWindow(hwnd);
    }
}

/// Gives the keys to `hwnd`, a window of this thread, where it is shown. A hidden window stays as
/// it is, as `activate` leaves it: `SetFocus` would activate it, taking the foreground for a
/// window the user does not see, and the window takes the keys as it is shown and activated, a
/// window made visible at its first frame among them.
pub(super) fn focus(hwnd: HWND) {
    let hwnd = hwnd.0;
    // SAFETY: the calls take the window's handle alone, and a handle no longer valid only fails them.
    unsafe {
        if IsWindowVisible(hwnd) != 0 {
            SetFocus(hwnd);
        }
    }
}
