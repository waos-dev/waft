//! An app adds a view in a window of its own, as WaOS shows an app's view in a window it keeps:
//! the view answers that window as its own, and the window the view, the framework hears the
//! window's changes and its user's asking to close it, which the app reports through the view's
//! handle, for the view, and the view, once the window closes, is in no window, though the
//! framework still holds it.
//!
//! Its own binary, without the test harness: AppKit's event loop runs on the main thread only. It
//! needs a login session's window server.

#[cfg(target_os = "macos")]
mod support;

#[cfg(target_os = "macos")]
const TEST: &str = "an_added_view_is_in_the_window_its_host_keeps";

/// Long enough for every step, many times over.
#[cfg(target_os = "macos")]
const GIVE_UP_AFTER: std::time::Duration = std::time::Duration::from_secs(10);

#[cfg(target_os = "macos")]
fn main() {
    use waft_embedder_winit::WinitEmbedder;

    support::fail_after(TEST, GIVE_UP_AFTER, || {
        format!("the steps did not end in {GIVE_UP_AFTER:?}")
    });
    WinitEmbedder::default().run(client::WindowKeepingClient::new);
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod client {
    use std::rc::Rc;
    use std::time::Duration;

    use waft_embedder::{
        EmbedderClient, Frame, HostWindow, KeyData, PlatformRef, PointerReport, ViewId, ViewRef,
        WindowRef,
    };

    use crate::TEST;
    use crate::support::{self, KeptWindow};

    /// Where the steps are.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Step {
        /// Waiting for the view the window is around.
        Adding,
        /// The app reported that the window changed.
        Changing,
        /// The app reported that the window's user asked to close it.
        Closing,
        /// The app closed the window.
        Removing,
    }

    /// Keeps a window around a view it adds, and reports the window's change and close request.
    pub(crate) struct WindowKeepingClient {
        platform: PlatformRef,
        window: Rc<KeptWindow>,
        /// The added view, which the app holds past its removal, as the framework may.
        added: ViewRef,
        step: Step,
    }

    impl WindowKeepingClient {
        pub(crate) fn new(platform: PlatformRef) -> WindowKeepingClient {
            let window = KeptWindow::open(&platform);
            WindowKeepingClient {
                platform,
                added: window.view(),
                window,
                step: Step::Adding,
            }
        }

        fn advance(&mut self, from: Step, to: Step) {
            if self.step != from {
                support::fail(TEST, &format!("{to:?} came while {:?}", self.step));
            }
            self.step = to;
        }
    }

    impl EmbedderClient for WindowKeepingClient {
        fn frame(&mut self, _views: &[ViewId], _frame: Frame) {}

        fn wake(&mut self, _elapsed: Duration) {}

        /// The added view arrived: it is the one its window answers, and answers the window.
        fn view_added(&mut self, id: ViewId) {
            self.advance(Step::Adding, Step::Changing);
            let arrived = self.platform.view(id).expect("the added view");
            if !Rc::ptr_eq(&arrived, &self.window.view()) {
                support::fail(TEST, "the window does not answer the view that arrived");
            }
            let window: WindowRef = self.window.clone();
            if !arrived
                .window()
                .is_some_and(|its| Rc::ptr_eq(&its, &window))
            {
                support::fail(TEST, "the added view does not answer its delegate's window");
            }
            self.window.report_changed();
        }

        fn window_changed(&mut self, view: ViewId) {
            assert_eq!(view, self.added.id());
            self.advance(Step::Changing, Step::Closing);
            self.window.request_close();
        }

        fn view_close_requested(&mut self, view: ViewId) {
            assert_eq!(view, self.added.id());
            self.advance(Step::Closing, Step::Removing);
            self.window.close();
        }

        fn view_metrics_changed(&mut self, _id: ViewId) {}

        fn view_removed(&mut self, _id: ViewId) {
            if self.step != Step::Removing {
                support::fail(TEST, "the view was removed before its window closed");
            }
            if self.added.window().is_some() {
                support::fail(TEST, "the removed view still answers its delegate's window");
            }
            support::pass(TEST);
        }

        fn pointer_reports(&mut self, _reports: Vec<PointerReport>) {}

        fn key_data(&mut self, _data: KeyData) -> bool {
            false
        }
        fn platform_brightness_changed(&mut self) {}
        fn locales_changed(&mut self) {}
    }
}
