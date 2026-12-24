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
//! editing value has one owner.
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

use std::cell::RefCell;
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};

use jni::errors::LogErrorAndDefault;
use jni::objects::{JObject, JValue};
use jni::sys::jint;
use jni::{Env, EnvUnowned, NativeMethod, jni_sig, jni_str};
use waft_embedder::{
    Matrix4, Rect, Size, TextEditingValue, TextInputAction, TextInputClientId,
    TextInputConfiguration, TextInputHost, TextRange, TextSelection,
};

use crate::activity::AttachedActivity;
use crate::application::Application;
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
        })
    }

    /// The client whose field takes text in the view, from `set_client` to `clear_client`.
    pub(crate) fn client(&self) -> Option<TextInputClientId> {
        self.current.borrow().as_ref().map(|(client, _)| *client)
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

    /// Android's keyboards place nothing by the field's composing text.
    fn set_composing_rect(&self, _rect: Rect) {}

    /// Android's keyboards place nothing by the caret.
    fn set_caret_rect(&self, _rect: Rect) {}

    /// Android's keyboards place nothing by the field; Flutter's Android embedder keeps its rect
    /// only for autofill, which Waft does not have.
    fn set_client_geometry(&self, _size: Size, _transform: &Matrix4) {}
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
