//! A trackpad's gestures as Flutter's pan-zoom pointer:
//!
//! - On Android 14+ (API 34+), `AMotionEvent_getClassification` marks touchpad two-finger swipes
//!   (`TWO_FINGER_SWIPE`) and two-finger pinches (`PINCH`, carrying per-sample
//!   `AXIS_GESTURE_PINCH_SCALE_FACTOR`), while marking three-or-more-finger swipes
//!   (`MULTI_FINGER_SWIPE`) as belonging to system UI.
//! - On earlier releases and ChromeOS ARC, a trackpad pan arrives as a mouse press with no button
//!   held (`AndroidTouchProcessor`'s `ongoingPans`).

use std::collections::HashMap;

use waft_embedder::{PointerDeviceKind, PointerReport, ReportedChange};

use crate::pointer::{device_id, tool};

/// How Android classified a motion event (`AMotionEvent_getClassification`, API 33+).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Classification {
    #[default]
    None,
    /// `AMOTION_EVENT_CLASSIFICATION_TWO_FINGER_SWIPE` (3, API 34+).
    TwoFingerSwipe,
    /// `AMOTION_EVENT_CLASSIFICATION_MULTI_FINGER_SWIPE` (4, API 34+): system UI gestures only.
    MultiFingerSwipe,
    /// `AMOTION_EVENT_CLASSIFICATION_PINCH` (5, API 34+), with the combined multiplicative
    /// `AXIS_GESTURE_PINCH_SCALE_FACTOR` across batched historical samples and the current sample.
    Pinch { scale_factor: f64 },
}

/// Active state of an Android 14+ classified touchpad gesture for one input device.
enum Classified {
    /// `CLASSIFICATION_TWO_FINGER_SWIPE`: single synthetic finger dragging from `start`.
    Swipe {
        device: i64,
        pointer_device: i64,
        start: [f64; 2],
        last_report: PointerReport,
    },
    /// `CLASSIFICATION_PINCH`: first synthetic pointer saw `Down`; waiting for the second pointer
    /// `Down` so the cursor midpoint is known.
    PinchStarting { device: i64, first: [f64; 2] },
    /// `CLASSIFICATION_PINCH`: both synthetic pointers are down and `PanZoomStart` has been sent.
    PinchActive {
        device: i64,
        center: [f64; 2],
        scale: f64,
        last_report: PointerReport,
    },
    /// `CLASSIFICATION_PINCH`: `PanZoomEnd` has been sent on the first lifted pointer; draining the
    /// remaining synthetic pointer's `Up` / `Remove`.
    PinchEnding,
}

/// The trackpad gestures under way on one view.
#[derive(Default)]
pub(crate) struct Trackpad {
    /// Legacy pre-API-34 / ChromeOS ARC mouse-without-button pans under way, by device.
    pans: HashMap<i64, [f64; 2]>,
    /// Active Android 14+ classified touchpad gestures, keyed by Android `source_device`.
    classified: HashMap<i32, Classified>,
}

impl Trackpad {
    /// Forgets every ongoing gesture, e.g. when a view loses its window or input queue, returning
    /// closing `PanZoomEnd` reports for any active classified pan/pinch gestures.
    #[cfg(any(target_os = "android", test))]
    pub(crate) fn clear(&mut self) -> Vec<PointerReport> {
        self.pans.clear();
        let mut out = Vec::new();
        for (_, active) in self.classified.drain() {
            push_cancel_end(active, None, &mut out);
        }
        out
    }

    /// Translates the reports from one Android `MotionEvent` (from input device `source_device`)
    /// into framework reports, turning trackpad pans and pinches into `PointerDeviceKind::Trackpad`
    /// pan-zoom streams.
    pub(crate) fn take_event(
        &mut self,
        reports: Vec<PointerReport>,
        from_mouse: bool,
        source_device: i32,
        classification: Classification,
    ) -> Vec<PointerReport> {
        match classification {
            Classification::MultiFingerSwipe => {
                // System UI owns 3+ finger touchpad swipes; never leak synthetic fingers to apps.
                let mut out = Vec::new();
                self.cancel_classified_into(source_device, &mut out, reports.first());
                out
            }
            Classification::Pinch { scale_factor } => {
                self.take_pinch(reports, source_device, scale_factor)
            }
            Classification::TwoFingerSwipe => self.take_swipe(reports, source_device),
            Classification::None => {
                let mut out = Vec::new();
                self.cancel_classified_into(source_device, &mut out, reports.first());
                for report in reports {
                    if let Some(mapped) = self.take_legacy(report, from_mouse) {
                        out.push(mapped);
                    }
                }
                out
            }
        }
    }

    /// Legacy single-report entry kept for unit tests covering the pre-API-34 path.
    #[cfg(test)]
    pub(crate) fn take(
        &mut self,
        report: PointerReport,
        from_mouse: bool,
    ) -> Option<PointerReport> {
        self.take_legacy(report, from_mouse)
    }

    fn take_swipe(
        &mut self,
        reports: Vec<PointerReport>,
        source_device: i32,
    ) -> Vec<PointerReport> {
        let mut out = Vec::new();
        if !matches!(
            self.classified.get(&source_device),
            Some(Classified::Swipe { .. })
        ) {
            self.cancel_classified_into(source_device, &mut out, reports.first());
        }
        let trackpad_device = device_id(source_device, tool::TRACKPAD);
        for report in reports {
            if matches!(report.change, ReportedChange::Down { .. }) {
                self.cancel_classified_into(source_device, &mut out, Some(&report));
                self.classified.insert(
                    source_device,
                    Classified::Swipe {
                        device: trackpad_device,
                        pointer_device: report.device,
                        start: report.position,
                        last_report: report,
                    },
                );
            }
            let Some(Classified::Swipe {
                device,
                pointer_device,
                start,
                last_report,
            }) = self.classified.get_mut(&source_device)
            else {
                continue;
            };
            if report.device != *pointer_device {
                continue;
            }
            *last_report = report;
            let (device, start) = (*device, *start);
            let Some(change) = pan_change(report.change, start, report.position) else {
                continue;
            };
            if change == ReportedChange::PanZoomEnd {
                self.classified.remove(&source_device);
            }
            out.push(PointerReport {
                kind: PointerDeviceKind::Trackpad,
                device,
                position: start,
                change,
                ..report
            });
        }
        out
    }

    fn take_pinch(
        &mut self,
        reports: Vec<PointerReport>,
        source_device: i32,
        scale_factor: f64,
    ) -> Vec<PointerReport> {
        let mut out = Vec::new();
        let Some(&first) = reports.first() else {
            return out;
        };
        if matches!(
            self.classified.get(&source_device),
            Some(Classified::Swipe { .. })
        ) {
            self.cancel_classified_into(source_device, &mut out, Some(&first));
        }
        let trackpad_device = device_id(source_device, tool::TRACKPAD);
        let has_down = reports
            .iter()
            .any(|report| matches!(report.change, ReportedChange::Down { .. }));
        let has_up_or_cancel = reports.iter().any(|report| {
            matches!(
                report.change,
                ReportedChange::Up { .. } | ReportedChange::Cancel { .. }
            )
        });
        let has_move = reports
            .iter()
            .any(|report| matches!(report.change, ReportedChange::Move { .. }));

        if has_down {
            match self.classified.remove(&source_device) {
                None | Some(Classified::PinchEnding) => {
                    self.classified.insert(
                        source_device,
                        Classified::PinchStarting {
                            device: trackpad_device,
                            first: first.position,
                        },
                    );
                }
                Some(Classified::PinchStarting {
                    device,
                    first: first_pos,
                }) => {
                    let center = [
                        (first_pos[0] + first.position[0]) * 0.5,
                        (first_pos[1] + first.position[1]) * 0.5,
                    ];
                    self.classified.insert(
                        source_device,
                        Classified::PinchActive {
                            device,
                            center,
                            scale: 1.0,
                            last_report: first,
                        },
                    );
                    out.push(PointerReport {
                        kind: PointerDeviceKind::Trackpad,
                        device,
                        position: center,
                        change: ReportedChange::PanZoomStart,
                        ..first
                    });
                }
                Some(active @ Classified::PinchActive { .. }) => {
                    self.classified.insert(source_device, active);
                }
                Some(Classified::Swipe { .. }) => {}
            }
            return out;
        }

        if has_up_or_cancel {
            match self.classified.remove(&source_device) {
                Some(Classified::PinchActive { device, center, .. }) => {
                    out.push(PointerReport {
                        kind: PointerDeviceKind::Trackpad,
                        device,
                        position: center,
                        change: ReportedChange::PanZoomEnd,
                        ..first
                    });
                    self.classified
                        .insert(source_device, Classified::PinchEnding);
                }
                Some(
                    Classified::PinchStarting { .. }
                    | Classified::PinchEnding
                    | Classified::Swipe { .. },
                )
                | None => {}
            }
            return out;
        }

        if has_move
            && let Some(Classified::PinchActive {
                device,
                center,
                scale,
                last_report,
            }) = self.classified.get_mut(&source_device)
        {
            *last_report = first;
            if scale_factor.is_finite() && scale_factor > 0.0 {
                *scale *= scale_factor;
            }
            out.push(PointerReport {
                kind: PointerDeviceKind::Trackpad,
                device: *device,
                position: *center,
                change: ReportedChange::PanZoomUpdate {
                    pan: [0.0, 0.0],
                    scale: *scale,
                    rotation: 0.0,
                },
                ..first
            });
        }
        out
    }

    fn cancel_classified_into(
        &mut self,
        source_device: i32,
        out: &mut Vec<PointerReport>,
        template: Option<&PointerReport>,
    ) {
        if let Some(active) = self.classified.remove(&source_device) {
            push_cancel_end(active, template, out);
        }
    }

    fn take_legacy(&mut self, report: PointerReport, from_mouse: bool) -> Option<PointerReport> {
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

/// Emits a closing `PanZoomEnd` if `active` had already started a pan-zoom stream.
fn push_cancel_end(
    active: Classified,
    template: Option<&PointerReport>,
    out: &mut Vec<PointerReport>,
) {
    match active {
        Classified::Swipe {
            device,
            start: position,
            last_report,
            ..
        }
        | Classified::PinchActive {
            device,
            center: position,
            last_report,
            ..
        } => {
            let template = template.copied().unwrap_or(last_report);
            out.push(PointerReport {
                kind: PointerDeviceKind::Trackpad,
                device,
                position,
                change: ReportedChange::PanZoomEnd,
                ..template
            });
        }
        Classified::PinchStarting { .. } | Classified::PinchEnding => {}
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

    fn finger(device: i64, change: ReportedChange, position: [f64; 2]) -> PointerReport {
        PointerReport {
            view_id: ViewId(0),
            time_stamp: Duration::ZERO,
            device,
            kind: PointerDeviceKind::Touch,
            position,
            change,
            contact: Contact::default(),
        }
    }

    const TOUCHPAD: i32 = 7;
    const TOUCHSCREEN: i32 = 3;

    #[test]
    fn classified_two_finger_swipe_becomes_pan_and_suppresses_synthetic_remove() {
        let mut trackpad = Trackpad::default();
        let started = trackpad.take_event(
            vec![finger(1, ReportedChange::Down { buttons: 0 }, START)],
            true,
            TOUCHPAD,
            Classification::TwoFingerSwipe,
        );
        assert_eq!(started.len(), 1);
        assert_eq!(started[0].kind, PointerDeviceKind::Trackpad);
        assert_eq!(started[0].device, device_id(TOUCHPAD, tool::TRACKPAD));
        assert_ne!(started[0].device, device_id(0, tool::FINGER));
        assert_eq!(started[0].change, ReportedChange::PanZoomStart);
        assert_eq!(started[0].position, START);

        let moved = trackpad.take_event(
            vec![finger(
                1,
                ReportedChange::Move { buttons: 0 },
                [120.0, 170.0],
            )],
            true,
            TOUCHPAD,
            Classification::TwoFingerSwipe,
        );
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0].position, START);
        assert_eq!(
            moved[0].change,
            ReportedChange::PanZoomUpdate {
                pan: [20.0, -30.0],
                scale: 1.0,
                rotation: 0.0,
            }
        );

        let ended = trackpad.take_event(
            vec![
                finger(1, ReportedChange::Up { buttons: 0 }, [120.0, 170.0]),
                finger(1, ReportedChange::Remove, [120.0, 170.0]),
            ],
            true,
            TOUCHPAD,
            Classification::TwoFingerSwipe,
        );
        assert_eq!(ended.len(), 1);
        assert_eq!(ended[0].change, ReportedChange::PanZoomEnd);
    }

    #[test]
    fn classified_pinch_accumulates_scale_once_per_move_around_cursor_midpoint() {
        let mut trackpad = Trackpad::default();
        // First synthetic pointer down waits for second pointer to establish cursor midpoint.
        let p0 = trackpad.take_event(
            vec![finger(
                1,
                ReportedChange::Down { buttons: 0 },
                [150.0, 200.0],
            )],
            true,
            TOUCHPAD,
            Classification::Pinch { scale_factor: 1.0 },
        );
        assert!(p0.is_empty());

        let started = trackpad.take_event(
            vec![finger(
                2,
                ReportedChange::Down { buttons: 0 },
                [250.0, 200.0],
            )],
            true,
            TOUCHPAD,
            Classification::Pinch { scale_factor: 1.0 },
        );
        assert_eq!(started.len(), 1);
        assert_eq!(started[0].kind, PointerDeviceKind::Trackpad);
        assert_eq!(started[0].device, device_id(TOUCHPAD, tool::TRACKPAD));
        assert_eq!(started[0].position, [200.0, 200.0]);
        assert_eq!(started[0].change, ReportedChange::PanZoomStart);

        // Two synthetic pointers move together; scale_factor must be multiplied once, not twice.
        let move1 = trackpad.take_event(
            vec![
                finger(1, ReportedChange::Move { buttons: 0 }, [140.0, 200.0]),
                finger(2, ReportedChange::Move { buttons: 0 }, [260.0, 200.0]),
            ],
            true,
            TOUCHPAD,
            Classification::Pinch { scale_factor: 1.2 },
        );
        assert_eq!(move1.len(), 1);
        assert_eq!(move1[0].position, [200.0, 200.0]);
        assert_eq!(
            move1[0].change,
            ReportedChange::PanZoomUpdate {
                pan: [0.0, 0.0],
                scale: 1.2,
                rotation: 0.0,
            }
        );

        let move2 = trackpad.take_event(
            vec![
                finger(1, ReportedChange::Move { buttons: 0 }, [110.0, 200.0]),
                finger(2, ReportedChange::Move { buttons: 0 }, [290.0, 200.0]),
            ],
            true,
            TOUCHPAD,
            Classification::Pinch { scale_factor: 1.5 },
        );
        assert_eq!(move2.len(), 1);
        match move2[0].change {
            ReportedChange::PanZoomUpdate { scale, .. } => {
                assert!((scale - 1.8).abs() < 1e-9, "got {scale}");
            }
            other => panic!("expected PanZoomUpdate, got {other:?}"),
        }

        // First pointer lifts: emits PanZoomEnd once.
        let end1 = trackpad.take_event(
            vec![
                finger(2, ReportedChange::Up { buttons: 0 }, [290.0, 200.0]),
                finger(2, ReportedChange::Remove, [290.0, 200.0]),
            ],
            true,
            TOUCHPAD,
            Classification::Pinch { scale_factor: 1.0 },
        );
        assert_eq!(end1.len(), 1);
        assert_eq!(end1[0].change, ReportedChange::PanZoomEnd);

        // Second pointer lifts: drained without extra PanZoomEnd or synthetic Touch Remove.
        let end2 = trackpad.take_event(
            vec![
                finger(1, ReportedChange::Up { buttons: 0 }, [110.0, 200.0]),
                finger(1, ReportedChange::Remove, [110.0, 200.0]),
            ],
            true,
            TOUCHPAD,
            Classification::Pinch { scale_factor: 1.0 },
        );
        assert!(end2.is_empty());
    }

    #[test]
    fn multi_finger_swipe_does_not_leak_synthetic_touches() {
        let mut trackpad = Trackpad::default();
        let leaked = trackpad.take_event(
            vec![
                finger(1, ReportedChange::Down { buttons: 0 }, [100.0, 100.0]),
                finger(2, ReportedChange::Down { buttons: 0 }, [200.0, 100.0]),
                finger(3, ReportedChange::Down { buttons: 0 }, [300.0, 100.0]),
            ],
            true,
            TOUCHPAD,
            Classification::MultiFingerSwipe,
        );
        assert!(leaked.is_empty());
    }

    #[test]
    fn multi_finger_swipe_ends_an_active_two_finger_swipe() {
        let mut trackpad = Trackpad::default();
        let started = trackpad.take_event(
            vec![finger(1, ReportedChange::Down { buttons: 0 }, START)],
            true,
            TOUCHPAD,
            Classification::TwoFingerSwipe,
        );
        assert_eq!(started.len(), 1);
        assert_eq!(started[0].change, ReportedChange::PanZoomStart);

        let interrupted = trackpad.take_event(
            vec![
                finger(1, ReportedChange::Move { buttons: 0 }, [120.0, 200.0]),
                finger(2, ReportedChange::Move { buttons: 0 }, [220.0, 200.0]),
                finger(3, ReportedChange::Move { buttons: 0 }, [320.0, 200.0]),
            ],
            true,
            TOUCHPAD,
            Classification::MultiFingerSwipe,
        );
        assert_eq!(interrupted.len(), 1);
        assert_eq!(interrupted[0].kind, PointerDeviceKind::Trackpad);
        assert_eq!(interrupted[0].change, ReportedChange::PanZoomEnd);
    }

    #[test]
    fn unrelated_input_device_does_not_cancel_active_classified_gesture() {
        let mut trackpad = Trackpad::default();
        trackpad.take_event(
            vec![finger(1, ReportedChange::Down { buttons: 0 }, START)],
            true,
            TOUCHPAD,
            Classification::TwoFingerSwipe,
        );

        // Concurrent touchscreen event must pass through without cancelling the touchpad swipe.
        let touch = finger(
            device_id(0, tool::FINGER),
            ReportedChange::Down { buttons: 0 },
            [50.0, 50.0],
        );
        let out = trackpad.take_event(vec![touch], false, TOUCHSCREEN, Classification::None);
        assert_eq!(out, vec![touch]);

        let moved = trackpad.take_event(
            vec![finger(
                1,
                ReportedChange::Move { buttons: 0 },
                [130.0, 200.0],
            )],
            true,
            TOUCHPAD,
            Classification::TwoFingerSwipe,
        );
        assert_eq!(moved.len(), 1);
        assert_eq!(
            moved[0].change,
            ReportedChange::PanZoomUpdate {
                pan: [30.0, 0.0],
                scale: 1.0,
                rotation: 0.0,
            }
        );
    }

    #[test]
    fn empty_same_device_event_and_clear_still_emit_pan_zoom_end() {
        let mut trackpad = Trackpad::default();
        trackpad.take_event(
            vec![finger(1, ReportedChange::Down { buttons: 0 }, START)],
            true,
            TOUCHPAD,
            Classification::TwoFingerSwipe,
        );
        let ended = trackpad.take_event(Vec::new(), true, TOUCHPAD, Classification::None);
        assert_eq!(ended.len(), 1);
        assert_eq!(ended[0].kind, PointerDeviceKind::Trackpad);
        assert_eq!(ended[0].change, ReportedChange::PanZoomEnd);

        trackpad.take_event(
            vec![finger(1, ReportedChange::Down { buttons: 0 }, START)],
            true,
            TOUCHPAD,
            Classification::TwoFingerSwipe,
        );
        let cleared = trackpad.clear();
        assert_eq!(cleared.len(), 1);
        assert_eq!(cleared[0].kind, PointerDeviceKind::Trackpad);
        assert_eq!(cleared[0].change, ReportedChange::PanZoomEnd);
        assert!(trackpad.clear().is_empty());
    }

    #[test]
    fn two_trackpad_devices_gesture_independently_and_clear_both() {
        const SECOND_TOUCHPAD: i32 = 12;
        let mut trackpad = Trackpad::default();
        let a_start = trackpad.take_event(
            vec![finger(1, ReportedChange::Down { buttons: 0 }, START)],
            true,
            TOUCHPAD,
            Classification::TwoFingerSwipe,
        );
        let b_start = trackpad.take_event(
            vec![finger(
                1,
                ReportedChange::Down { buttons: 0 },
                [300.0, 400.0],
            )],
            true,
            SECOND_TOUCHPAD,
            Classification::TwoFingerSwipe,
        );
        assert_eq!(a_start.len(), 1);
        assert_eq!(b_start.len(), 1);
        assert_ne!(a_start[0].device, b_start[0].device);

        // Moving on the first trackpad still updates without being cancelled by the second.
        let a_move = trackpad.take_event(
            vec![finger(
                1,
                ReportedChange::Move { buttons: 0 },
                [120.0, 200.0],
            )],
            true,
            TOUCHPAD,
            Classification::TwoFingerSwipe,
        );
        assert_eq!(a_move.len(), 1);
        assert_eq!(
            a_move[0].change,
            ReportedChange::PanZoomUpdate {
                pan: [20.0, 0.0],
                scale: 1.0,
                rotation: 0.0,
            }
        );

        let ended = trackpad.clear();
        assert_eq!(ended.len(), 2);
        assert!(ended.iter().all(|r| r.change == ReportedChange::PanZoomEnd));
    }
}
