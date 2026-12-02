//! The screens on Windows, as Flutter's Windows engine lists its displays: each monitor
//! `EnumDisplayMonitors` gives, its frame and work area from `GetMonitorInfoW` and its scale from
//! `GetDpiForMonitor`. They are known with no window, where winit lists its monitors only through
//! one, so an app can place its first window as it asks for it; and a screen's visible frame is
//! the work area the taskbar leaves, which winit does not know.
//!
//! A screen's place and size are in logical points at its own scale, as winit's monitors are
//! (`screens.rs`), which is how a window on it measures its frame. The invariant a later editor
//! could break: a screen's id is its monitor's `HMONITOR`, the id winit gives the same monitor
//! (`MonitorHandle::native_id`), so the screen listed is the one a window's view names.

use std::mem;
use std::ptr;

use waft_embedder::{Rect, Screen, ScreenId};
use windows_sys::Win32::Foundation::{LPARAM, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW,
    HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows_sys::core::BOOL;

/// The pixels per inch at a scale of 1.
const BASE_DPI: f64 = 96.0;

/// Every monitor, the primary one first.
pub(super) fn screens() -> Vec<Screen> {
    let mut monitors: Vec<(bool, Screen)> = enumerate_monitors()
        .into_iter()
        .filter_map(screen_of)
        .collect();
    monitors.sort_by_key(|(primary, _)| !primary);
    monitors.into_iter().map(|(_, screen)| screen).collect()
}

/// The monitors `EnumDisplayMonitors` gives, in its order.
fn enumerate_monitors() -> Vec<HMONITOR> {
    unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the vector `enumerate_monitors` passes, alive for the whole call.
        let monitors = unsafe { &mut *(data as *mut Vec<HMONITOR>) };
        monitors.push(monitor);
        1
    }
    let mut monitors: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback is called only during the call, with the vector's address it is given.
    unsafe {
        EnumDisplayMonitors(
            ptr::null_mut(),
            ptr::null(),
            Some(add),
            &mut monitors as *mut Vec<HMONITOR> as LPARAM,
        );
    }
    monitors
}

/// `monitor` as a screen, and whether it is the primary one; none where Windows no longer knows
/// it.
fn screen_of(monitor: HMONITOR) -> Option<(bool, Screen)> {
    // SAFETY: a zeroed MONITORINFOEXW is valid, its size set as the call requires.
    let mut info: MONITORINFOEXW = unsafe { mem::zeroed() };
    info.monitorInfo.cbSize = mem::size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: the call writes into the structure whose size it is told.
    let known = unsafe {
        GetMonitorInfoW(
            monitor,
            &mut info as *mut MONITORINFOEXW as *mut MONITORINFO,
        )
    };
    if known == 0 {
        return None;
    }
    let scale = scale_of(monitor);
    let in_points = |rect: RECT| {
        Rect::from_ltwh(
            f64::from(rect.left) / scale,
            f64::from(rect.top) / scale,
            f64::from(rect.right - rect.left) / scale,
            f64::from(rect.bottom - rect.top) / scale,
        )
    };
    let screen = Screen {
        id: ScreenId(monitor as u64),
        name: device_name(&info.szDevice),
        frame: in_points(info.monitorInfo.rcMonitor),
        visible_frame: in_points(info.monitorInfo.rcWork),
        scale,
        refresh_rate: refresh_rate(&info.szDevice),
    };
    Some((info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0, screen))
}

/// `monitor`'s scale, its effective pixels per inch over 96; 1 where Windows does not say.
fn scale_of(monitor: HMONITOR) -> f64 {
    let (mut dpi_x, mut dpi_y) = (0u32, 0u32);
    // SAFETY: the call writes the two numbers it is handed.
    let result = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    if result != 0 || dpi_x == 0 {
        return 1.0;
    }
    f64::from(dpi_x) / BASE_DPI
}

/// The display device's name, `\\.\DISPLAY1`, as winit names the monitor.
fn device_name(device: &[u16]) -> String {
    let end = device
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(device.len());
    String::from_utf16_lossy(&device[..end])
}

/// The refresh rate of the mode the display shows, in hertz; none where Windows gives its
/// hardware's default.
fn refresh_rate(device: &[u16]) -> Option<f64> {
    // SAFETY: a zeroed DEVMODEW is valid, its size set as the call requires.
    let mut mode: DEVMODEW = unsafe { mem::zeroed() };
    mode.dmSize = mem::size_of::<DEVMODEW>() as u16;
    // SAFETY: `device` is the NUL-terminated name Windows gave, and the call writes the mode.
    let found = unsafe { EnumDisplaySettingsW(device.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode) };
    // 0 and 1 stand for the hardware's default rate.
    (found != 0 && mode.dmDisplayFrequency > 1).then(|| f64::from(mode.dmDisplayFrequency))
}
