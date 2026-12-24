//! An app adds a view in a window of its own and says the view has the focus, as while the user
//! types in a window of the app's another process shows: the application is resumed, though this
//! process has no window in front, or any at all.
//!
//! Its own binary, without the test harness: AppKit's event loop runs on the main thread only. It
//! needs a login session's window server.

#[cfg(target_os = "macos")]
mod support;

#[cfg(target_os = "macos")]
const TEST: &str = "an_added_view_with_the_focus_has_the_app_resumed";

/// Long enough for every step, many times over.
#[cfg(target_os = "macos")]
const GIVE_UP_AFTER: std::time::Duration = std::time::Duration::from_secs(10);

#[cfg(target_os = "macos")]
fn main() {
    use waft_embedder_winit::WinitEmbedder;

    support::fail_after(TEST, GIVE_UP_AFTER, || {
        format!("the steps did not end in {GIVE_UP_AFTER:?}")
    });
    WinitEmbedder::default().run(client::FocusingClient::new);
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod client {
    use std::rc::Rc;
    use std::time::Duration;

    use waft_embedder::{
        AppLifecycleState, EmbedderClient, Frame, KeyData, PlatformRef, PointerReport,
        ViewFocusDirection, ViewFocusEvent, ViewFocusState, ViewId,
    };

    use crate::TEST;
    use crate::support::{self, KeptWindow};

    /// Keeps a window around a view it adds, gives the view the focus, and, once the framework
    /// heard everything sent before the window's change, looks at the lifecycle state it heard.
    pub(crate) struct FocusingClient {
        platform: PlatformRef,
        window: Rc<KeptWindow>,
        heard: Option<AppLifecycleState>,
    }

    impl FocusingClient {
        pub(crate) fn new(platform: PlatformRef) -> FocusingClient {
            let window = KeptWindow::open(&platform);
            FocusingClient {
                platform,
                window,
                heard: None,
            }
        }
    }

    impl EmbedderClient for FocusingClient {
        fn frame(&mut self, _views: &[ViewId], _frame: Frame) {}

        fn wake(&mut self, _elapsed: Duration) {}

        fn view_added(&mut self, id: ViewId) {
            self.platform
                .view_embedder()
                .expect("the macOS host embeds views")
                .send_view_focus_event(ViewFocusEvent {
                    view_id: id,
                    state: ViewFocusState::Focused,
                    direction: ViewFocusDirection::Undefined,
                });
            self.window.report_changed();
        }

        fn app_lifecycle_state_changed(&mut self, state: AppLifecycleState) {
            self.heard = Some(state);
        }

        fn window_changed(&mut self, _view: ViewId) {
            if self.heard != Some(AppLifecycleState::Resumed) {
                support::fail(TEST, &format!("the framework heard {:?}", self.heard));
            }
            support::pass(TEST);
        }

        fn view_metrics_changed(&mut self, _id: ViewId) {}
        fn view_removed(&mut self, _id: ViewId) {}
        fn pointer_reports(&mut self, _reports: Vec<PointerReport>) {}

        fn key_data(&mut self, _data: KeyData) -> bool {
            false
        }
        fn platform_brightness_changed(&mut self) {}
        fn locales_changed(&mut self) {}
    }
}
