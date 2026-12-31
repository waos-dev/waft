//! The main loop's views: a view's coming, changing and going, whoever holds it, as Flutter's
//! embedder API has them, `AddView` ([`MainLoop::add_view`]), `SendWindowMetricsEvent`
//! ([`MainLoop::set_view_metrics`]) and `RemoveView` ([`MainLoop::remove_view`]); whether it is in
//! sight, as its holder says ([`MainLoop::set_view_in_sight`]); and the surfaces the system gives
//! the views and takes away.
//!
//! Each does the view's own part in the registry of views (`views.rs`), then what the loop alone
//! can do, since it owns the frame scheduler and the client: the view's frames follow the screen
//! its metrics name and are held while it is out of sight (`frame_scheduler.rs`), and the
//! framework hears of it at once. A view is in sight until its holder says otherwise.
//!
//! A view the app shows in a window it keeps is as much in front, or in sight, as that window, so
//! what the app says of its focus and its sight counts toward the application's lifecycle state
//! (`lifecycle.rs`), as the system's word of this process's own windows does.
//!
//! A window's code is a holder: it turns its window's opening, resizing, moving to another screen
//! and closing into these calls, and its being minimized or occluded into its view's being out of
//! sight (`main_loop/windows.rs`). The app is another, for the views it adds on layers of its own,
//! through each view's handle, which reaches that view alone (`platform.rs`).

use std::rc::Rc;

use waft_embedder::{EmbedderClient, View, ViewFocusEvent, ViewFocusState, ViewId, ViewMetrics};
use winit::event_loop::ActiveEventLoop;

use crate::app_requests::EmbedderRequest;
use crate::os::ViewLayer;
use crate::view::WinitView;

use super::MainLoop;
use super::frames::monitor_of_screen;

impl<C: EmbedderClient> MainLoop<C> {
    /// Serves what the app asks of the views it embeds: what a window's code does for its own
    /// view, for one the app holds; what the window the view's delegate keeps does, as a window's
    /// own changes and close requests are reported; and the input the app sends the view, as the
    /// host's own. A view's handle sends each of its requests before the one that removes the view,
    /// so each reaches a view still added.
    pub(super) fn on_embedder_request(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        request: EmbedderRequest,
    ) {
        match request {
            EmbedderRequest::AddView(view, layer, metrics) => {
                let id = view.id();
                self.add_view(event_loop, view, layer, metrics);
                self.on_added_view_in_sight(id, true);
            }
            EmbedderRequest::SetViewMetrics(view, metrics) => {
                self.set_view_metrics(event_loop, view, metrics);
            }
            EmbedderRequest::SetViewInSight(view, in_sight) => {
                self.set_view_in_sight(view, in_sight);
                self.on_added_view_in_sight(view, in_sight);
            }
            EmbedderRequest::RemoveView(view) => self.remove_view(view),
            EmbedderRequest::WindowChanged(view) => self.client.window_changed(view),
            EmbedderRequest::RequestClose(view) => self.client.view_close_requested(view),
            EmbedderRequest::SendPointerReports(reports) => self.send_pointer_reports(reports),
            EmbedderRequest::SendViewFocusEvent(event) => self.on_embedded_view_focus(event),
            // Keys go to the framework's one keyboard and primary focus; withholding a release
            // from a view that lost focus since the press would leave the key stuck.
            EmbedderRequest::SendKeyData(data, reply) => reply.answer(self.client.key_data(data)),
            EmbedderRequest::SendTextInputEditingValue(view, client, value) => {
                self.client.text_input_editing_value(view, client, value)
            }
            EmbedderRequest::SendTextInputAction(view, client, action) => {
                self.client.text_input_action(view, client, action)
            }
            EmbedderRequest::SendTextInputClosed(view, client) => {
                self.client.text_input_closed(view, client)
            }
            EmbedderRequest::SendClipboardEvent(view, event) => {
                self.client.clipboard_event(view, event)
            }
            EmbedderRequest::SendEditCommand(view, command) => {
                self.client.edit_command(view, command)
            }
        }
    }

    /// The app says a view gained or lost the focus: the framework hears of it, and then of the
    /// lifecycle state it puts the application in, so that an application brought to the front by
    /// its view's focus keeps the focus there rather than restore the one it had.
    fn on_embedded_view_focus(&mut self, event: ViewFocusEvent) {
        self.client.view_focus_changed(event);
        let view = event.view_id;
        let changed = match event.state {
            ViewFocusState::Focused if self.is_in_window_the_app_keeps(view) => {
                self.lifecycle.view_focused(view)
            }
            ViewFocusState::Focused => None,
            ViewFocusState::Unfocused => self.lifecycle.view_unfocused(view),
        };
        self.report_lifecycle_change(changed);
    }

    /// The app says the view `id` it added is in sight or not, which it is as it is added: the
    /// framework hears of the lifecycle state it puts the application in.
    fn on_added_view_in_sight(&mut self, id: ViewId, in_sight: bool) {
        let changed = if in_sight && self.is_in_window_the_app_keeps(id) {
            self.lifecycle.view_shown(id)
        } else {
            self.lifecycle.view_hidden(id)
        };
        self.report_lifecycle_change(changed);
    }

    /// Whether the view `id` is in a window the app keeps itself (`ViewDelegate::window`). Not a
    /// view in one of this process's windows, whose focus and sight the system reports, nor one in
    /// no window, which is somewhere in another's.
    fn is_in_window_the_app_keeps(&self, id: ViewId) -> bool {
        let window = self.views().get(id).and_then(|view| view.window());
        window.is_some_and(|window| !self.windows().has(&window))
    }

    /// Flutter's `AddView`: `view`, which its holder made, draws into `layer` at `metrics` from now
    /// on, on a surface while the system gives the views theirs; its frames follow the screen its
    /// metrics name, and the framework hears of it.
    pub(super) fn add_view(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        view: Rc<WinitView>,
        layer: ViewLayer,
        metrics: ViewMetrics,
    ) {
        self.views().add(Rc::clone(&view), layer, metrics);
        self.follow_screen(event_loop, &view);
        self.client.view_added(view.id());
    }

    /// Flutter's `SendWindowMetricsEvent`: the view `id` takes `metrics`, its frames follow the
    /// screen they name, and the framework hears of them. Answers whether they changed: the same
    /// metrics again are nothing to tell.
    pub(super) fn set_view_metrics(
        &mut self,
        event_loop: &dyn ActiveEventLoop,
        id: ViewId,
        metrics: ViewMetrics,
    ) -> bool {
        let Some(view) = self.views().get(id) else {
            return false;
        };
        if !view.set_metrics(metrics) {
            return false;
        }
        self.follow_screen(event_loop, &view);
        self.client.view_metrics_changed(id);
        true
    }

    /// Flutter's `RemoveView`: the view `id` lets go of its layer and is the app's no more, no
    /// frame is drawn for it again, and the framework hears of it.
    pub(super) fn remove_view(&mut self, id: ViewId) {
        if !self.views().remove(id) {
            return;
        }
        self.frame_scheduler.remove_view(id);
        self.client.view_removed(id);
        let changed = self.lifecycle.view_removed(id);
        self.report_lifecycle_change(changed);
    }

    /// The view `id` is in sight or not, as its holder says: its frames are held while it is not,
    /// and one that comes into sight takes its videos' frames again.
    pub(super) fn set_view_in_sight(&mut self, id: ViewId, in_sight: bool) {
        self.frame_scheduler.set_in_sight(id, in_sight);
        self.request_vsync_if_wanted(id);
    }

    /// The system gives the views surfaces, at launch and each time it gives them back: every view
    /// gets one and draws its last scene on it, since the framework presents only what changed;
    /// and the framework is asked for a frame of each.
    pub(super) fn give_surfaces(&mut self) {
        self.views().give_surfaces();
        for view in self.views().all() {
            view.draw_last_scene();
            self.request_frame(view.id());
        }
    }

    /// The frames of `view` follow the screen its metrics name: they are drawn at that screen's
    /// vsyncs from now on.
    fn follow_screen(&mut self, event_loop: &dyn ActiveEventLoop, view: &WinitView) {
        let monitor = monitor_of_screen(event_loop, view.metrics().screen);
        self.frame_scheduler.set_screen(view.id(), monitor.as_ref());
        self.request_vsync_if_wanted(view.id());
    }
}
