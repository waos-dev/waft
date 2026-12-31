//! A view's text input: Waft's text input view (`rs.waft.WaftTextInput`, which waft-cli builds
//! into the app and `WaftActivity` adds beside `NativeActivity`'s content view), which the system's
//! keyboards edit a field's text through, by the `InputConnection` it answers. The framework drives
//! it through `TextInputHost`, as Flutter's drives its Android `TextInputPlugin`; the field's
//! configuration is told to the keyboard as `editor_info` maps it.
//!
//! The field's text, selection and composing region live in that view, on Android's main thread,
//! where a keyboard calls and must be answered at once. This thread never reads or edits them:
//! what the framework asks (a field to start, its value, a stop) is handed to the view, which
//! carries it out on the main thread, and what the keyboard did comes back from the main thread
//! as [`TextInputEvent`]s, set down and woken for, which the loop hands the framework ([`take`]).
//! A later editor must keep both halves so: the main thread never calls the framework, and the
//! editing value has one owner. Where the field, its caret and its composing text are goes the
//! first way alone (`cursor_anchor`), and the view tells it to a keyboard that asks.
//!
//! Each activity has a text input view of its own, and the native methods are the process's: so
//! each field the view starts is given the number of its connection, the client the framework
//! gave it (`TextInputHost::set_client`), which the view hands back with everything it tells of the
//! field, as Flutter's Android `TextInputPlugin` sends its input target's client id with each
//! message; the framework drops what was meant for a client it has since replaced. Flutter has no
//! counterpart for the rest, since its engine has one activity at a time: what the keyboards did is
//! one queue for the app, in the order they did it, each event naming its client, and it wakes the
//! app's one loop. A later editor must not key anything here by "the" activity.
//!
//! A key the host leaves unhandled reaches the view while a field takes text, which types it in;
//! a key the keyboard takes never reaches the host. Under an activity that is not Waft's there is
//! no such view, and no text input.

// JNI hands the native methods raw arguments, and registering them takes their functions as raw
// pointers; that is the `unsafe` here.
#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};

use jni::errors::LogErrorAndDefault;
use jni::objects::{JFloatArray, JObject, JValue};
use jni::sys::jint;
use jni::{Env, EnvUnowned, NativeMethod, jni_sig, jni_str};
use waft_embedder::{
    Matrix4, Rect, Size, TextEditingValue, TextInputAction, TextInputClientId,
    TextInputConfiguration, TextInputHost, TextRange, TextSelection,
};

use crate::activity::AttachedActivity;
use crate::application::Application;
use crate::cursor_anchor::FieldGeometry;
use crate::editor_info::{self, EditorInfo};
use crate::file_dialogs::string;
use crate::log::warn_to_log;
use crate::loop_waker::wake_app_loop;

/// Waft's text input view, which declares the native methods registered here.
const TEXT_INPUT_VIEW: &str = "rs.waft.WaftTextInput";

/// What the keyboards did since the loop last looked, in the order they did it, each to the field
/// of the client it names.
static TYPED: LazyLock<Mutex<Vec<(TextInputClientId, TextInputEvent)>>> =
    LazyLock::new(Mutex::default);

/// Something a keyboard did to the field that takes text.
pub(crate) enum TextInputEvent {
    /// The field's value as the keyboard left it.
    Edited(TextEditingValue),
    /// The user pressed the field's action key.
    Action(TextInputAction),
}

/// What the keyboards did since the last call, and to which client's field.
pub(crate) fn take() -> Vec<(TextInputClientId, TextInputEvent)> {
    std::mem::take(&mut *locked(&TYPED))
}

/// A view's text input, through the text input view of the activity attached to the view.
pub(crate) struct AndroidTextInput {
    activity: AttachedActivity,
    /// The current client and its configuration, from `set_client` to `clear_client`, which `show`
    /// shows the keyboard for again.
    current: RefCell<Option<(TextInputClientId, TextInputConfiguration)>>,
    /// Where the framework last placed the field, its caret and its composing text, told again to
    /// each activity attached, as the framework tells a change alone.
    geometry: Cell<FieldGeometry>,
    /// Physical pixels per logical pixel of the view.
    device_pixel_ratio: Cell<f64>,
}

impl AndroidTextInput {
    /// The text input of a view whose activity is `activity`, where the package has Waft's text
    /// input view: none without, as under the bare `NativeActivity`, whose own view takes no text.
    pub(crate) fn new(
        application: &Application,
        activity: AttachedActivity,
    ) -> Option<AndroidTextInput> {
        the_keyboard_is_heard(application).then_some(AndroidTextInput {
            activity,
            current: RefCell::new(None),
            geometry: Cell::new(FieldGeometry::default()),
            device_pixel_ratio: Cell::new(1.0),
        })
    }

    /// The client whose field takes text in the view, from `set_client` to `clear_client`.
    pub(crate) fn client(&self) -> Option<TextInputClientId> {
        self.current.borrow().as_ref().map(|(client, _)| *client)
    }

    /// The view has `ratio` physical pixels to the logical one from now on.
    pub(crate) fn set_device_pixel_ratio(&self, ratio: f64) {
        if self.device_pixel_ratio.replace(ratio) != ratio {
            self.place_field();
        }
    }

    /// Takes what `change` makes of the field's geometry, and tells it.
    fn change_geometry(&self, change: impl FnOnce(&mut FieldGeometry)) {
        let mut geometry = self.geometry.get();
        change(&mut geometry);
        self.geometry.set(geometry);
        self.place_field();
    }

    /// Tells the text input view where the field, its caret and its composing text are, once the
    /// framework has placed the field, for the keyboard to place its candidates by.
    pub(crate) fn place_field(&self) {
        let anchor = self
            .geometry
            .get()
            .cursor_anchor(self.device_pixel_ratio.get());
        let (Some(anchor), Some(_)) = (anchor, self.activity.get()) else {
            return;
        };
        self.tell_view("setCursorAnchor", |env, view| {
            let field_to_window = float_array(env, Some(&anchor.field_to_window))?;
            let caret = float_array(env, anchor.caret.as_ref().map(<[f32; 4]>::as_slice))?;
            let composing = float_array(env, anchor.composing.as_ref().map(<[f32; 4]>::as_slice))?;
            env.call_method(
                view,
                jni_str!("setCursorAnchor"),
                jni_sig!("([F[F[F)V"),
                &[
                    JValue::Object(&field_to_window),
                    JValue::Object(&caret),
                    JValue::Object(&composing),
                ],
            )
            .map(drop)
        });
    }

    /// Clears any cached field geometry in the attached text input view.
    fn clear_cursor_anchor(&self) {
        if self.activity.get().is_none() {
            return;
        }
        self.tell_view("setCursorAnchor", |env, view| {
            let null = JObject::null();
            env.call_method(
                view,
                jni_str!("setCursorAnchor"),
                jni_sig!("([F[F[F)V"),
                &[
                    JValue::Object(&null),
                    JValue::Object(&null),
                    JValue::Object(&null),
                ],
            )
            .map(drop)
        });
    }

    /// Calls `method` on the text input view, which carries it out on the main thread.
    fn tell_view(&self, method: &str, call: impl FnOnce(&mut Env<'_>, &JObject<'_>) -> CallResult) {
        let told = self.activity.with(|env, activity| {
            let view = text_input_view(env, activity)?;
            call(env, &view)
        });
        if let Err(error) = told {
            self.activity.clear_exception();
            warn_to_log!("waft: the text input's {method} failed: {error}");
        }
    }
}

type CallResult = jni::errors::Result<()>;

impl AndroidTextInput {
    /// Has the field of the current client take text, the keyboard told of it as `editor_info`
    /// maps its configuration, and shows the keyboard; for the field that takes text, shows the
    /// keyboard again. Nothing while no client is connected.
    fn start(&self) {
        let current = self.current.borrow();
        let Some((client, configuration)) = current.as_ref() else {
            return;
        };
        let info = EditorInfo::of(configuration);
        self.tell_view("start", |env, view| {
            let label = match &info.action_label {
                Some(label) => env.new_string(label)?.into(),
                None => JObject::null(),
            };
            env.call_method(
                view,
                jni_str!("start"),
                jni_sig!("(IIILjava/lang/String;)V"),
                &[
                    JValue::Int(client.0),
                    JValue::Int(info.input_type),
                    JValue::Int(info.ime_options),
                    JValue::Object(&label),
                ],
            )
            .map(drop)
        });
    }

    /// No field takes text: the keyboard hides.
    fn stop(&self) {
        self.tell_view("stop", |env, view| {
            env.call_method(view, jni_str!("stop"), jni_sig!("()V"), &[])
                .map(drop)
        });
    }
}

impl TextInputHost for AndroidTextInput {
    fn set_client(&self, client: TextInputClientId, configuration: &TextInputConfiguration) {
        self.geometry.set(FieldGeometry::default());
        self.clear_cursor_anchor();
        *self.current.borrow_mut() = Some((client, configuration.clone()));
        self.start();
    }

    fn show(&self) {
        self.start();
    }

    fn update_config(&self, configuration: &TextInputConfiguration) {
        if let Some((_, current)) = self.current.borrow_mut().as_mut() {
            *current = configuration.clone();
        }
        self.start();
    }

    fn clear_client(&self) {
        self.current.borrow_mut().take();
        self.geometry.set(FieldGeometry::default());
        self.stop();
    }

    fn hide(&self) {
        self.stop();
    }

    fn set_editing_state(&self, value: &TextEditingValue) {
        self.tell_view("setEditingState", |env, view| {
            let text = env.new_string(&value.text)?;
            env.call_method(
                view,
                jni_str!("setEditingState"),
                jni_sig!("(Ljava/lang/String;IIII)V"),
                &[
                    JValue::Object(&text),
                    JValue::Int(value.selection.base_offset),
                    JValue::Int(value.selection.extent_offset),
                    JValue::Int(value.composing.start),
                    JValue::Int(value.composing.end),
                ],
            )
            .map(drop)
        });
    }

    fn set_composing_rect(&self, rect: Rect) {
        self.change_geometry(|geometry| geometry.composing = Some(rect));
    }

    fn set_caret_rect(&self, rect: Rect) {
        self.change_geometry(|geometry| geometry.caret = Some(rect));
    }

    fn set_client_geometry(&self, size: Size, transform: &Matrix4) {
        self.change_geometry(|geometry| geometry.client = Some((size, *transform)));
    }
}

/// `values` as a Java `float[]`, `null` for none.
fn float_array<'local>(
    env: &mut Env<'local>,
    values: Option<&[f32]>,
) -> jni::errors::Result<JObject<'local>> {
    let Some(values) = values else {
        return Ok(JObject::null());
    };
    let array = JFloatArray::new(env, values.len())?;
    array.set_region(env, 0, values)?;
    Ok(array.into())
}

/// Waft's text input view, from the activity.
fn text_input_view<'local>(
    env: &mut Env<'local>,
    activity: &JObject<'_>,
) -> jni::errors::Result<JObject<'local>> {
    env.call_method(
        activity,
        jni_str!("textInput"),
        jni_sig!("()Lrs/waft/WaftTextInput;"),
        &[],
    )?
    .l()
}

/// Registers the text input view's `onEditingState` and `onEditorAction`, which a view calls on
/// the main thread, once for the process, and answers whether they are registered: not in a
/// package without the view, nor in one whose view another version of waft-cli compiled, with
/// other native methods. The app then takes no text, which the log says.
fn the_keyboard_is_heard(application: &Application) -> bool {
    static HEARD: OnceLock<bool> = OnceLock::new();
    *HEARD.get_or_init(|| {
        let registered = register_native_methods(application);
        if let Err(error) = &registered {
            warn_to_log!(
                "waft: no keyboard types into this app: the native methods of {TEXT_INPUT_VIEW} \
                 could not be registered ({error}). waft-cli compiles that class into the app: \
                 build it with cargo waft, of the version of the waft crates it uses"
            );
        }
        registered.is_ok()
    })
}

fn register_native_methods(application: &Application) -> CallResult {
    let methods = [
        // SAFETY: `on_editing_state` takes the arguments `(ILjava/lang/String;IIII)V` names, as an
        // instance method's native function does.
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("onEditingState"),
                jni_str!("(ILjava/lang/String;IIII)V"),
                on_editing_state as *mut std::ffi::c_void,
            )
        },
        // SAFETY: `on_editor_action` takes the arguments `(II)V` names, as an instance method's
        // native function does.
        unsafe {
            NativeMethod::from_raw_parts(
                jni_str!("onEditorAction"),
                jni_str!("(II)V"),
                on_editor_action as *mut std::ffi::c_void,
            )
        },
    ];
    // SAFETY: each method's function matches its signature, above.
    unsafe { application.register_native_methods(TEXT_INPUT_VIEW, &methods) }
}

/// What a text input view's `onEditingState` hands on, on the main thread: the value of the field
/// of connection `client` as the keyboard left it, its offsets UTF-16's, as the framework's are.
extern "system" fn on_editing_state<'local>(
    mut env: EnvUnowned<'local>,
    _text_input: JObject<'local>,
    client: jint,
    text: JObject<'local>,
    selection_start: jint,
    selection_end: jint,
    composing_start: jint,
    composing_end: jint,
) {
    env.with_env(|env| -> CallResult {
        let value = TextEditingValue {
            text: string(env, text)?.unwrap_or_default(),
            selection: TextSelection::new(selection_start, selection_end),
            composing: composing_range(composing_start, composing_end),
        };
        hand_on(client, TextInputEvent::Edited(value));
        Ok(())
    })
    .resolve::<LogErrorAndDefault>();
}

/// What a text input view's `onEditorAction` hands on, on the main thread, for the field of
/// connection `client`.
extern "system" fn on_editor_action<'local>(
    mut env: EnvUnowned<'local>,
    _text_input: JObject<'local>,
    client: jint,
    code: jint,
) {
    env.with_env(|_env| -> CallResult {
        hand_on(client, TextInputEvent::Action(editor_info::action_of(code)));
        Ok(())
    })
    .resolve::<LogErrorAndDefault>();
}

/// The composing region Android reports, -1 at both ends where there is none.
fn composing_range(start: jint, end: jint) -> TextRange {
    if start < 0 || end < start {
        TextRange::EMPTY
    } else {
        TextRange::new(start, end)
    }
}

/// Sets `event` down for the loop as done to the field of connection `client`, and wakes it.
fn hand_on(client: jint, event: TextInputEvent) {
    locked(&TYPED).push((TextInputClientId(client), event));
    wake_app_loop();
}

fn locked<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}
