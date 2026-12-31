//! Flutter counterpart: dart:ui `FlutterView`. The host owns the native
//! window; this stable handle exposes its identity and current configuration.

use crate::{
    ClipboardEvent, EditCommand, KeyData, KeyReply, Matrix4, Rect, ScreenId, SelectionRect, Size,
    SystemMouseCursorKind, SystemUiOverlayStyle, TextEditingValue, TextInputAction,
    TextInputClientId, TextInputConfiguration, ViewRef,
};

/// Opaque id for one [`View`] (`FlutterView.viewId`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ViewId(pub u64);

/// An event for the engine to communicate view focus changes to the app.
/// Flutter counterpart: `ViewFocusEvent` in `dart:ui/platform_dispatcher.dart`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ViewFocusEvent {
    /// The ID of the view that experienced a focus change.
    pub view_id: ViewId,
    /// The state focus changed to.
    pub state: ViewFocusState,
    /// The direction focus changed to.
    pub direction: ViewFocusDirection,
}

/// Represents the focus state of a given view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ViewFocusState {
    /// The view does not have platform focus.
    Unfocused,
    /// The view has platform focus.
    Focused,
}

/// Represents the direction in which focus transitioned across views.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum ViewFocusDirection {
    /// The transition did not have a direction, such as a programmatic request or focus loss.
    Undefined,
    /// The transition was forward, typically from pressing Tab.
    Forward,
    /// The transition was backward, typically from pressing Shift+Tab.
    Backward,
}

/// Physical padding on each side of a view (`dart:ui` `ViewPadding`).
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ViewPadding {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl ViewPadding {
    /// A view padding that has zeros for each edge.
    pub const ZERO: ViewPadding = ViewPadding {
        left: 0.0,
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
    };
}

/// The strip along a view's top that the system's window buttons sit in, as Windows's
/// `AppWindowTitleBar` reports it (`Height`, `LeftInset`, `RightInset`) and the web's window
/// controls overlay its title bar area. The view's padding already keeps content below it; a title
/// bar that draws in the strip keeps its items clear of the insets.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct TitleBarArea {
    /// How far the strip reaches down from the view's top.
    pub height: f64,
    /// How much of the strip the system keeps from its left end: its buttons where they are on
    /// that side, else as much as the window's rounded corner takes.
    pub left_inset: f64,
    /// How much of the strip the system keeps from its right end, as `left_inset` is kept.
    pub right_inset: f64,
}

/// Immutable layout constraints for a view (`dart:ui` `ViewConstraints`).
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ViewConstraints {
    pub min_width: f64,
    pub max_width: f64,
    pub min_height: f64,
    pub max_height: f64,
}

impl ViewConstraints {
    pub const fn new(
        min_width: f64,
        max_width: f64,
        min_height: f64,
        max_height: f64,
    ) -> ViewConstraints {
        ViewConstraints {
            min_width,
            max_width,
            min_height,
            max_height,
        }
    }

    /// Constraints respected only by the given size.
    pub const fn tight(width: f64, height: f64) -> ViewConstraints {
        ViewConstraints {
            min_width: width,
            max_width: width,
            min_height: height,
            max_height: height,
        }
    }
}

impl Default for ViewConstraints {
    fn default() -> ViewConstraints {
        ViewConstraints {
            min_width: 0.0,
            max_width: f64::INFINITY,
            min_height: 0.0,
            max_height: f64::INFINITY,
        }
    }
}

/// Per-view geometry the host reports (`_ViewConfiguration` fields we use).
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ViewMetrics {
    pub physical_size: [f64; 2],
    pub physical_constraints: ViewConstraints,
    pub device_pixel_ratio: f64,
    pub padding: ViewPadding,
    pub view_padding: ViewPadding,
    pub view_insets: ViewPadding,
    /// The physical pixels on each side of the view that it can draw into but where the system
    /// takes input gestures for its navigation, as a swipe in from an edge goes back:
    /// `_ViewConfiguration.systemGestureInsets`, which `FlutterView.systemGestureInsets` reads.
    pub system_gesture_insets: ViewPadding,
    /// The screen the view is on, one of `Platform::screens`: `_ViewConfiguration.displayId`,
    /// which `FlutterView.display` looks up. `None` while it is on none the host can name, as a
    /// view without a window is.
    pub screen: Option<ScreenId>,
    /// The strip the system's window buttons sit in over the view, in physical pixels, which
    /// `view_padding.top` already covers; `None` while no buttons are over the view, as in full
    /// screen and on a phone. dart:ui has no counterpart.
    pub title_bar_area: Option<TitleBarArea>,
}

impl Default for ViewMetrics {
    fn default() -> ViewMetrics {
        ViewMetrics {
            physical_size: [0.0, 0.0],
            physical_constraints: ViewConstraints::tight(0.0, 0.0),
            device_pixel_ratio: 1.0,
            padding: ViewPadding::ZERO,
            view_padding: ViewPadding::ZERO,
            view_insets: ViewPadding::ZERO,
            system_gesture_insets: ViewPadding::ZERO,
            screen: None,
            title_bar_area: None,
        }
    }
}

/// A `null` field indicates that the platform or view does not have a preference
/// and the fallback constants should be used instead.
///
/// Flutter counterpart: `GestureSettings` (`dart:ui` `window.dart`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GestureSettings {
    /// The number of physical pixels a pointer is allowed to drift before it is
    /// considered an intentional movement.
    ///
    /// If `None`, the framework's default touch slop configuration should be used
    /// instead.
    pub physical_touch_slop: Option<f64>,

    /// The number of physical pixels that the first and second tap of a double tap
    /// can drift apart to still be recognized as a double tap.
    ///
    /// If `None`, the framework's default double tap slop configuration should be used
    /// instead.
    pub physical_double_tap_slop: Option<f64>,
}

impl GestureSettings {
    /// Create a new [`GestureSettings`] object from an existing value, overwriting
    /// all of the provided fields.
    pub fn copy_with(
        self,
        physical_touch_slop: Option<f64>,
        physical_double_tap_slop: Option<f64>,
    ) -> GestureSettings {
        GestureSettings {
            physical_touch_slop: physical_touch_slop.or(self.physical_touch_slop),
            physical_double_tap_slop: physical_double_tap_slop.or(self.physical_double_tap_slop),
        }
    }
}

/// A stable handle to one host-provided view.
///
/// [`present`](View::present) is Flutter `FlutterView.render`. The host owns
/// the surface; the framework builds a [`crate::Scene`] and hands it over. It is [`Any`], so
/// whoever made a view of its own type, a test among them, finds it again among the platform's.
///
/// [`Any`]: std::any::Any
pub trait View: std::any::Any {
    fn id(&self) -> ViewId;
    fn metrics(&self) -> ViewMetrics;

    /// Flutter `FlutterView.gestureSettings`.
    fn gesture_settings(&self) -> GestureSettings {
        GestureSettings::default()
    }

    /// Renders and presents one scene, the frame's layer tree, shared so the host may keep it: to
    /// present it again when the window is seen again, and to tell a scene equal to the last from
    /// one worth drawing. Physical pixels; the presenter applies no extra scaling.
    /// [`slices`](crate::slices) makes of it the picture a host draws and the composition layers a
    /// host with a compositor places in the same native transaction; a host without one draws the
    /// picture alone.
    ///
    /// `size` is the size the view laid itself out at, in physical pixels, within its
    /// [`physical_constraints`](ViewMetrics::physical_constraints): Flutter's
    /// `FlutterView.render(scene, size:)`. Where the constraints are tight it is the size they
    /// give; where they are loose it is the size of the view's content, which the host shows the
    /// frame at and tells the view's delegate of ([`ViewDelegate::view_size_changed`]).
    fn present(&self, scene: std::sync::Arc<crate::Scene>, size: Size);

    /// What the view asks of the system: its input methods, its cursor and its focus.
    fn delegate(&self) -> &dyn ViewDelegate;

    /// What whoever gave or asked for this view attached to it, such as which screen to show:
    /// what the app asked for it with ([`crate::Platform::request_view`]), or what an embedder
    /// said, as Flutter web's `initialData` does. `None` for a view with none.
    fn initial_data(&self) -> Option<String> {
        None
    }

    /// The request this view arrived for ([`crate::Platform::request_view`],
    /// [`ViewEmbedder::add_view`]); `None` for a view the platform gave the app unasked.
    fn request_id(&self) -> Option<crate::RequestId> {
        None
    }

    /// The window this view is in, where the platform lets the app manage it, as `NSView.window`
    /// answers: every window on a desktop, whether the app asked for it or the platform gave it,
    /// such as WaOS's window around a program's view, every activity's task on Android, and every
    /// window scene on an iPad that has more than one, and the window a view the app added is in
    /// where its delegate keeps one around it ([`ViewDelegate::window`]). `None` for a view in
    /// nothing the app may manage: an iPhone's screen, a web page's element, a host app's view.
    /// Closing a view is its window's: a view with none is not the app's to close, and its way out
    /// is to quit.
    fn window(&self) -> Option<crate::WindowRef> {
        None
    }
}

/// What one view asks of the system, answered by whoever shows the view: a window's view gets its
/// window's, and a view the app adds the one the app gives it ([`ViewEmbedder::add_view`]).
/// Chromium's `RenderWidgetHostView` and Android's `SurfaceControlViewHost` are this piece; where
/// Flutter's embedders take the same requests on the platform as a whole, through
/// `SystemChannels.textInput`, `SystemChannels.mouseCursor`, `SystemChannels.platform` and
/// `PlatformDispatcher.requestViewFocusChange`, here each view's own delegate takes them.
pub trait ViewDelegate {
    /// The input methods that edit text in this view; none where it takes no text.
    fn text_input(&self) -> Option<&dyn TextInputHost>;

    /// Shows a system cursor for a pointing device over this view: Flutter's
    /// `activateSystemCursor` message on `SystemChannels.mouseCursor`. A delegate with one cursor
    /// for every view shows it wherever the pointer is.
    fn activate_system_cursor(&self, device: i64, kind: SystemMouseCursorKind);

    /// Flutter's `PlatformDispatcher.requestViewFocusChange` for this view: asks the system to move
    /// the input focus to it, or away from it. A delegate whose system has no focus to move ignores
    /// it. The view's window is not brought forward:
    /// [`HostWindow::activate`](crate::HostWindow::activate) does that.
    fn request_focus_change(&self, state: ViewFocusState, direction: ViewFocusDirection);

    /// Informs the delegate of whether or not the framework will handle back events in this view
    /// (Flutter `SystemNavigator.setFrameworkHandlesBack`): whether a navigator in the view has a
    /// route to pop. A delegate that hears Back only while the view said it handles it follows it,
    /// as Android's predictive back does, or one whose view cannot answer a press on the spot.
    ///
    /// The default drops it: a delegate whose host asks the app on the spot, through
    /// [`EmbedderClient::pop_route`](crate::EmbedderClient::pop_route), has the answer then and
    /// needs no notice in advance.
    fn set_framework_handles_back(&self, handles: bool) {
        let _ = handles;
    }

    /// The system's bars over this view, the status bar and on Android the navigation bar; `None`
    /// where the system draws none over it, as over a desktop's window.
    fn system_bars(&self) -> Option<&dyn SystemBars>;

    /// The view's frames are `size` physical pixels large from now on, a size other than the
    /// view had: the size it laid itself out at within loose constraints
    /// ([`ViewMetrics::physical_constraints`]), which is its content's. Heard with the first frame
    /// of that size, before that frame shows, so whatever shows the view can take the size with
    /// the picture: Flutter's Windows embedder tells a view's sizing delegate so
    /// (`FlutterWindowsViewSizingDelegate::DidUpdateViewSize`), and Chromium a widget's delegate in
    /// auto-resize mode (`RenderWidgetHostDelegate::ResizeDueToAutoResize`).
    ///
    /// The default drops it, for a delegate that gives its view tight constraints, whose frames are
    /// the size it gave.
    fn view_size_changed(&self, size: Size) {
        let _ = size;
    }

    /// The window the view is in, for a view whose delegate keeps one around it, as an app that
    /// shows another's view in a window of its own does: the view answers it as its
    /// [`View::window`], and the app reports the window's changes and its user's asking to close it
    /// through the view's handle ([`EmbeddedViewHandle::window_changed`],
    /// [`EmbeddedViewHandle::request_close`]).
    ///
    /// The window is one of the app's, wherever the system keeps it: while its view has the focus
    /// the app is active, and while its view is in sight the app is visible, as with a window the
    /// platform keeps. A view shown in one of the app's other windows answers that window, so that
    /// the window's edit commands reach a field in the view.
    ///
    /// The view keeps its delegate, so a delegate must not keep a window that keeps the view's
    /// [`EmbeddedViewHandle`]: the handle would never drop, and the view never be removed. Such a
    /// delegate holds its window weakly.
    ///
    /// Not yet for a window the platform does not keep: popup menus, file dialogs over the window,
    /// and drag and drop. The app does without them there, or shows its own.
    ///
    /// The default is none, for a delegate that shows the view in nothing the app may manage.
    fn window(&self) -> Option<crate::WindowRef> {
        None
    }

    /// Offers a key-down that the view claimed when it came and left unhandled since back to the
    /// system that delivered it, such as its menu bar (`MenuBar::perform_key_equivalent`) or a
    /// remote host's own menu bar: Chromium's `RedispatchKeyEvent`.
    ///
    /// The default drops it, for a delegate whose system has no menu bar or key-equivalent
    /// redispatch.
    fn redispatch_key(&self, key: &crate::KeyData) {
        let _ = key;
    }
}

/// The bars the system draws over a view, the status bar and on Android the navigation bar, which
/// Flutter's `SystemChrome` speaks to for the app as a whole: each window carries its own bars, so
/// here they are the view's, as Flutter's Android embedding applies them to its one activity's
/// window.
pub trait SystemBars {
    /// Styles the bars (Flutter `SystemChrome.setSystemUIOverlayStyle`).
    fn set_overlay_style(&self, style: &SystemUiOverlayStyle);

    /// Hides the bars until [`show`](Self::show); what a swipe from a screen's edge does meanwhile
    /// is `behavior`'s. Flutter's `SystemUiMode.immersive` is `hide(ShowBarsBySwipe)`,
    /// `immersiveSticky` is `hide(ShowTransientBarsBySwipe)`.
    fn hide(&self, behavior: SystemBarsBehavior);

    /// Shows the bars again, drawn over the view: how a view starts. Flutter's
    /// `SystemUiMode.edgeToEdge`.
    fn show(&self);
}

/// What a swipe from a screen's edge does while the bars are hidden: Android's
/// `WindowInsetsController.setSystemBarsBehavior`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SystemBarsBehavior {
    /// The swipe brings the bars back, and they stay; the system acts on it as usual. Android's
    /// `BEHAVIOR_SHOW_BARS_BY_SWIPE`.
    ShowBarsBySwipe,
    /// The swipe shows the bars for a moment, over the view, which keeps the touch; a second swipe
    /// acts. Android's `BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE`, iOS's deferred edge gestures. For
    /// a game, where a stray swipe must not leave it.
    ShowTransientBarsBySwipe,
}

/// The host side of Flutter's text input connection for one view: the calls Flutter's framework
/// sends its engine on the `flutter/textinput` channel, one method each.
///
/// A client is one text field's connection: [`set_client`](Self::set_client) starts a new one,
/// which a host whose input method keeps state by the field it edits, as UIKit does, gives a field
/// of its own; [`update_config`](Self::update_config) changes the current one's configuration.
pub trait TextInputHost {
    /// Flutter `TextInput.setClient`: a new client, `client`, configured with `configuration`,
    /// has the connection from now on. Each edit, action and closing the host reports for it
    /// carries `client` (`EmbedderClient::text_input_editing_value` and the like), so the
    /// framework drops those meant for a client it has since replaced. The keyboard shows only at
    /// [`show`](Self::show).
    fn set_client(&self, client: TextInputClientId, configuration: &TextInputConfiguration);

    /// Flutter `TextInput.show`: the input method shows for the current client.
    fn show(&self);

    /// Flutter `TextInput.updateConfig`: the current client's configuration changed.
    fn update_config(&self, configuration: &TextInputConfiguration);

    /// Flutter `TextInput.clearClient`: the current client gave the connection up. The keyboard
    /// stays until [`hide`](Self::hide), so a field taking the connection next keeps it up.
    fn clear_client(&self);

    /// Flutter `TextInput.hide`: the input method goes.
    fn hide(&self);

    /// Flutter `TextInputConnection.setEditingState`.
    fn set_editing_state(&self, value: &TextEditingValue);

    /// Flutter `TextInput.setComposingRect`.
    fn set_composing_rect(&self, rect: Rect);

    /// Flutter `TextInput.setCaretRect`.
    fn set_caret_rect(&self, rect: Rect);

    /// Flutter `TextInput.setEditableSizeAndTransform`.
    fn set_client_geometry(&self, size: Size, transform: &Matrix4);

    /// Flutter `TextInput.setSelectionRects`: the bounds of each grapheme of the field's text in
    /// sight, in the field's coordinates, which [`set_client_geometry`](Self::set_client_geometry)
    /// takes to the view's. Flutter's framework sends them on iOS alone, while stylus handwriting is
    /// enabled, for the system's text input to place its caret, its candidates and its menus.
    ///
    /// The default drops them, for a host whose input methods take no geometry beyond the caret.
    fn set_selection_rects(&self, selection_rects: &[SelectionRect]) {
        let _ = selection_rects;
    }

    /// Whether this text input turns editing keys into edits before the framework sees
    /// them: backspace and delete, caret movement, the line and document ends.
    ///
    /// Flutter has no such question because each of its embedders is written for one host:
    /// its macOS and iOS embedders do interpret those keys, and its text field bindings for
    /// those platforms step aside so a key is not acted on twice.
    ///
    /// Defaults to false, which is what a host built on a windowing library that reports
    /// plain key presses should answer, whichever platform it runs on. A host that hands the
    /// framework the operating system's own editing commands answers true, and the field
    /// then leaves those keys to it.
    fn handles_editing_keys(&self) -> bool {
        false
    }

    /// Whether the host sends the view Edit's commands as events through a command of its own,
    /// which the user's ⌘C, ⌘X and ⌘V reach once the framework leaves them unhandled: macOS's Edit
    /// menu, or the host's of a program that runs inside another app. A text field then leaves
    /// those keys unhandled and acts on the `clipboard_event` the command sends, as Flutter's text
    /// fields on the web leave them to the browser.
    ///
    /// Defaults to false: a host whose system has no such command, or whose app may have set a
    /// menu bar without Edit's commands, keeps them in the field.
    fn provides_edit_commands(&self) -> bool {
        false
    }
}

/// What the app uses to embed views of its own, as Flutter's embedder does: adding one on a layer
/// it makes and places ([`Platform::view_embedder`](crate::Platform::view_embedder)), which answers
/// the view's handle ([`EmbeddedViewHandle`]). Everything the app does with the view afterwards,
/// its input included, goes through that handle.
pub trait ViewEmbedder {
    /// Flutter's `AddView`, for the app: asks for a view that draws into `layer`, which the app
    /// made with the platform's [`compositor`](crate::Platform::compositor), opaque or not, and
    /// places itself, at `metrics`, asking what it asks of the system of `delegate`. Constraints in
    /// `metrics` that are not tight leave the view's size to its content, within them, and
    /// `delegate` hears it with each frame of a new size ([`ViewDelegate::view_size_changed`]). The
    /// view arrives as a window's does, through `EmbedderClient::view_added`, carrying the handle's
    /// request id ([`View::request_id`]) and `initial_data` ([`View::initial_data`]), which says
    /// what it is for, as a window's does (`Platform::request_view`); it is in sight until the app
    /// says otherwise ([`EmbeddedViewHandle::set_in_sight`]), its frames follow the screen its
    /// metrics name, and it is removed when the handle is dropped. Refused at once, with
    /// [`ViewError::Unsupported`](crate::ViewError::Unsupported), where the host cannot draw a
    /// view into `layer`.
    fn add_view(
        &self,
        layer: &std::sync::Arc<dyn crate::CompositionLayer>,
        metrics: ViewMetrics,
        delegate: std::rc::Rc<dyn ViewDelegate>,
        initial_data: Option<String>,
    ) -> Result<EmbeddedViewHandle, crate::ViewError>;
}

/// A view the app added on a layer of its own ([`ViewEmbedder::add_view`]): the app gives it its
/// metrics and says whether it is in sight, as only the app knows where it placed the layer, and
/// sends it the input it takes for it, all heard in the order sent. The view lives as long as this
/// handle: dropping it removes the view, as Flutter's embedder API removes one with `RemoveView`
/// and Android's `SurfaceControlViewHost` with `release`.
pub struct EmbeddedViewHandle {
    request_id: crate::RequestId,
    view: ViewRef,
    backend: Box<dyn EmbeddedViewBackend>,
}

impl EmbeddedViewHandle {
    /// The handle a host answers for a view the app added: the request the view arrives for, the
    /// view, and the host's side of it, which the handle's calls reach.
    pub fn new(
        request_id: crate::RequestId,
        view: ViewRef,
        backend: Box<dyn EmbeddedViewBackend>,
    ) -> EmbeddedViewHandle {
        EmbeddedViewHandle {
            request_id,
            view,
            backend,
        }
    }

    /// The request the view arrives for, as its [`View::request_id`], through
    /// `EmbedderClient::view_added`.
    pub fn request_id(&self) -> crate::RequestId {
        self.request_id
    }

    /// The view, at once: what the window the app's delegate keeps around it answers as its
    /// [`HostWindow::view`](crate::HostWindow::view). The framework hears of it later, through
    /// `EmbedderClient::view_added`.
    pub fn view(&self) -> ViewRef {
        std::rc::Rc::clone(&self.view)
    }

    /// Flutter's `SendWindowMetricsEvent`: the view takes `metrics`, which the framework hears of
    /// through `EmbedderClient::view_metrics_changed`.
    pub fn set_metrics(&self, metrics: ViewMetrics) {
        self.backend.set_metrics(metrics);
    }

    /// Whether the view is in sight, as only the app knows where it placed the view's layer: its
    /// frames are held while it is not, as a window's are while the window is minimized or
    /// occluded.
    pub fn set_in_sight(&self, in_sight: bool) {
        self.backend.set_in_sight(in_sight);
    }

    /// The window of the view's delegate ([`ViewDelegate::window`]) was minimized or restored,
    /// became occluded or shown, went full screen or left it, or moved, and already answers how it
    /// is now: the framework hears of it through `EmbedderClient::window_changed`, as of a window
    /// the platform keeps. A resize is the view's new metrics alone
    /// ([`set_metrics`](Self::set_metrics)).
    pub fn window_changed(&self) {
        self.backend.window_changed();
    }

    /// The user asked to close the window of the view's delegate ([`ViewDelegate::window`]),
    /// through its close button or the system's Close command: the framework hears of it through
    /// `EmbedderClient::view_close_requested`, and closes the window or keeps it open, as a window
    /// the platform keeps.
    pub fn request_close(&self) {
        self.backend.request_close();
    }

    /// Flutter's `SendPointerEvent`, for the app: what pointing devices did over this view, which
    /// the framework hears as it hears the host's own reports (`EmbedderClient::pointer_reports`),
    /// through the one converter that numbers every pointer. Each report is sent for this view,
    /// whatever [`view_id`](crate::PointerReport::view_id) it came with.
    ///
    /// Each device of a forwarded stream (its mouse, trackpad and pen, and each touch from landing
    /// to lifting) takes a device number no other stream uses, a random 64-bit one for now, since
    /// the converter keeps one state per device number, a forwarding app's own host numbers its
    /// devices as this one does, 0, 1, 2 upward, and two streams with no order between them would
    /// mix their devices' states in one (native-surfaces decision 36).
    pub fn send_pointer_reports(&self, mut reports: Vec<crate::PointerReport>) {
        let view_id = self.view.id();
        for report in &mut reports {
            report.view_id = view_id;
        }
        self.backend.send_pointer_reports(reports);
    }

    /// Flutter's `SendViewFocusEvent`, for the app: this view gained or lost the focus, which the
    /// framework hears as it hears the host's own changes (`EmbedderClient::view_focus_changed`),
    /// so that the keys sent afterwards go where the framework's focus is.
    pub fn send_focus_event(&self, state: ViewFocusState, direction: ViewFocusDirection) {
        self.backend.send_focus_event(state, direction);
    }

    /// Flutter's `SendKeyEvent`, for the app: a key event the app took for this view, which the
    /// framework hears as it hears the host's own (`EmbedderClient::key_data`). `reply` hears
    /// whether the framework handled it, as Flutter's `FlutterKeyEventCallback` does, once the
    /// framework has: a key it left goes on to what the app's own system does with keys, its menus
    /// or its input method.
    ///
    /// The framework has one keyboard for all its views and gives a key to its focus, whichever
    /// view that is in: say that this view has the focus first
    /// ([`send_focus_event`](Self::send_focus_event)). Send the release of every key whose press
    /// was sent, even once the view lost the focus: until then the framework holds the key pressed.
    pub fn send_key_data(&self, data: KeyData, reply: KeyReply) {
        self.backend.send_key_data(data, reply);
    }

    /// Flutter's `TextInputClient.updateEditingValue`, for the app: the text field connected as
    /// `client` through the view's text input, which the app gave ([`ViewDelegate::text_input`]),
    /// takes `value`, as one the host's own input method edited
    /// (`EmbedderClient::text_input_editing_value`). A `client` that is not this view's is
    /// dropped, as in the two calls after this one.
    pub fn send_text_input_editing_value(
        &self,
        client: TextInputClientId,
        value: TextEditingValue,
    ) {
        self.backend.send_text_input_editing_value(client, value);
    }

    /// Flutter's `TextInputClient.performAction`, for the app: the user chose `action` in the
    /// input method of the view's text input, for `client` (`EmbedderClient::text_input_action`).
    pub fn send_text_input_action(&self, client: TextInputClientId, action: TextInputAction) {
        self.backend.send_text_input_action(client, action);
    }

    /// Flutter's `TextInputClient.connectionClosed`, for the app: the input method of the view's
    /// text input closed `client`'s connection (`EmbedderClient::text_input_closed`).
    pub fn send_text_input_closed(&self, client: TextInputClientId) {
        self.backend.send_text_input_closed(client);
    }

    /// The user copied, cut or pasted in the view through the app's own command, as through the
    /// host's Edit menu (`EmbedderClient::clipboard_event`): for a view whose text input
    /// [`provides_edit_commands`](TextInputHost::provides_edit_commands).
    pub fn send_clipboard_event(&self, event: ClipboardEvent) {
        self.backend.send_clipboard_event(event);
    }

    /// The user chose an edit command for the view through the app's own command, as through the
    /// host's Edit menu (`EmbedderClient::edit_command`): for a view whose text input
    /// [`provides_edit_commands`](TextInputHost::provides_edit_commands).
    pub fn send_edit_command(&self, command: EditCommand) {
        self.backend.send_edit_command(command);
    }
}

impl Drop for EmbeddedViewHandle {
    /// Flutter's `RemoveView`: the view lets go of its layer, and the framework hears of it
    /// through `EmbedderClient::view_removed`.
    fn drop(&mut self) {
        self.backend.remove();
    }
}

impl std::fmt::Debug for EmbeddedViewHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EmbeddedViewHandle")
            .field("request_id", &self.request_id)
            .finish_non_exhaustive()
    }
}

/// The host's side of a view the app added, which its [`EmbeddedViewHandle`]'s calls reach. A host
/// implements it for the views it embeds, as it implements [`HostWindow`](crate::HostWindow) for
/// its windows.
pub trait EmbeddedViewBackend {
    /// The view takes `metrics` ([`EmbeddedViewHandle::set_metrics`]).
    fn set_metrics(&self, metrics: ViewMetrics);

    /// The view is in sight or not ([`EmbeddedViewHandle::set_in_sight`]).
    fn set_in_sight(&self, in_sight: bool);

    /// The window of the view's delegate changed ([`EmbeddedViewHandle::window_changed`]).
    fn window_changed(&self);

    /// The user asked to close the window of the view's delegate
    /// ([`EmbeddedViewHandle::request_close`]).
    fn request_close(&self);

    /// Pointing devices did `reports` over the view, whose id each report carries
    /// ([`EmbeddedViewHandle::send_pointer_reports`]).
    fn send_pointer_reports(&self, reports: Vec<crate::PointerReport>);

    /// The view gained or lost the focus ([`EmbeddedViewHandle::send_focus_event`]).
    fn send_focus_event(&self, state: ViewFocusState, direction: ViewFocusDirection);

    /// The app took a key event for the view ([`EmbeddedViewHandle::send_key_data`]). It reaches
    /// the client whether or not the view has the focus, so that no key stays pressed.
    fn send_key_data(&self, data: KeyData, reply: KeyReply);

    /// The view's text field connected as `client` takes `value`
    /// ([`EmbeddedViewHandle::send_text_input_editing_value`]).
    fn send_text_input_editing_value(&self, client: TextInputClientId, value: TextEditingValue);

    /// The user chose `action` for the view's text field connected as `client`
    /// ([`EmbeddedViewHandle::send_text_input_action`]).
    fn send_text_input_action(&self, client: TextInputClientId, action: TextInputAction);

    /// The input method closed `client`'s connection
    /// ([`EmbeddedViewHandle::send_text_input_closed`]).
    fn send_text_input_closed(&self, client: TextInputClientId);

    /// The user copied, cut or pasted in the view ([`EmbeddedViewHandle::send_clipboard_event`]).
    fn send_clipboard_event(&self, event: ClipboardEvent);

    /// The user chose an edit command for the view ([`EmbeddedViewHandle::send_edit_command`]).
    fn send_edit_command(&self, command: EditCommand);

    /// The view is removed, as its handle is dropped.
    fn remove(&self);
}
