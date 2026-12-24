//! An app forwards a view it added the keys, the text input and the edit commands of its own
//! system: the framework hears each as it hears the host's own, in the order sent, and the app
//! hears whether the framework handled each key.
//!
//! Its own binary, without the test harness: AppKit's event loop runs on the main thread only. It
//! needs a login session's window server.

#[cfg(target_os = "macos")]
mod support;

#[cfg(target_os = "macos")]
const TEST: &str = "an_added_view_takes_the_keys_and_text_input_the_app_forwards";

/// Long enough for the view to arrive and its input to be served, many times over.
#[cfg(target_os = "macos")]
const GIVE_UP_AFTER: std::time::Duration = std::time::Duration::from_secs(10);

#[cfg(target_os = "macos")]
fn main() {
    use waft_embedder_winit::WinitEmbedder;

    support::fail_after(TEST, GIVE_UP_AFTER, || {
        format!("the forwarded input was not served in {GIVE_UP_AFTER:?}")
    });
    WinitEmbedder::default().run(client::ForwardingClient::new);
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
        ClipboardEvent, CompositionLayer, EditCommand, EmbeddedView, EmbedderClient, Frame,
        KeyData, KeyEventDeviceType, KeyEventType, KeyReply, PlatformRef, PointerReport,
        SystemMouseCursorKind, TextEditingValue, TextInputAction, TextInputClientId, TextInputHost,
        ViewConstraints, ViewFocusDirection, ViewFocusState, ViewHost, ViewId, ViewMetrics,
    };

    use crate::TEST;
    use crate::support;

    /// The logical keys the app forwards: the framework handles the first and leaves the second.
    const HANDLED_KEY: u64 = 0x61;
    const LEFT_KEY: u64 = 0x62;

    /// The text field's connection the app's input method edits, as the framework numbered it.
    const CLIENT: TextInputClientId = TextInputClientId(7);

    /// What the framework heard of the forwarded input, in the order it heard it.
    #[derive(Debug, PartialEq)]
    enum Heard {
        Key(u64),
        EditingValue(TextInputClientId, String),
        Action(TextInputClientId, TextInputAction),
        Closed(TextInputClientId),
        Paste,
        EditCommand(EditCommand),
    }

    /// A host that asks nothing of the system.
    struct SilentHost;

    impl ViewHost for SilentHost {
        fn text_input(&self) -> Option<&dyn TextInputHost> {
            None
        }

        fn activate_system_cursor(&self, _device: i64, _kind: SystemMouseCursorKind) {}

        fn request_focus_change(&self, _state: ViewFocusState, _direction: ViewFocusDirection) {}

        fn system_bars(&self) -> Option<&dyn waft_embedder::SystemBars> {
            None
        }
    }

    /// Adds a view and, once it arrives, forwards it two keys, a text input's edit, action and
    /// closing, a paste and an edit command, all at once.
    pub(crate) struct ForwardingClient {
        platform: PlatformRef,
        /// The added view's layer, which the app holds as long as the view draws into it.
        _layer: Arc<dyn CompositionLayer>,
        /// The added view's handle, which the app holds as long as the view is to live.
        embedded: EmbeddedView,
        added: Option<ViewId>,
        heard: Vec<Heard>,
        /// Whether the framework handled each forwarded key, as the app heard it.
        answers: Rc<RefCell<Vec<bool>>>,
    }

    impl ForwardingClient {
        pub(crate) fn new(platform: PlatformRef) -> ForwardingClient {
            let layer = platform
                .compositor()
                .expect("the macOS host has a compositor")
                .make_layer(false);
            let embedded = platform
                .view_embedder()
                .expect("the macOS host embeds views")
                .add_view(&layer, metrics(), Rc::new(SilentHost), None)
                .expect("the macOS host adds a view on a layer of its compositor's");
            ForwardingClient {
                platform,
                _layer: layer,
                embedded,
                added: None,
                heard: Vec::new(),
                answers: Rc::default(),
            }
        }

        fn forward_input(&self) {
            let embedder = self
                .platform
                .view_embedder()
                .expect("the macOS host embeds views");
            for key in [HANDLED_KEY, LEFT_KEY] {
                let answers = Rc::clone(&self.answers);
                embedder.send_key_data(
                    key_down(key),
                    KeyReply::new(move |handled| answers.borrow_mut().push(handled)),
                );
            }
            let view = &self.embedded;
            view.send_text_input_editing_value(CLIENT, TextEditingValue::new().text("typed"));
            view.send_text_input_action(CLIENT, TextInputAction::Done);
            view.send_text_input_closed(CLIENT);
            view.send_clipboard_event(ClipboardEvent::Paste(Vec::new()));
            view.send_edit_command(EditCommand::SelectAll);
        }

        /// The edit command, sent last, arrived: everything sent before it arrived in order, and
        /// the app heard the framework's answer to each key.
        fn check_everything_heard(&self) {
            let expected = [
                Heard::Key(HANDLED_KEY),
                Heard::Key(LEFT_KEY),
                Heard::EditingValue(CLIENT, "typed".into()),
                Heard::Action(CLIENT, TextInputAction::Done),
                Heard::Closed(CLIENT),
                Heard::Paste,
                Heard::EditCommand(EditCommand::SelectAll),
            ];
            if self.heard != expected {
                support::fail(TEST, &format!("the framework heard {:?}", self.heard));
            }
            if *self.answers.borrow() != [true, false] {
                support::fail(
                    TEST,
                    &format!(
                        "the app heard the keys' answers {:?}",
                        self.answers.borrow()
                    ),
                );
            }
            support::pass(TEST);
        }

        /// Records what the framework heard for the added view, ignoring any other's.
        fn hear_in(&mut self, view: ViewId, heard: Heard) {
            if Some(view) == self.added {
                self.heard.push(heard);
            }
        }
    }

    fn metrics() -> ViewMetrics {
        ViewMetrics {
            physical_size: [200.0, 100.0],
            physical_constraints: ViewConstraints::tight(200.0, 100.0),
            ..ViewMetrics::default()
        }
    }

    fn key_down(logical: u64) -> KeyData {
        KeyData {
            time_stamp: Duration::ZERO,
            event_type: KeyEventType::Down,
            device_type: KeyEventDeviceType::Keyboard,
            physical: logical,
            logical,
            character: None,
            synthesized: false,
        }
    }

    impl EmbedderClient for ForwardingClient {
        fn frame(&mut self, _views: &[ViewId], _frame: Frame) {}

        fn wake(&mut self, _elapsed: Duration) {}

        fn view_added(&mut self, id: ViewId) {
            let view = self.platform.view(id).expect("the platform lists the view");
            if view.request_id() == Some(self.embedded.request_id()) {
                self.added = Some(id);
                self.forward_input();
            }
        }

        fn view_metrics_changed(&mut self, _id: ViewId) {}

        fn view_removed(&mut self, _id: ViewId) {}

        fn pointer_reports(&mut self, _reports: Vec<PointerReport>) {}

        /// Handles the first forwarded key and leaves every other.
        fn key_data(&mut self, data: KeyData) -> bool {
            if [HANDLED_KEY, LEFT_KEY].contains(&data.logical) {
                self.heard.push(Heard::Key(data.logical));
            }
            data.logical == HANDLED_KEY
        }

        fn text_input_editing_value(
            &mut self,
            view: ViewId,
            client: TextInputClientId,
            value: TextEditingValue,
        ) {
            self.hear_in(view, Heard::EditingValue(client, value.text));
        }

        fn text_input_action(
            &mut self,
            view: ViewId,
            client: TextInputClientId,
            action: TextInputAction,
        ) {
            self.hear_in(view, Heard::Action(client, action));
        }

        fn text_input_closed(&mut self, view: ViewId, client: TextInputClientId) {
            self.hear_in(view, Heard::Closed(client));
        }

        fn clipboard_event(&mut self, view: ViewId, event: ClipboardEvent) {
            if matches!(event, ClipboardEvent::Paste(_)) {
                self.hear_in(view, Heard::Paste);
            }
        }

        fn edit_command(&mut self, view: ViewId, command: EditCommand) {
            self.hear_in(view, Heard::EditCommand(command));
            if Some(view) == self.added {
                self.check_everything_heard();
            }
        }

        fn platform_brightness_changed(&mut self) {}
        fn locales_changed(&mut self) {}
    }
}
