//! An app adds a view whose constraints are loose, as a view sized to its content has: the delegate
//! the app gave the view hears the size of a frame of a new size as that frame is presented, and
//! only once, so the app can size what shows the view to it.
//!
//! Its own binary, without the test harness: AppKit's event loop runs on the main thread only. It
//! needs a login session's window server.

// A picture's display list nests auto-trait obligations past the default depth.
#![recursion_limit = "256"]

#[cfg(target_os = "macos")]
mod support;

#[cfg(target_os = "macos")]
const TEST: &str = "an_added_view_tells_its_host_the_size_of_its_frames";

/// Long enough for both frames, many times over.
#[cfg(target_os = "macos")]
const GIVE_UP_AFTER: std::time::Duration = std::time::Duration::from_secs(10);

#[cfg(target_os = "macos")]
fn main() {
    use waft_embedder_winit::WinitEmbedder;

    support::fail_after(TEST, GIVE_UP_AFTER, || {
        format!("the frames were not presented within {GIVE_UP_AFTER:?}")
    });
    WinitEmbedder::default().run(client::SizingClient::new);
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
mod client {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::time::Duration;

    use waft_embedder::{
        Canvas, CompositionLayer, EmbeddedViewHandle, EmbedderClient, Frame, KeyData, Offset,
        Paint, PlatformRef, PointerReport, Rect, RequestId, Scene, SceneBuilder, Size,
        SystemMouseCursorKind, TextInputHost, ViewConstraints, ViewDelegate, ViewFocusDirection,
        ViewFocusState, ViewId, ViewMetrics,
    };

    use crate::TEST;
    use crate::support;

    /// The added view's size as the app adds it, and the most it may take, in physical pixels.
    const SIZE: [f64; 2] = [200.0, 100.0];
    const LARGEST: [f64; 2] = [400.0, 300.0];
    /// The size the view's content lays it out at, which its frames come at.
    const CONTENT: Size = Size::new(120.0, 80.0);

    /// The sizes the added view's delegate heard.
    #[derive(Default)]
    struct SizeRecordingDelegate {
        sizes: RefCell<Vec<Size>>,
    }

    impl ViewDelegate for SizeRecordingDelegate {
        fn text_input(&self) -> Option<&dyn TextInputHost> {
            None
        }

        fn activate_system_cursor(&self, _device: i64, _kind: SystemMouseCursorKind) {}

        fn request_focus_change(&self, _state: ViewFocusState, _direction: ViewFocusDirection) {}

        fn system_bars(&self) -> Option<&dyn waft_embedder::SystemBars> {
            None
        }

        fn view_size_changed(&self, size: Size) {
            self.sizes.borrow_mut().push(size);
        }
    }

    /// Adds a view with loose constraints, and presents two frames of its content's size into it.
    pub(crate) struct SizingClient {
        platform: PlatformRef,
        /// The added view's layer, which the app holds as long as the view draws into it.
        _layer: Arc<dyn CompositionLayer>,
        /// The added view's handle, which the app holds as long as the view is to live.
        _embedded: EmbeddedViewHandle,
        delegate: Rc<SizeRecordingDelegate>,
        request: RequestId,
        added: Option<ViewId>,
        presented: u32,
    }

    impl SizingClient {
        pub(crate) fn new(platform: PlatformRef) -> SizingClient {
            let layer = platform
                .compositor()
                .expect("the macOS host has a compositor")
                .make_layer(false);
            let delegate = Rc::new(SizeRecordingDelegate::default());
            let embedded = platform
                .view_embedder()
                .expect("the macOS host embeds views")
                .add_view(
                    &layer,
                    loose_metrics(&platform),
                    Rc::clone(&delegate) as Rc<dyn ViewDelegate>,
                    None,
                )
                .expect("the macOS host adds a view on a layer of its compositor's");
            let request = embedded.request_id();
            SizingClient {
                platform,
                _layer: layer,
                _embedded: embedded,
                delegate,
                request,
                added: None,
                presented: 0,
            }
        }

        /// Presents a frame of the content's size: the delegate hears that size with the first, and
        /// nothing with the second, whose size is the view's already.
        fn present_a_frame(&mut self, view: ViewId) {
            self.platform
                .view(view)
                .expect("the added view")
                .present(a_square(), CONTENT);
            self.presented += 1;
            if *self.delegate.sizes.borrow() != [CONTENT] {
                support::fail(
                    TEST,
                    &format!(
                        "after frame {} of {CONTENT:?} the delegate heard {:?}",
                        self.presented,
                        self.delegate.sizes.borrow()
                    ),
                );
            }
            if self.presented < 2 {
                self.platform.request_frame(view);
                return;
            }
            support::pass(TEST);
        }
    }

    /// The added view's metrics: `SIZE` until a frame says otherwise, within constraints that
    /// leave its size to its content up to `LARGEST`, on the main screen, whose refreshes its
    /// frames follow.
    fn loose_metrics(platform: &PlatformRef) -> ViewMetrics {
        let main_screen = platform
            .screens()
            .and_then(|screens| screens.screens().first().map(|screen| screen.id));
        ViewMetrics {
            physical_size: SIZE,
            physical_constraints: ViewConstraints::new(0.0, LARGEST[0], 0.0, LARGEST[1]),
            screen: main_screen,
            ..ViewMetrics::default()
        }
    }

    /// A scene with a square in it.
    fn a_square() -> Arc<Scene> {
        let mut canvas = Canvas::new();
        canvas.draw_rect(Rect::from_ltwh(20.0, 20.0, 60.0, 60.0), &Paint::default());
        let mut scene = SceneBuilder::new();
        scene.add_picture(Offset::ZERO, &Arc::new(canvas.build()), false, false);
        Arc::new(scene.build())
    }

    impl EmbedderClient for SizingClient {
        fn frame(&mut self, views: &[ViewId], _frame: Frame) {
            if let Some(added) = self.added.filter(|added| views.contains(added)) {
                self.present_a_frame(added);
            }
        }

        fn wake(&mut self, _elapsed: Duration) {}

        fn view_added(&mut self, id: ViewId) {
            let view = self.platform.view(id).expect("the platform lists the view");
            if view.request_id() == Some(self.request) {
                self.added = Some(id);
                self.platform.request_frame(id);
            }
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
