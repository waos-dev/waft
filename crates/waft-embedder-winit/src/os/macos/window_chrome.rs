//! What a window's configuration asks of AppKit beyond winit's attributes: its shadow, its keys
//! offered to the framework before the menu bar, presence on every Space, and the glass or blur
//! behind a see-through window. And a window brought forward and a view focused, within the
//! application, which neither activates.

use objc2_app_kit::{
    NSGlassEffectViewStyle, NSVisualEffectMaterial, NSVisualEffectState, NSWindowCollectionBehavior,
};
use waft_embedder::{MacosTitleBar, TitleBarAction, WindowBackground, WindowConfig};
use winit::event_loop::ActiveEventLoop;
use winit::platform::macos::WindowAttributesMacOS;
use winit::window::{Window, WindowAttributes};

use super::{AppKit, MacosBackdrop, menus, ns_view, ns_window, set_backdrop, title_bar};
use crate::LinuxSettings;
use crate::os::capabilities::WindowChrome;

impl WindowChrome for AppKit {
    /// What winit has an AppKit attribute for: the shadow, and a hidden title bar's view under a
    /// transparent, untitled title bar.
    fn extend_attributes(
        _event_loop: &dyn ActiveEventLoop,
        attributes: WindowAttributes,
        config: &WindowConfig,
        _linux: &LinuxSettings,
    ) -> WindowAttributes {
        let mut macos = WindowAttributesMacOS::default().with_has_shadow(config.shadow);
        if let MacosTitleBar::Hidden { .. } = config.macos.title_bar {
            macos = macos
                .with_fullsize_content_view(true)
                .with_titlebar_transparent(true)
                .with_title_hidden(true);
        }
        attributes.with_platform_attributes(Box::new(macos))
    }

    /// The window's keys going to the framework before the menu bar, presence on every Space, the
    /// blur or glass behind a see-through window, and a hidden title bar's buttons in its band.
    /// System Settings' choice (`title_bar`).
    fn title_bar_double_click_action() -> TitleBarAction {
        title_bar::double_click_action()
    }

    fn configure(window: &dyn Window, config: &WindowConfig) {
        menus::app_window_opened(window);
        if let MacosTitleBar::Hidden { height } = config.macos.title_bar {
            title_bar::put_buttons_in_band(window, height);
        }
        if config.all_desktops {
            join_all_spaces(window);
        }
        if matches!(
            config.background,
            WindowBackground::Blurred | WindowBackground::Glass
        ) {
            set_backdrop(window, Some(&backdrop_of(config.background)));
        }
    }

    /// `orderFront`: the window comes to the front of its level without becoming key, and the
    /// application is not activated, as Electron's `showInactive` orders a window front.
    fn show(window: &dyn Window) {
        if let Some(ns_window) = ns_window(window) {
            ns_window.orderFront(None);
        }
    }

    /// `makeKeyAndOrderFront`: the window becomes key in front, out of the Dock where it is
    /// minimized, and the application is not activated (`MacOs::activate_application`), where
    /// Flutter's `InternalFlutter_Window_Activate` and winit's `focus_window` activate it too.
    fn activate(window: &dyn Window) {
        if let Some(ns_window) = ns_window(window) {
            ns_window.makeKeyAndOrderFront(None);
        }
    }

    /// Flutter's `-[FlutterEngine onFocusChangeRequest:]`: the view becomes the window's first
    /// responder and the window key, with the application neither activated nor reordered.
    fn focus(window: &dyn Window) {
        let (Some(view), Some(ns_window)) = (ns_view(window), ns_window(window)) else {
            return;
        };
        ns_window.makeFirstResponder(Some(&view));
        ns_window.makeKeyWindow();
    }
}

/// Shows the window on every Space, a full-screen app's included, and leaves it in place when
/// Mission Control spreads the windows out.
fn join_all_spaces(window: &dyn Window) {
    let Some(ns_window) = ns_window(window) else {
        return;
    };
    ns_window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
}

/// The backdrop a see-through window's `background` asks for: Liquid Glass where the system has
/// it (macOS 26), else the blur, as a popover's.
fn backdrop_of(background: WindowBackground) -> MacosBackdrop {
    if background == WindowBackground::Glass && MacosBackdrop::has_glass() {
        return MacosBackdrop::Glass {
            style: NSGlassEffectViewStyle::Regular,
            tint: None,
            corner_radius: 0.0,
        };
    }
    MacosBackdrop::VisualEffect {
        material: NSVisualEffectMaterial::Popover,
        state: NSVisualEffectState::Active,
        corner_radius: 0.0,
    }
}
