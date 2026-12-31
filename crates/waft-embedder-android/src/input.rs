//! A `MotionEvent` as the framework takes it: the engine's `AndroidTouchProcessor` walk. As
//! there, a device's add, each press's identifier and the deltas are the converter's
//! (`PointerDataPacketConverter`), which the client runs.

// Querying API 33+ `AMotionEvent_getClassification` via `dlsym` and historical gesture axes
// requires FFI to `libandroid`.
#![allow(unsafe_code)]

use std::sync::OnceLock;
use std::time::Duration;

use ndk::event::{Axis, MotionAction, MotionEvent, Pointer, Source, ToolType};
use waft_embedder::{Contact, PointerDeviceKind, PointerReport, ReportedChange, ViewId};

use crate::pointer::{
    buttons_of, device_id, kind_of_tool, leaves_as_hover_ends, scaled_scroll_delta, tool,
};
use crate::trackpad::Classification;

/// `AMOTION_EVENT_AXIS_GESTURE_PINCH_SCALE_FACTOR` (API 34).
const AXIS_GESTURE_PINCH_SCALE_FACTOR: i32 = 52;
/// `AMOTION_EVENT_CLASSIFICATION_*` (API 34).
const CLASSIFICATION_TWO_FINGER_SWIPE: i32 = 3;
const CLASSIFICATION_MULTI_FINGER_SWIPE: i32 = 4;
const CLASSIFICATION_PINCH: i32 = 5;

/// Android's classification of `event` (`AMotionEvent_getClassification`, API 33+), with the
/// combined pinch scale factor across batched historical samples for `Pinch`.
pub(crate) fn classification_of(event: &MotionEvent) -> Classification {
    type GetClassification = unsafe extern "C" fn(*const ndk_sys::AInputEvent) -> i32;
    static GET_CLASSIFICATION: OnceLock<Option<GetClassification>> = OnceLock::new();
    let get = *GET_CLASSIFICATION.get_or_init(|| {
        // SAFETY: `RTLD_DEFAULT` and a NUL-terminated symbol name in `libandroid`.
        let sym = unsafe {
            libc::dlsym(
                libc::RTLD_DEFAULT,
                c"AMotionEvent_getClassification".as_ptr(),
            )
        };
        if sym.is_null() {
            None
        } else {
            // SAFETY: `AMotionEvent_getClassification` has the exact C signature above on API 33+.
            Some(unsafe { std::mem::transmute::<*mut libc::c_void, GetClassification>(sym) })
        }
    });
    let Some(get) = get else {
        return Classification::None;
    };
    // SAFETY: `event.ptr()` is a valid `AInputEvent` of motion type.
    let raw = unsafe { get(event.ptr().as_ptr()) };
    match raw {
        CLASSIFICATION_TWO_FINGER_SWIPE => Classification::TwoFingerSwipe,
        CLASSIFICATION_MULTI_FINGER_SWIPE => Classification::MultiFingerSwipe,
        CLASSIFICATION_PINCH => Classification::Pinch {
            scale_factor: pinch_scale_factor(event),
        },
        _ => Classification::None,
    }
}

/// Multiplies `AXIS_GESTURE_PINCH_SCALE_FACTOR` across all batched historical samples and the
/// current sample on pointer 0 (where Android reports touchpad pinch scale deltas).
fn pinch_scale_factor(event: &MotionEvent) -> f64 {
    if event.pointer_count() == 0 {
        return 1.0;
    }
    let ptr = event.ptr().as_ptr();
    let mut scale = 1.0_f64;
    // SAFETY: `ptr` is a valid motion event with at least one pointer (`pointer_index = 0`).
    let history = unsafe { ndk_sys::AMotionEvent_getHistorySize(ptr) };
    for index in 0..history {
        // SAFETY: `index < history` and `pointer_index = 0 < pointer_count`.
        let factor = f64::from(unsafe {
            ndk_sys::AMotionEvent_getHistoricalAxisValue(
                ptr,
                AXIS_GESTURE_PINCH_SCALE_FACTOR,
                0,
                index,
            )
        });
        if factor.is_finite() && factor > 0.0 {
            scale *= factor;
        }
    }
    // SAFETY: `pointer_index = 0 < pointer_count`.
    let current = f64::from(unsafe {
        ndk_sys::AMotionEvent_getAxisValue(ptr, AXIS_GESTURE_PINCH_SCALE_FACTOR, 0)
    });
    if current.is_finite() && current > 0.0 {
        scale *= current;
    }
    scale
}

/// Whether `event` is a mouse's, as `MotionEvent.isFromSource(InputDevice.SOURCE_MOUSE)`: a
/// touchpad's and a drawing tablet's are too.
pub(crate) fn is_from_mouse(event: &MotionEvent) -> bool {
    let mouse = i32::from(Source::Mouse);
    i32::from(event.source()) & mouse == mouse
}

/// The reports one motion event makes, in the order the framework takes them, a wheel's notch
/// scrolling by `scroll_factors`.
///
/// A mouse's button pressed or released beside the first or the last arrives as a move with the
/// buttons then held, so `ButtonPress` and `ButtonRelease`, which come with it, make none, as in
/// the engine.
pub(crate) fn reports_of(
    event: &MotionEvent,
    view_id: ViewId,
    scroll_factors: [f64; 2],
) -> Vec<PointerReport> {
    // The NDK reports event times in nanoseconds, on `System.nanoTime`'s scale, where
    // the Java API reports milliseconds. The framework's velocity tracker measures a
    // fling from these, so the unit decides whether a fling happens at all.
    let time_stamp = Duration::from_nanos(event.event_time().max(0) as u64);
    let button_state = event.button_state().0 as i64;
    let buttons = |pointer: &Pointer<'_>| buttons_of(button_state, kind_of(pointer));
    let mut reports = Vec::new();
    match event.action() {
        MotionAction::Down | MotionAction::PointerDown => {
            let pointer = event.pointer_at_index(event.pointer_index());
            let down = ReportedChange::Down {
                buttons: buttons(&pointer),
            };
            reports.push(report(&pointer, view_id, down, time_stamp));
        }
        MotionAction::Up | MotionAction::PointerUp => {
            // An up carries where the other fingers are now, which the engine turns
            // into moves so that position is not lost, and sends before the up.
            let lifted = event.pointer_index();
            for (index, pointer) in event.pointers().enumerate() {
                if index != lifted && kind_of(&pointer) == PointerDeviceKind::Touch {
                    let moved = ReportedChange::Move {
                        buttons: buttons(&pointer),
                    };
                    reports.push(report(&pointer, view_id, moved, time_stamp));
                }
            }
            let pointer = event.pointer_at_index(lifted);
            let up = ReportedChange::Up {
                buttons: buttons(&pointer),
            };
            leave(&mut reports, &pointer, view_id, up, time_stamp);
        }
        MotionAction::Cancel => {
            for pointer in event.pointers() {
                let cancel = ReportedChange::Cancel {
                    buttons: buttons(&pointer),
                };
                leave(&mut reports, &pointer, view_id, cancel, time_stamp);
            }
        }
        MotionAction::Move => {
            for pointer in event.pointers() {
                let moved = ReportedChange::Move {
                    buttons: buttons(&pointer),
                };
                reports.push(report(&pointer, view_id, moved, time_stamp));
            }
        }
        // Android tells a pointer's first hover in the window as its enter alone, where it came in.
        MotionAction::HoverEnter | MotionAction::HoverMove => {
            let pointer = event.pointer_at_index(event.pointer_index());
            let hover = ReportedChange::Hover {
                buttons: buttons(&pointer),
            };
            reports.push(report(&pointer, view_id, hover, time_stamp));
        }
        MotionAction::HoverExit => {
            let pointer = event.pointer_at_index(event.pointer_index());
            if leaves_as_hover_ends(kind_of(&pointer), buttons(&pointer)) {
                reports.push(report(
                    &pointer,
                    view_id,
                    ReportedChange::Remove,
                    time_stamp,
                ));
            }
        }
        MotionAction::Scroll => {
            let pointer = event.pointer_at_index(event.pointer_index());
            let delta = scaled_scroll_delta(
                pointer.axis_value(Axis::Hscroll),
                pointer.axis_value(Axis::Vscroll),
                scroll_factors,
            );
            let scroll = ReportedChange::Scroll { delta };
            reports.push(report(&pointer, view_id, scroll, time_stamp));
        }
        _ => {}
    }
    reports
}

/// A device leaving with `change`, its up or its cancel: a finger is gone from the screen
/// with it, and is removed. A mouse or a stylus stays, since it can hover.
fn leave(
    reports: &mut Vec<PointerReport>,
    pointer: &Pointer<'_>,
    view_id: ViewId,
    change: ReportedChange,
    time_stamp: Duration,
) {
    reports.push(report(pointer, view_id, change, time_stamp));
    if kind_of(pointer) == PointerDeviceKind::Touch {
        reports.push(report(pointer, view_id, ReportedChange::Remove, time_stamp));
    }
}

/// `pointer`'s report of `change`, where it is and how it meets the screen.
fn report(
    pointer: &Pointer<'_>,
    view_id: ViewId,
    change: ReportedChange,
    time_stamp: Duration,
) -> PointerReport {
    PointerReport {
        view_id,
        time_stamp,
        device: device_of(pointer),
        kind: kind_of(pointer),
        position: [f64::from(pointer.x()), f64::from(pointer.y())],
        change,
        contact: contact_of(pointer),
    }
}

/// How `pointer` meets the screen.
fn contact_of(pointer: &Pointer<'_>) -> Contact {
    let stylus = matches!(
        kind_of(pointer),
        PointerDeviceKind::Stylus | PointerDeviceKind::InvertedStylus
    );
    Contact {
        pressure: f64::from(pointer.pressure()),
        pressure_min: 0.0,
        pressure_max: 1.0,
        size: f64::from(pointer.size()),
        radius_major: f64::from(pointer.tool_major()),
        radius_minor: f64::from(pointer.tool_minor()),
        orientation: f64::from(pointer.orientation()),
        // Only a stylus reports how far it is from the screen and how it leans.
        tilt: if stylus {
            f64::from(pointer.axis_value(Axis::Tilt))
        } else {
            0.0
        },
        distance: if stylus {
            f64::from(pointer.axis_value(Axis::Distance))
        } else {
            0.0
        },
        ..Contact::default()
    }
}

fn tool_of(pointer: &Pointer<'_>) -> u32 {
    match pointer.tool_type() {
        ToolType::Finger => tool::FINGER,
        ToolType::Stylus => tool::STYLUS,
        ToolType::Mouse => tool::MOUSE,
        ToolType::Eraser => tool::ERASER,
        // `TOOL_TYPE_UNKNOWN`, and whatever else a device reports.
        _ => 0,
    }
}

fn device_of(pointer: &Pointer<'_>) -> i64 {
    device_id(pointer.pointer_id(), tool_of(pointer))
}

fn kind_of(pointer: &Pointer<'_>) -> PointerDeviceKind {
    kind_of_tool(tool_of(pointer))
}
