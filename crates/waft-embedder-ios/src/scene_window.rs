//! The window around a view on an iPad that has more than one: its window scene, which the user
//! moves, sizes and closes in Stage Manager, in App Exposé and with the window's own controls. On an
//! iPhone, or where the app's `Info.plist` leaves multiple windows off, the view is in nothing the
//! app may manage (`View::window` answers none).
//!
//! What a window is on an iPad, call by call, as Android's task is (`waft-embedder-android`'s
//! `task_window.rs`):
//!
//! - the title is the scene's, which App Exposé and the window menu show (`UIScene.title`); a
//!   window has no icon of its own;
//! - closing destroys the scene's session (`requestSceneSessionDestruction`), and the view goes as
//!   UIKit tells the app the session was discarded, as when the user closes the window;
//! - activating and showing bring the session's scene forward (`requestSceneSessionActivation`),
//!   connecting it again where UIKit had disconnected it, and, for the app's main window while it
//!   has no session, ask for a new scene, which connects as it;
//! - a scene in the background, or disconnected, is not shown, so its window is occluded; UIKit
//!   tells the app of no minimizing, nor of a window maximized or in full screen;
//! - the system places and sizes every window, so the frame is the view's size at the origin, and
//!   moving, sizing, hiding, minimizing, maximizing and dragging do nothing; there are no size
//!   limits.
//!
//! The invariant a later editor will break: the title is the window's, kept here, and given again to
//! each scene that shows the view, since a scene UIKit connects again starts with none.

use std::cell::RefCell;
use std::rc::Weak;
use std::time::Duration;

use objc2::MainThreadMarker;
use objc2_foundation::NSString;
use objc2_ui_kit::UIWindowScene;
use waft_embedder::{
    HostWindow, IconImage, RawWindowHandle, Rect, ScreenId, View, ViewRef, WindowSizeLimits,
};

use crate::scene_sessions;
use crate::view::IosView;

/// A view's window scene, as the app manages it.
pub(crate) struct SceneWindow {
    /// The view the scene shows, which holds this.
    view: Weak<IosView>,
    title: RefCell<String>,
}

impl SceneWindow {
    /// The window of `view`, titled `title`.
    pub(crate) fn new(view: Weak<IosView>, title: String) -> SceneWindow {
        SceneWindow {
            view,
            title: RefCell::new(title),
        }
    }

    /// `scene` shows the view from now on: it takes the window's title.
    pub(crate) fn shown_by(&self, scene: &UIWindowScene) {
        let title = self.title.borrow();
        if !title.is_empty() {
            scene.setTitle(Some(&NSString::from_str(&title)));
        }
    }

    /// The persistent identifier of the session whose scene shows the view.
    fn session(&self) -> Option<String> {
        self.view.upgrade()?.session()
    }
}

/// Every call is the main thread's, where the app's views are.
fn main_thread() -> MainThreadMarker {
    MainThreadMarker::new().expect("a window is reached on the main thread")
}

impl HostWindow for SceneWindow {
    fn view(&self) -> ViewRef {
        self.view
            .upgrade()
            .expect("a window is asked for its view while the view is") as ViewRef
    }

    /// The view's logical size at the origin: the system places every window on an iPad.
    fn frame(&self) -> Rect {
        let Some(view) = self.view.upgrade() else {
            return Rect::from_ltwh(0.0, 0.0, 0.0, 0.0);
        };
        let metrics = view.metrics();
        let [width, height] = metrics.physical_size;
        let ratio = metrics.device_pixel_ratio;
        Rect::from_ltwh(0.0, 0.0, width / ratio, height / ratio)
    }

    fn set_frame(&self, _frame: Rect, _animate: Option<Duration>) {}

    fn set_title(&self, title: &str) {
        *self.title.borrow_mut() = title.to_owned();
        if let Some(scene) = self.view.upgrade().and_then(|view| view.scene()) {
            scene.setTitle(Some(&NSString::from_str(title)));
        }
    }

    fn set_icon(&self, _icon: Option<&IconImage>) {}

    /// Brings the scene forward, as activating it does: a scene is never hidden by the app.
    fn show(&self) {
        self.activate();
    }

    fn hide(&self) {}

    fn activate(&self) {
        let Some(view) = self.view.upgrade() else {
            return;
        };
        match view.session() {
            Some(session) => scene_sessions::activate(main_thread(), &session),
            None => scene_sessions::request_main_window(main_thread()),
        }
    }

    fn is_minimized(&self) -> bool {
        false
    }

    /// Whether the scene is not shown: in the background, or disconnected.
    fn is_occluded(&self) -> bool {
        self.view.upgrade().is_some_and(|view| !view.is_in_sight())
    }

    /// Destroys the scene's session; the view goes as UIKit tells the app it was discarded.
    fn close(&self) {
        if let Some(session) = self.session() {
            scene_sessions::destroy(main_thread(), &session);
        }
    }

    fn size_limits(&self) -> Option<&dyn WindowSizeLimits> {
        None
    }

    fn drag(&self) {}

    fn is_maximized(&self) -> bool {
        false
    }

    fn set_maximized(&self, _maximized: bool) {}

    fn set_minimized(&self, _minimized: bool) {}

    fn is_fullscreen(&self) -> bool {
        false
    }

    fn set_fullscreen(&self, _fullscreen: bool, _screen: Option<ScreenId>) {}

    fn native_handle(&self) -> Option<RawWindowHandle> {
        None
    }
}
