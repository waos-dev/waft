//! What only macOS offers an app, beyond `Platform`: hearing the system ask the app to show itself
//! again, a window that slides in, hiding and activating the whole app, keeping the app from being throttled
//! while it does work the user is waiting on, the system's blur or glass behind a window's
//! content, a composition layer placed in a `CALayer` the app holds, and a layer the system draws shown as a composition layer's content.
//! Flutter's framework has no API for any of them, so they are this embedder's own, and an app
//! reaches them through [`WinitPlatform::macos`](crate::WinitPlatform::macos).

use std::rc::Rc;
#[cfg(target_os = "macos")]
use std::sync::Arc;
use std::time::Duration;

#[cfg(target_os = "macos")]
use objc2_quartz_core::CALayer;
#[cfg(target_os = "macos")]
use waft_embedder::{CompositionLayer, Placement};
use waft_embedder::{Offset, WindowRef};

#[cfg(target_os = "macos")]
use crate::os;
use crate::os::System;
use crate::os::capabilities::{ApplicationControl, WindowMotion};
#[cfg(target_os = "macos")]
use crate::os::{MacosBackdrop, UserActivity};
use crate::state::EmbedderState;
use crate::system_requests::ReopenHandler;

/// What only macOS offers an app. There on macOS alone, so a call here always does what it says.
pub struct MacOs {
    state: Rc<EmbedderState>,
}

impl MacOs {
    pub(crate) fn new(state: Rc<EmbedderState>) -> MacOs {
        MacOs { state }
    }

    /// What happens when the system asks the app to show itself again: a click on its Dock
    /// icon, or opening it again from the Finder, Spotlight or `open` while it runs. `handler`
    /// gets every reopen, whether or not a window of the app is visible, with where the pointer
    /// was, on the main thread and outside every framework call, so it may post to the app.
    /// Without a visible window AppKit still brings a minimized one back itself. A reopen with no
    /// handler set is dropped, not kept.
    pub fn set_reopen_handler(&self, handler: Option<ReopenHandler>) {
        self.state.handlers().set_reopen(handler);
    }

    /// Shows `window`, as [`HostWindow::show`](waft_embedder::HostWindow::show) does, without the
    /// focus, sliding in to where it is placed from `from` away while it fades in, over
    /// `duration`, as a panel opens from the edge it belongs to. The window keeps its
    /// size, so its surface is not configured again while it moves.
    pub fn show_window_sliding_in(&self, window: &WindowRef, from: Offset, duration: Duration) {
        let Some(open) = self.state.windows().by_view(window.view().id()) else {
            return;
        };
        if !System::show_sliding_in(&*open.window, from, duration) {
            window.show();
        }
    }

    /// Puts `backdrop` behind `window`'s content, in place of the backdrop it had: AppKit's blur
    /// of what lies behind the window, or its Liquid Glass, with AppKit's own options, rounded
    /// to `corner_radius`. It shows where the app paints nothing, so the window's
    /// [`background`](waft_embedder::WindowConfig::background) is `Transparent`, and the app
    /// draws its own tint over it. `None` leaves the window with no backdrop. Main thread.
    #[cfg(target_os = "macos")]
    pub fn set_window_backdrop(&self, window: &WindowRef, backdrop: Option<&MacosBackdrop>) {
        let Some(open) = self.state.windows().by_view(window.view().id()) else {
            return;
        };
        os::set_backdrop(&*open.window, backdrop);
    }

    /// Hides every window of the app and hands the focus back to the app that had it, as the
    /// application menu's Hide does; showing the app again, from its Dock icon or the app
    /// switcher, shows the windows that were visible.
    pub fn hide_application(&self) {
        System::hide_application();
    }

    /// Brings the application forward, its key window with the focus, as macOS lets it:
    /// `NSApplication.activate`, which from macOS 14 is cooperative, honoured where the app in
    /// front yielded its activation to this one, and otherwise as macOS decides. A window's
    /// [`activate`](waft_embedder::HostWindow::activate) brings that window forward within the
    /// application and activates no application, so an app that means to come forward, as a
    /// click on its status item or a later launch asks, calls this too. Main thread.
    pub fn activate_application(&self) {
        System::activate_application();
    }

    /// Tells macOS the app is doing work the user is waiting on, such as compiling or running
    /// another program, until the value is dropped, so App Nap does not throttle it:
    /// `NSProcessInfo.beginActivityWithOptions:reason:` with
    /// `NSActivityUserInitiatedAllowingIdleSystemSleep`, which still lets the system sleep while
    /// idle. `reason` is kept for the system's logs.
    #[cfg(target_os = "macos")]
    pub fn begin_user_activity(&self, reason: &str) -> UserActivity {
        UserActivity::begin(reason)
    }

    /// Places `layer` in `parent`, a `CALayer` the app holds, such as the root of a `CAContext`
    /// another process shows, above `parent`'s sublayers, where `placement` says, as a view's
    /// scene places a layer: its rectangle in the layer's own coordinates, logical pixels for a
    /// layer that fills a view, under transforms that take them to pixels, `scale` of which make
    /// one of `parent`'s points, as a scene's root scales by its device pixel ratio. Call it again when `parent`'s size or scale changes. The app holds `layer` from
    /// then on, so no view or other layer places it, until it goes. A layer no compositor of this
    /// host made, or one a view or another layer holds, shows nothing. Main thread.
    #[cfg(target_os = "macos")]
    pub fn place_layer_in(
        &self,
        parent: &CALayer,
        layer: &Arc<dyn CompositionLayer>,
        placement: &Placement,
        scale: f64,
    ) {
        os::place_layer_in(parent, layer, placement, scale);
    }

    /// Shows `system_layer`, which the system draws into, such as an `AVPlayerLayer` or a
    /// `CALayerHost`, as `layer`'s content, filling it and clipped and scaled with it, in place
    /// of the buffers presented to it, until the next present. The host does not read what the
    /// app's system layer shows, so `layer` answers no current picture meanwhile
    /// (`CompositionLayer::current_picture`). A layer no compositor of this host made shows
    /// nothing. Main thread.
    #[cfg(target_os = "macos")]
    pub fn show_system_layer(&self, layer: &Arc<dyn CompositionLayer>, system_layer: &CALayer) {
        os::show_system_layer(layer, system_layer, None);
    }
}
