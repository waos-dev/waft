//! The main loop's input: the mouse, the fingers and pens, the keyboard, typing into a text
//! input, what is dragged over a window, and the cursor the app shows.
//!
//! winit reports every pointer through one set of events, entered, moved, pressed or released and
//! left, naming which pointer it is: the mouse goes to the pointer that is the mouse
//! (`pointer.rs`), a finger or a pen to the contacts (`touch.rs`). A scroll is the mouse's signal
//! when a wheel turns, and a trackpad's fingers pan as Flutter's pan-zoom pointer, with their
//! pinches and rotations (`trackpad.rs`).

use std::time::Instant;

use waft_embedder::{EmbedderClient, Offset, PointerReport, View};
use winit::data_transfer::{DataTransferId, TypedData};
use winit::dpi::PhysicalPosition;
use winit::event::{
    ButtonSource, ElementState, Ime, KeyEvent, Modifiers, MouseScrollDelta, PointerKind,
    PointerSource, ScrollSource, TouchPhase,
};
use winit::event_loop::{ActiveEventLoop, AsyncRequestSerial, DndAction};
use winit::window::WindowId;

use crate::drag_drop::Carried;
use crate::os::System;
use crate::os::capabilities::{NativeMenus, PointerQueries};
use crate::pointer::PointerStamp;
use crate::text_input::Typed;
use crate::touch::Touch;

use super::MainLoop;

impl<C: EmbedderClient> MainLoop<C> {
    /// A pointer came into `window` at `position`: the mouse, or a finger or a pen arriving.
    pub(super) fn on_pointer_entered(
        &mut self,
        window: WindowId,
        position: PhysicalPosition<f64>,
        kind: PointerKind,
    ) {
        let stamp = self.pointer_stamp(window);
        let at = [position.x, position.y];
        let report = match Touch::of(kind) {
            Some(touch) => self.touches.entered(touch, at, stamp),
            None => self.pointer.entered(window, at, stamp),
        };
        self.send_pointer_reports(report);
    }

    /// A pointer left `window`, at `position` where winit says: the mouse, or a finger or a pen
    /// leaving.
    pub(super) fn on_pointer_left(
        &mut self,
        window: WindowId,
        position: Option<PhysicalPosition<f64>>,
        kind: PointerKind,
    ) {
        let stamp = self.pointer_stamp(window);
        let report = match Touch::of(kind) {
            Some(touch) => {
                let at = position.map(|position| [position.x, position.y]);
                self.touches.left(touch, at, stamp)
            }
            None => self.pointer.left(stamp),
        };
        self.send_pointer_reports(report);
    }

    /// A pointer moved in `window` to `position`.
    pub(super) fn on_pointer_moved(
        &mut self,
        window: WindowId,
        position: PhysicalPosition<f64>,
        source: PointerSource,
    ) {
        let stamp = self.pointer_stamp(window);
        let at = [position.x, position.y];
        match Touch::moved_from(&source) {
            Some((touch, contact)) => {
                let report = self.touches.moved(touch, at, contact, stamp);
                self.send_pointer_reports(report);
            }
            None => {
                let reports = self
                    .pointer
                    .moved(window, at, System::pressed_buttons(), stamp);
                self.send_pointer_reports(reports);
            }
        }
    }

    /// A pointer pressed or lifted one of its buttons in `window` at `position`: a mouse's
    /// button, a finger, or a pen's tip.
    pub(super) fn on_pointer_button(
        &mut self,
        window: WindowId,
        state: ElementState,
        position: PhysicalPosition<f64>,
        button: ButtonSource,
    ) {
        let stamp = self.pointer_stamp(window);
        let at = [position.x, position.y];
        let pressed = state == ElementState::Pressed;
        let report = if let Some((touch, contact)) = Touch::pressed_by(&button) {
            if pressed {
                self.touches.pressed(touch, at, contact, stamp)
            } else {
                self.touches.released(touch, at, contact, stamp)
            }
        } else if let ButtonSource::Mouse(button) = button {
            self.pointer.button(button, pressed, at, stamp)
        } else {
            None
        };
        self.send_pointer_reports(report);
    }

    /// A scroll in `window`, by what drives it, as Flutter's macOS embedder takes a scroll event
    /// (`dispatchGestureEvent:`): fingers on a trackpad pan; the system's momentum after they lift
    /// is left out, since the framework makes its own fling, and only marks when a touch stops
    /// that fling; a wheel's turn, or a scroll winit cannot name the source of, is the mouse's
    /// scroll signal.
    pub(super) fn on_mouse_wheel(
        &mut self,
        window: WindowId,
        delta: MouseScrollDelta,
        phase: TouchPhase,
        source: ScrollSource,
    ) {
        let scale = self.scale_of(window);
        let stamp = self.pointer_stamp(window);
        let report = match source {
            ScrollSource::Finger => {
                let at = self.pointer.position();
                self.trackpad.scrolled(phase, delta, scale, at, stamp)
            }
            ScrollSource::Momentum => {
                let at = self.pointer.position();
                self.trackpad
                    .momentum(phase, delta, scale, at, stamp, Instant::now())
            }
            _ => self.pointer.scrolled(delta, scale, stamp),
        };
        self.send_pointer_reports(report);
    }

    /// Fingers came down on the trackpad over `window` at `touched_at`: soon after the system's
    /// momentum, the framework's fling stops.
    pub(super) fn on_trackpad_touched(&mut self, window: WindowId, touched_at: Instant) {
        let stamp = self.pointer_stamp(window);
        let at = self.pointer.position();
        let report = self.trackpad.touched(touched_at, at, stamp);
        self.send_pointer_reports(report);
    }

    /// Fingers pinched on the trackpad over `window`, which scales the pan-zoom.
    pub(super) fn on_pinch(&mut self, window: WindowId, magnification: f64, phase: TouchPhase) {
        let stamp = self.pointer_stamp(window);
        let at = self.pointer.position();
        let report = self.trackpad.pinched(phase, magnification, at, stamp);
        self.send_pointer_reports(report);
    }

    /// Fingers rotated on the trackpad over `window` by `degrees`, which rotates the pan-zoom.
    pub(super) fn on_rotation(&mut self, window: WindowId, degrees: f32, phase: TouchPhase) {
        let stamp = self.pointer_stamp(window);
        let at = self.pointer.position();
        let report = self.trackpad.rotated(phase, degrees, at, stamp);
        self.send_pointer_reports(report);
    }

    /// How many physical pixels `window`'s view has to the logical one; one for a window the
    /// embedder no longer has.
    fn scale_of(&self, window: WindowId) -> f64 {
        self.windows()
            .by_window(window)
            .map(|open| open.view.metrics().device_pixel_ratio)
            .unwrap_or(1.0)
    }

    /// A native menu ran its own event loop and closed: the presses and releases it kept are
    /// sent by what the system says is held down now, and the client is woken.
    pub(super) fn on_menu_closed(&mut self) {
        self.sync_modifiers(None);
        if let Some(window) = self.pointer.window() {
            let stamp = self.pointer_stamp(window);
            let reports = self.pointer.reconciled(System::pressed_buttons(), stamp);
            self.send_pointer_reports(reports);
        }
        self.wake_client();
    }

    /// The view of `window`, if the embedder has it, and the time a pointer event there happens.
    pub(super) fn pointer_stamp(&self, window: WindowId) -> PointerStamp {
        PointerStamp {
            view: self.view_id_of(window),
            time_stamp: self.platform.elapsed(),
        }
    }

    /// Sends what one system event made of the pointers, if anything, in one call, after
    /// synchronizing any modifier key transitions missed while unfocused.
    pub(super) fn send_pointer_reports(
        &mut self,
        reports: impl IntoIterator<Item = PointerReport>,
    ) {
        let reports: Vec<PointerReport> = reports.into_iter().collect();
        if !reports.is_empty() {
            self.sync_modifiers(None);
            self.client.pointer_reports(reports);
        }
    }

    /// Reconciles recorded modifier keys against the OS's authoritative `ModifiersState`
    /// (Flutter's `syncModifiersIfNeeded`).
    pub(super) fn sync_modifiers(&mut self, exclude_physical: Option<u64>) {
        let events = self
            .keyboard
            .sync_modifiers(exclude_physical, self.platform.elapsed());
        self.send_synthesized_keys(events);
    }

    /// Releases every currently pressed key on OS focus loss so no key sticks across
    /// `Cmd+Tab`, `Cmd+Space`, or native dialogs.
    pub(super) fn release_all_keys(&mut self) {
        let released = self.keyboard.release_all(self.platform.elapsed());
        self.send_synthesized_keys(released);
    }

    fn send_synthesized_keys(&mut self, events: Vec<waft_embedder::KeyData>) {
        for data in events {
            let _ = self.client.key_data(data);
        }
    }

    /// The modifier keys held now, which subsequent pointer and key events reconcile against.
    pub(super) fn on_modifiers_changed(&mut self, modifiers: Modifiers) {
        self.keyboard.set_modifiers(modifiers.state());
    }

    pub(super) fn on_keyboard_input(&mut self, id: WindowId, event: &KeyEvent, is_synthetic: bool) {
        self.sync_modifiers(crate::keyboard::Keyboard::physical_usage(event));
        let Some(data) = self
            .keyboard
            .key_data(event, is_synthetic, self.platform.elapsed())
        else {
            return;
        };
        // Flutter's macOS `FlutterKeyboardManager`: the system's menus see a key only after the
        // framework declined it, as a key equivalent it redispatches, and the text input plugin
        // after those. The key's own event is kept for an app that declines it later.
        System::keep_key_event(&data);
        if !self.client.key_data(data)
            && event.state == ElementState::Pressed
            && !System::perform_key_equivalent()
        {
            self.type_into_text_input(id, event);
        }
    }

    /// `FlutterTextInputPlugin.handleKeyEvent` for the view's active text input, if any.
    pub(super) fn type_into_text_input(&mut self, id: WindowId, event: &KeyEvent) {
        let Some(open) = self.windows().by_window(id) else {
            return;
        };
        let view = open.view.id();
        match open.delegate.type_key(event, self.keyboard.modifiers()) {
            Typed::Nothing => {}
            Typed::Edited(client, value) => {
                self.client.text_input_editing_value(view, client, value)
            }
            Typed::Entered {
                client,
                edited,
                action,
            } => {
                if let Some(value) = edited {
                    self.client.text_input_editing_value(view, client, value);
                }
                self.client.text_input_action(view, client, action);
            }
        }
    }

    pub(super) fn on_ime(&mut self, id: WindowId, ime: Ime) {
        let Some(open) = self.windows().by_window(id) else {
            return;
        };
        if let Some((client, value)) = open.delegate.take_ime(&ime) {
            self.client
                .text_input_editing_value(open.view.id(), client, value);
        }
    }

    /// A drag came over `window` at `position`: the app hears it with what it carries, which is
    /// accepted as a copy, or it is refused when it carries nothing the app could read.
    pub(super) fn on_drag_entered(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        window: WindowId,
        drag: DataTransferId,
        position: Option<PhysicalPosition<f64>>,
    ) {
        let Some(view) = self.view_id_of(window) else {
            return;
        };
        let carried = Carried::by(event_loop, drag);
        let report = self
            .drags
            .entered(drag, view, position.map(offset_of), carried);
        let accepted: &[DndAction] = if report.is_some() {
            &[DndAction::Copy]
        } else {
            &[]
        };
        let _ = event_loop.set_valid_dnd_actions(drag, accepted);
        if let Some(report) = report {
            self.client.drag_report(report);
        }
    }

    /// The drag moved to `position` over its window.
    pub(super) fn on_drag_moved(&mut self, drag: DataTransferId, position: PhysicalPosition<f64>) {
        if let Some(report) = self.drags.moved(drag, offset_of(position)) {
            self.client.drag_report(report);
        }
    }

    /// The drag was let go over its window: the app hears it, and what it reads then is fetched
    /// before winit lets the drop's data go.
    pub(super) fn on_drag_dropped(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        drag: DataTransferId,
    ) {
        let client = &mut self.client;
        self.drags.dropped(
            drag,
            |report| client.drag_report(report),
            |form| event_loop.fetch_data_transfer(drag, form),
        );
    }

    /// The drag left its window without dropping.
    pub(super) fn on_drag_left(&mut self, drag: DataTransferId) {
        if let Some(report) = self.drags.left(drag) {
            self.client.drag_report(report);
        }
    }

    /// winit answered the fetch `fetch` of a dropped drag's form with `value`.
    pub(super) fn on_drag_fetched(&mut self, fetch: AsyncRequestSerial, value: &dyn TypedData) {
        self.drags.fetched(fetch, value);
    }
}

/// A position in a window's physical pixels, as the framework takes one.
fn offset_of(position: PhysicalPosition<f64>) -> Offset {
    Offset::new(position.x, position.y)
}
