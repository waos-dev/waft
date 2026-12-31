//! A view's delegate that does what a test reads back: it records the cursors shown over its view,
//! the focus requested for it, what its text input was asked, what the framework said of handling
//! Back in it and the bars' styles set over it, and moves nothing.

use std::cell::RefCell;

use waft_embedder::{
    Matrix4, Rect, SelectionRect, Size, SystemBars, SystemBarsBehavior, SystemMouseCursorKind,
    SystemUiOverlayStyle, TextEditingValue, TextInputClientId, TextInputConfiguration,
    TextInputHost, ViewDelegate, ViewFocusDirection, ViewFocusState, WindowRef,
};

/// A view's delegate that records what the view asks of the system, as `flutter_test`'s
/// `TestTextInput` logs the text input channel and its tests log `SystemChannels.mouseCursor`,
/// `SystemChannels.navigation`'s `setFrameworkHandlesBack` and `SystemChannels.platform`'s
/// overlay style.
#[derive(Default)]
pub struct TestViewDelegate {
    cursors: RefCell<Vec<(i64, SystemMouseCursorKind)>>,
    focus_requests: RefCell<Vec<(ViewFocusState, ViewFocusDirection)>>,
    text_input: RecordingTextInput,
    framework_handles_back: RefCell<Vec<bool>>,
    overlay_styles: RefCell<Vec<SystemUiOverlayStyle>>,
    bars_shown: RefCell<Vec<BarsShown>>,
    /// The window the delegate keeps around the view, for a view the app adds.
    window: Option<WindowRef>,
}

impl TestViewDelegate {
    /// A delegate that keeps `window` around its view, or shows the view in `window` beside the
    /// window's own: for a view the app adds
    /// ([`TestView::with_delegate`](crate::TestView::with_delegate)).
    pub fn in_window(window: WindowRef) -> TestViewDelegate {
        TestViewDelegate {
            window: Some(window),
            ..TestViewDelegate::default()
        }
    }

    /// Each cursor shown over the view, with the device it was shown for, oldest first.
    pub fn cursors(&self) -> Vec<(i64, SystemMouseCursorKind)> {
        self.cursors.borrow().clone()
    }

    /// Each focus change requested for the view, oldest first.
    pub fn focus_requests(&self) -> Vec<(ViewFocusState, ViewFocusDirection)> {
        self.focus_requests.borrow().clone()
    }

    /// What the view's text input was asked, oldest first.
    pub fn text_input_calls(&self) -> Vec<TextInputCall> {
        self.text_input.calls.borrow().clone()
    }

    /// Each value the framework said of whether it handles back in the view
    /// (`ViewDelegate::set_framework_handles_back`), oldest first.
    pub fn framework_handles_back(&self) -> Vec<bool> {
        self.framework_handles_back.borrow().clone()
    }

    /// Each style set for the system's bars over the view (`SystemBars::set_overlay_style`), oldest
    /// first.
    pub fn overlay_styles(&self) -> Vec<SystemUiOverlayStyle> {
        self.overlay_styles.borrow().clone()
    }

    /// Each time the system's bars over the view were hidden or shown again
    /// (`SystemBars::hide`, `SystemBars::show`), oldest first.
    pub fn bars_shown(&self) -> Vec<BarsShown> {
        self.bars_shown.borrow().clone()
    }
}

/// Whether the bars over a [`TestViewDelegate`]'s view were hidden, and how, or shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarsShown {
    Hidden(SystemBarsBehavior),
    Shown,
}

impl ViewDelegate for TestViewDelegate {
    fn text_input(&self) -> Option<&dyn TextInputHost> {
        Some(&self.text_input)
    }

    fn activate_system_cursor(&self, device: i64, kind: SystemMouseCursorKind) {
        self.cursors.borrow_mut().push((device, kind));
    }

    fn request_focus_change(&self, state: ViewFocusState, direction: ViewFocusDirection) {
        self.focus_requests.borrow_mut().push((state, direction));
    }

    fn set_framework_handles_back(&self, handles: bool) {
        self.framework_handles_back.borrow_mut().push(handles);
    }

    fn system_bars(&self) -> Option<&dyn SystemBars> {
        Some(self)
    }

    fn window(&self) -> Option<WindowRef> {
        self.window.clone()
    }
}

impl SystemBars for TestViewDelegate {
    fn set_overlay_style(&self, style: &SystemUiOverlayStyle) {
        self.overlay_styles.borrow_mut().push(*style);
    }

    fn hide(&self, behavior: SystemBarsBehavior) {
        self.bars_shown
            .borrow_mut()
            .push(BarsShown::Hidden(behavior));
    }

    fn show(&self) {
        self.bars_shown.borrow_mut().push(BarsShown::Shown);
    }
}

/// What a [`TestViewDelegate`]'s text input was asked.
#[derive(Clone, Debug, PartialEq)]
pub enum TextInputCall {
    SetClient(TextInputClientId, TextInputConfiguration),
    Show,
    UpdateConfig(TextInputConfiguration),
    ClearClient,
    Hide,
    SetEditingState(TextEditingValue),
    SetComposingRect(Rect),
    SetCaretRect(Rect),
    SetClientGeometry(Size, Matrix4),
    SetSelectionRects(Vec<SelectionRect>),
}

/// A text input that records each call, edits nothing itself and provides no commands of its own.
#[derive(Default)]
struct RecordingTextInput {
    calls: RefCell<Vec<TextInputCall>>,
}

impl RecordingTextInput {
    fn record(&self, call: TextInputCall) {
        self.calls.borrow_mut().push(call);
    }
}

impl TextInputHost for RecordingTextInput {
    fn set_client(&self, client: TextInputClientId, configuration: &TextInputConfiguration) {
        self.record(TextInputCall::SetClient(client, configuration.clone()));
    }

    fn show(&self) {
        self.record(TextInputCall::Show);
    }

    fn update_config(&self, configuration: &TextInputConfiguration) {
        self.record(TextInputCall::UpdateConfig(configuration.clone()));
    }

    fn clear_client(&self) {
        self.record(TextInputCall::ClearClient);
    }

    fn hide(&self) {
        self.record(TextInputCall::Hide);
    }

    fn set_editing_state(&self, value: &TextEditingValue) {
        self.record(TextInputCall::SetEditingState(value.clone()));
    }

    fn set_composing_rect(&self, rect: Rect) {
        self.record(TextInputCall::SetComposingRect(rect));
    }

    fn set_caret_rect(&self, rect: Rect) {
        self.record(TextInputCall::SetCaretRect(rect));
    }

    fn set_client_geometry(&self, size: Size, transform: &Matrix4) {
        self.record(TextInputCall::SetClientGeometry(size, *transform));
    }

    fn set_selection_rects(&self, selection_rects: &[SelectionRect]) {
        self.record(TextInputCall::SetSelectionRects(selection_rects.to_vec()));
    }
}
