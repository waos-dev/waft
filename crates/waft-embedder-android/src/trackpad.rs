//! A trackpad's pans, where the system reports them as a mouse that presses with no button held, as
//! ARC does on a Chromebook, told as Flutter's pan-zoom pointer: the engine's
//! `AndroidTouchProcessor` and its `ongoingPans`.
//!
//! The NDK names a trackpad's gestures itself only from API 33 (`AMotionEvent_getClassification`),
//! past the least the host runs on, so the buttons tell a pan here, as in the engine.

use std::collections::HashMap;

use waft_embedder::{PointerDeviceKind, PointerReport, ReportedChange};

/// The pans under way.
#[derive(Default)]
pub(crate) struct Trackpad {
    /// Where each started, by its device.
    pans: HashMap<i64, [f64; 2]>,
}

impl Trackpad {
    /// Forgets every ongoing pan, e.g. when a view loses its window or input queue.
    #[cfg(target_os = "android")]
    pub(crate) fn clear(&mut self) {
        self.pans.clear();
    }

    /// What the framework takes for `report`, which a mouse's event made if `from_mouse`: itself,
    /// or, from a press with no button until its device lifts, the pan's part of it, which stays
    /// where it started. A pan takes nothing else, such as a hover; a buttoned press or device
    /// removal clears any stale pan whose lift was missed.
    pub(crate) fn take(
        &mut self,
        report: PointerReport,
        from_mouse: bool,
    ) -> Option<PointerReport> {
        if from_mouse && presses_no_button(&report) {
            self.pans.insert(report.device, report.position);
        } else if matches!(
            report.change,
            ReportedChange::Remove | ReportedChange::Down { .. }
        ) {
            self.pans.remove(&report.device);
            return Some(report);
        }
        let Some(&start) = self.pans.get(&report.device) else {
            return Some(report);
        };
        let change = pan_change(report.change, start, report.position)?;
        if change == ReportedChange::PanZoomEnd {
            self.pans.remove(&report.device);
        }
        Some(PointerReport {
            kind: PointerDeviceKind::Trackpad,
            position: start,
            change,
            ..report
        })
    }
}

fn presses_no_button(report: &PointerReport) -> bool {
    report.kind == PointerDeviceKind::Mouse && report.change == ReportedChange::Down { buttons: 0 }
}

/// What `change` is of a pan that started at `start` and is at `position` now.
fn pan_change(
    change: ReportedChange,
    start: [f64; 2],
    position: [f64; 2],
) -> Option<ReportedChange> {
    match change {
        ReportedChange::Down { .. } => Some(ReportedChange::PanZoomStart),
        ReportedChange::Move { .. } => Some(ReportedChange::PanZoomUpdate {
            pan: [position[0] - start[0], position[1] - start[1]],
            scale: 1.0,
            rotation: 0.0,
        }),
        ReportedChange::Up { .. } | ReportedChange::Cancel { .. } => {
            Some(ReportedChange::PanZoomEnd)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use waft_embedder::{Contact, ViewId};

    use super::*;

    const START: [f64; 2] = [100.0, 200.0];

    fn mouse(change: ReportedChange, position: [f64; 2]) -> PointerReport {
        PointerReport {
            view_id: ViewId(0),
            time_stamp: Duration::ZERO,
            device: 3,
            kind: PointerDeviceKind::Mouse,
            position,
            change,
            contact: Contact::default(),
        }
    }

    /// A trackpad with a pan under way from [`START`].
    fn panning() -> Trackpad {
        let mut trackpad = Trackpad::default();
        trackpad.take(mouse(ReportedChange::Down { buttons: 0 }, START), true);
        trackpad
    }

    #[test]
    fn a_mouse_pressing_no_button_starts_a_trackpads_pan() {
        let started = Trackpad::default()
            .take(mouse(ReportedChange::Down { buttons: 0 }, START), true)
            .expect("the pan is told");
        assert_eq!(started.change, ReportedChange::PanZoomStart);
        assert_eq!(started.kind, PointerDeviceKind::Trackpad);
    }

    #[test]
    fn a_pan_moves_by_its_total_and_stays_where_it_started() {
        let moved = panning()
            .take(
                mouse(ReportedChange::Move { buttons: 0 }, [90.0, 260.0]),
                true,
            )
            .expect("the pan is told");
        assert_eq!(moved.position, START);
        assert_eq!(
            moved.change,
            ReportedChange::PanZoomUpdate {
                pan: [-10.0, 60.0],
                scale: 1.0,
                rotation: 0.0,
            }
        );
    }

    #[test]
    fn a_lifted_pan_leaves_the_mouse_its_own_reports() {
        let mut trackpad = panning();
        let ended = trackpad
            .take(mouse(ReportedChange::Up { buttons: 0 }, START), true)
            .expect("the pan's end is told");
        assert_eq!(ended.change, ReportedChange::PanZoomEnd);

        let hover = mouse(ReportedChange::Hover { buttons: 0 }, START);
        assert_eq!(trackpad.take(hover, true), Some(hover));
    }

    #[test]
    fn a_mouse_pressing_a_button_is_a_mouse() {
        let press = mouse(ReportedChange::Down { buttons: 1 }, START);
        assert_eq!(Trackpad::default().take(press, true), Some(press));
    }

    #[test]
    fn another_source_pressing_no_button_is_itself() {
        let press = mouse(ReportedChange::Down { buttons: 0 }, START);
        assert_eq!(Trackpad::default().take(press, false), Some(press));
    }

    #[test]
    fn a_buttoned_press_clears_a_stale_pan() {
        let mut trackpad = panning();
        let press = mouse(ReportedChange::Down { buttons: 1 }, [50.0, 60.0]);
        assert_eq!(trackpad.take(press, true), Some(press));

        let hover = mouse(ReportedChange::Hover { buttons: 0 }, [50.0, 60.0]);
        assert_eq!(trackpad.take(hover, true), Some(hover));
    }

    #[test]
    fn a_remove_clears_a_stale_pan() {
        let mut trackpad = panning();
        let removed = mouse(ReportedChange::Remove, START);
        assert_eq!(trackpad.take(removed, true), Some(removed));

        let hover = mouse(ReportedChange::Hover { buttons: 0 }, START);
        assert_eq!(trackpad.take(hover, true), Some(hover));
    }
}
