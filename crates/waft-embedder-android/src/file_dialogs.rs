//! The file dialogs: the Storage Access Framework's document pickers (`ACTION_OPEN_DOCUMENT`,
//! `ACTION_CREATE_DOCUMENT`), which an activity starts for a result. `NativeActivity` hands no
//! result to native code, so the dialogs need Waft's activity, `rs.waft.WaftActivity`, which
//! waft-cli builds into the app and whose `onActivityResult` calls the method registered here;
//! under another activity the dialogs are `None`.
//!
//! A picker is started by one activity, over which it shows and which gets its result: the
//! activity of the view the app names as the dialog's parent, and of the view in front where it
//! names none (`views.rs`), since only an activity gets a result. A result is matched to its pick
//! by a request code no other pick in the process has, so it finds its pick whichever activity
//! hands it on. The documents picked are the application's: any
//! context opens them.
//!
//! A document has no path, so each pick is opened when it is answered: `"rw"` for a writable pick,
//! which a provider answers with a file that seeks, and `"r"` otherwise, which it may answer with a
//! pipe. A pick that seeks is a handle, read and written at any offset in place; a pipe is a
//! stream, read once. The permission a pick grants is taken as persistable, so it outlives the
//! app's run: read only, unless the app asks to write (`FLAG_GRANT_WRITE_URI_PERMISSION`); a save
//! grants writing to the one document it makes.
//!
//! The pickers pass each type's explicit `mime_types` through directly without guessing MIME types
//! from `extensions`: if any requested type leaves `mime_types` empty (for example a custom
//! extension Android has no MIME type for), the picker widens to `*/*` rather than hiding it. They
//! take no initial folder the app could name by a path, and no confirming label. A folder pick is
//! the document tree `ACTION_OPEN_DOCUMENT_TREE` answers (`document_tree`).
//!
//! The result arrives on Android's main thread, which only hands the documents' URIs on; they are
//! opened on the app's thread, as the app awaits them. A future dropped before the result comes
//! finishes the picker it started, from Android's main thread, and a result that still arrives is
//! ignored.

// JNI hands the native method raw arguments, and a document arrives as a raw file descriptor;
// that is the `unsafe` here.
#![allow(unsafe_code)]

use std::collections::HashMap;
use std::fs::File;
use std::future::Future;
use std::io::{Read, Seek};
use std::os::fd::FromRawFd;
use std::os::unix::fs::FileExt;
use std::pin::Pin;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::{Context, Poll};

use jni::errors::LogErrorAndDefault;
use jni::objects::{JClass, JObject, JObjectArray, JString, JValue};
use jni::sys::jint;
use jni::{Env, EnvUnowned, NativeMethod, jni_sig, jni_str};
use waft_embedder::{
    Bookmark, FileDialogError, FileDialogFuture, FileDialogs, FileFinishFuture, FileHandle,
    FileOpenFuture, FileReadFuture, FileSizeFuture, FileStream, FileType, FileWriteFuture,
    FileWriter, FolderOptions, OpenOptions, PickedFile, PickedFolder, PickedItem, PickedRef,
    Reopened, SaveOptions, ViewId,
};

use std::rc::Rc;

use crate::activity::{Activity, WAFT_ACTIVITY};
use crate::answer::{Answer, Answered, answer};
use crate::application::Application;
use crate::bookmark::{self, AndroidBookmark};
use crate::document_tree::DocumentFolder;
use crate::views::Views;

/// `Activity.RESULT_OK`.
const RESULT_OK: jint = -1;
/// `Intent.FLAG_GRANT_READ_URI_PERMISSION`.
const GRANT_READ: jint = 0x1;
/// `Intent.FLAG_GRANT_WRITE_URI_PERMISSION`.
const GRANT_WRITE: jint = 0x2;
/// `Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION`.
const GRANT_PERSISTABLE: jint = 0x40;

/// The pickers, where the activities are Waft's.
pub(crate) struct DocumentPickers {
    application: Application,
    /// The views, whose activities start the pickers and get their results.
    views: Rc<Views>,
}

impl DocumentPickers {
    /// The pickers the views' activities start, once the result method of Waft's activity is
    /// registered; `None` where the app's activities, as `first` tells, are not Waft's, which hand
    /// no result on.
    pub(crate) fn new(
        application: Application,
        views: Rc<Views>,
        first: &Activity,
    ) -> Option<DocumentPickers> {
        (results_are_heard(&application) && first.is_wafts())
            .then_some(DocumentPickers { application, views })
    }

    /// The activity a picker for `parent` starts from: the parent's, or the one in front for
    /// none.
    fn activity_for(&self, parent: Option<ViewId>) -> Option<(ViewId, Activity)> {
        match parent {
            Some(parent) => Some((parent, self.views.get(parent)?.activity()?)),
            None => self.views.view_in_front(),
        }
    }

    /// Starts the picker `intent` makes for a result, from the activity of `parent`, and answers
    /// the URIs of the documents picked, none if the user cancelled.
    fn pick(
        &self,
        parent: Option<ViewId>,
        intent: impl for<'local> FnOnce(&mut Env<'local>) -> jni::errors::Result<JObject<'local>>,
    ) -> UrisPicked {
        let Some((view, activity)) = self.activity_for(parent) else {
            return failed_pick("no activity of the app is in sight to show the picker over");
        };
        let request = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
        let (answer, answered) = one_shot();
        locked(&PENDING).insert(request, Pending { answer, view });
        let started = activity.with(|env, activity| {
            let intent = intent(env)?;
            env.call_method(
                activity,
                jni_str!("startActivityForResult"),
                jni_sig!("(Landroid/content/Intent;I)V"),
                &[JValue::Object(&intent), JValue::Int(request)],
            )?;
            Ok(())
        });
        if let Err(error) = started {
            locked(&PENDING).remove(&request);
            activity.clear_exception();
            return failed_pick(&format!("the picker did not start: {error}"));
        }
        UrisPicked {
            answered,
            showing: Some((request, activity)),
        }
    }

    fn open(
        &self,
        parent: Option<ViewId>,
        options: &OpenOptions,
        multiple: bool,
    ) -> FileDialogFuture<Vec<PickedFile>> {
        let writable = options.writable;
        let types = options.types.clone();
        let picked = self.pick(parent, move |env| {
            let mime_types = open_mime_types(&types);
            let intent = intent(env, "android.intent.action.OPEN_DOCUMENT")?;
            set_type(env, &intent, &mime_types)?;
            if multiple {
                put_boolean(env, &intent, "android.intent.extra.ALLOW_MULTIPLE", true)?;
            }
            let flags = GRANT_READ | GRANT_PERSISTABLE | if writable { GRANT_WRITE } else { 0 };
            add_flags(env, &intent, flags)?;
            Ok(intent)
        });
        let application = self.application.clone();
        Box::pin(async move {
            let uris = picked.await?;
            uris.iter()
                .map(|uri| open_document(&application, uri, writable))
                .collect()
        })
    }
}

impl FileDialogs for DocumentPickers {
    fn open_file(
        &self,
        parent: Option<ViewId>,
        options: OpenOptions,
    ) -> FileDialogFuture<Option<PickedFile>> {
        let picked = self.open(parent, &options, false);
        Box::pin(async move { Ok(picked.await?.into_iter().next()) })
    }

    fn open_files(
        &self,
        parent: Option<ViewId>,
        options: OpenOptions,
    ) -> FileDialogFuture<Vec<PickedFile>> {
        self.open(parent, &options, true)
    }

    fn open_folder(
        &self,
        parent: Option<ViewId>,
        options: FolderOptions,
    ) -> FileDialogFuture<Option<PickedFolder>> {
        let writable = options.writable;
        let picked = self.pick(parent, move |env| {
            let intent = env.new_string("android.intent.action.OPEN_DOCUMENT_TREE")?;
            let intent = env.new_object(
                jni_str!("android/content/Intent"),
                jni_sig!("(Ljava/lang/String;)V"),
                &[JValue::Object(&intent)],
            )?;
            let flags = GRANT_READ | GRANT_PERSISTABLE | if writable { GRANT_WRITE } else { 0 };
            add_flags(env, &intent, flags)?;
            Ok(intent)
        });
        let application = self.application.clone();
        Box::pin(async move {
            let Some(tree) = picked.await?.into_iter().next() else {
                return Ok(None);
            };
            let folder = DocumentFolder::picked(application, &tree, writable)
                .map_err(|error| FileDialogError::Failed(error.to_string()))?;
            Ok(Some(PickedFolder::Handle(Box::new(folder))))
        })
    }

    fn save_file(
        &self,
        parent: Option<ViewId>,
        options: SaveOptions,
    ) -> FileDialogFuture<Option<PickedFile>> {
        let picked = self.pick(parent, move |env| {
            let intent = intent(env, "android.intent.action.CREATE_DOCUMENT")?;
            let mime = save_mime_type(&options.types);
            set_type(env, &intent, &[mime.to_owned()])?;
            if let Some(name) = &options.suggested_name {
                put_string(env, &intent, "android.intent.extra.TITLE", name)?;
            }
            add_flags(env, &intent, GRANT_READ | GRANT_WRITE | GRANT_PERSISTABLE)?;
            Ok(intent)
        });
        let application = self.application.clone();
        Box::pin(async move {
            let uris = picked.await?;
            uris.first()
                .map(|uri| open_document(&application, uri, true))
                .transpose()
        })
    }

    fn bookmark(&self, item: PickedRef<'_>) -> Option<Bookmark> {
        match item {
            PickedRef::File(PickedFile::Handle(handle)) => handle.bookmark(),
            PickedRef::Folder(PickedFolder::Handle(handle)) => handle.bookmark(),
            _ => None,
        }
    }

    fn reopen(&self, bookmark: &Bookmark, writable: bool) -> FileDialogFuture<Reopened> {
        let application = self.application.clone();
        let decoded = bookmark::decode(bookmark);
        Box::pin(async move {
            let item = match decoded? {
                AndroidBookmark::File(uri) => {
                    PickedItem::File(reopen_document(&application, &uri, writable)?)
                }
                AndroidBookmark::Tree(tree) => {
                    let folder = DocumentFolder::reopen(application, &tree, writable)
                        .map_err(|error| FileDialogError::Failed(error.to_string()))?;
                    PickedItem::Folder(PickedFolder::Handle(Box::new(folder)))
                }
            };
            Ok(Reopened {
                item,
                refreshed: None,
            })
        })
    }

    fn revoke_bookmark(&self, bookmark: &Bookmark) {
        let Ok(decoded) = bookmark::decode(bookmark) else {
            return;
        };
        let uri = match decoded {
            AndroidBookmark::File(uri) | AndroidBookmark::Tree(uri) => uri,
        };
        release_permission(&self.application, &uri);
    }
}

/// An intent of `action` for documents that open, as the pickers ask.
fn intent<'local>(env: &mut Env<'local>, action: &str) -> jni::errors::Result<JObject<'local>> {
    let action = env.new_string(action)?;
    let intent = env.new_object(
        jni_str!("android/content/Intent"),
        jni_sig!("(Ljava/lang/String;)V"),
        &[JValue::Object(&action)],
    )?;
    let openable = env.new_string("android.intent.category.OPENABLE")?;
    env.call_method(
        &intent,
        jni_str!("addCategory"),
        jni_sig!("(Ljava/lang/String;)Landroid/content/Intent;"),
        &[JValue::Object(&openable)],
    )?;
    Ok(intent)
}

/// The intent's type: the one MIME type, or any with the list as `EXTRA_MIME_TYPES`.
fn set_type(
    env: &mut Env<'_>,
    intent: &JObject<'_>,
    mime_types: &[String],
) -> jni::errors::Result<()> {
    let single = match mime_types {
        [mime] => mime.as_str(),
        _ => "*/*",
    };
    let single = env.new_string(single)?;
    env.call_method(
        intent,
        jni_str!("setType"),
        jni_sig!("(Ljava/lang/String;)Landroid/content/Intent;"),
        &[JValue::Object(&single)],
    )?;
    if mime_types.len() > 1 {
        let list: JObjectArray<'_, JString<'_>> =
            env.new_object_type_array::<JString>(mime_types.len(), JString::null())?;
        for (index, mime) in mime_types.iter().enumerate() {
            let mime = env.new_string(mime)?;
            list.set_element(env, index, &mime)?;
        }
        let key = env.new_string("android.intent.extra.MIME_TYPES")?;
        env.call_method(
            intent,
            jni_str!("putExtra"),
            jni_sig!("(Ljava/lang/String;[Ljava/lang/String;)Landroid/content/Intent;"),
            &[JValue::Object(&key), JValue::Object(&list)],
        )?;
    }
    Ok(())
}

fn put_boolean(
    env: &mut Env<'_>,
    intent: &JObject<'_>,
    key: &str,
    value: bool,
) -> jni::errors::Result<()> {
    let key = env.new_string(key)?;
    env.call_method(
        intent,
        jni_str!("putExtra"),
        jni_sig!("(Ljava/lang/String;Z)Landroid/content/Intent;"),
        &[JValue::Object(&key), JValue::Bool(value)],
    )?;
    Ok(())
}

fn put_string(
    env: &mut Env<'_>,
    intent: &JObject<'_>,
    key: &str,
    value: &str,
) -> jni::errors::Result<()> {
    let key = env.new_string(key)?;
    let value = env.new_string(value)?;
    env.call_method(
        intent,
        jni_str!("putExtra"),
        jni_sig!("(Ljava/lang/String;Ljava/lang/String;)Landroid/content/Intent;"),
        &[JValue::Object(&key), JValue::Object(&value)],
    )?;
    Ok(())
}

fn add_flags(env: &mut Env<'_>, intent: &JObject<'_>, flags: jint) -> jni::errors::Result<()> {
    env.call_method(
        intent,
        jni_str!("addFlags"),
        jni_sig!("(I)Landroid/content/Intent;"),
        &[JValue::Int(flags)],
    )?;
    Ok(())
}

/// The MIME types `types` explicitly declare for `ACTION_OPEN_DOCUMENT`.
///
/// Android filters strictly by `FileType::mime_types` without guessing from `extensions`: if any
/// requested `FileType` leaves `mime_types` empty, returns an empty list so the picker widens to
/// `*/*` instead of silently hiding that type.
fn open_mime_types(types: &[FileType]) -> Vec<String> {
    if types.iter().any(|kind| kind.mime_types.is_empty()) {
        return Vec::new();
    }
    let mut mime_types = Vec::new();
    for mime in types.iter().flat_map(|kind| &kind.mime_types) {
        if !mime_types.contains(mime) {
            mime_types.push(mime.clone());
        }
    }
    mime_types
}

/// The first explicit MIME type declared by `types` for `ACTION_CREATE_DOCUMENT`, falling back to
/// `application/octet-stream` when none is given.
fn save_mime_type(types: &[FileType]) -> &str {
    types
        .iter()
        .flat_map(|kind| &kind.mime_types)
        .next()
        .map_or("application/octet-stream", String::as_str)
}

pub(crate) fn string(
    env: &mut Env<'_>,
    object: JObject<'_>,
) -> jni::errors::Result<Option<String>> {
    if object.is_null() {
        return Ok(None);
    }
    env.cast_local::<JString>(object)?
        .try_to_string(env)
        .map(Some)
}

/// The picks waiting for their results, by request code.
static PENDING: LazyLock<Mutex<HashMap<jint, Pending>>> = LazyLock::new(Mutex::default);

/// A pick waiting for its result: where the result goes, and the view whose activity started the
/// picker, which Android hands the result to.
struct Pending {
    answer: Answer<Picked>,
    view: ViewId,
}

/// The activity of the view numbered `view` is gone for good: every pick it started fails, since
/// Android hands a result to the activity that asked and drops one whose activity is gone, which
/// would leave the pick waiting for good. One that Android makes again in its place, as for a
/// change of configuration, gets the result, and is not this.
pub(crate) fn activity_finished(view: ViewId) {
    let failed: Vec<Pending> = {
        let mut pending = locked(&PENDING);
        let requests: Vec<jint> = pending
            .iter()
            .filter(|(_, waiting)| waiting.view == view)
            .map(|(request, _)| *request)
            .collect();
        requests
            .iter()
            .filter_map(|request| pending.remove(request))
            .collect()
    };
    for waiting in failed {
        waiting.answer.give(Err(FileDialogError::Failed(
            "the screen the picker was shown over closed before it answered".to_owned(),
        )));
    }
}
/// The request codes, counted from one.
static NEXT_REQUEST: AtomicI32 = AtomicI32::new(1);

/// Registers `WaftActivity.onResult`, which an activity calls from `onActivityResult`, once for
/// the process, and answers whether it is registered: not in a package without Waft's activity.
fn results_are_heard(application: &Application) -> bool {
    static HEARD: OnceLock<bool> = OnceLock::new();
    *HEARD.get_or_init(|| {
        let method = [
            // SAFETY: `on_result` takes the arguments `(IILandroid/content/Intent;)V` names, as a
            // static method's native function does.
            unsafe {
                NativeMethod::from_raw_parts(
                    jni_str!("onResult"),
                    jni_str!("(IILandroid/content/Intent;)V"),
                    on_result as *mut std::ffi::c_void,
                )
            },
        ];
        // SAFETY: the method's function matches its signature, above.
        unsafe { application.register_native_methods(WAFT_ACTIVITY, &method) }.is_ok()
    })
}

/// What `WaftActivity.onActivityResult` hands on, on Android's main thread: the URIs of the
/// documents picked, as strings, which the app's thread opens.
extern "system" fn on_result<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    request: jint,
    result: jint,
    data: JObject<'local>,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let Some(Pending { answer, .. }) = locked(&PENDING).remove(&request) else {
            return Ok(());
        };
        if result != RESULT_OK || data.is_null() {
            answer.give(Ok(Vec::new()));
            return Ok(());
        }
        answer.give(Ok(picked_uris(env, &data)?));
        Ok(())
    })
    .resolve::<LogErrorAndDefault>();
}

/// The URIs a picker's result carries: its clip's, for several, or its data's.
fn picked_uris(env: &mut Env<'_>, data: &JObject<'_>) -> jni::errors::Result<Vec<String>> {
    let clip = env
        .call_method(
            data,
            jni_str!("getClipData"),
            jni_sig!("()Landroid/content/ClipData;"),
            &[],
        )?
        .l()?;
    if !clip.is_null() {
        let count = env
            .call_method(&clip, jni_str!("getItemCount"), jni_sig!("()I"), &[])?
            .i()?;
        let mut uris = Vec::new();
        for index in 0..count {
            let item = env
                .call_method(
                    &clip,
                    jni_str!("getItemAt"),
                    jni_sig!("(I)Landroid/content/ClipData$Item;"),
                    &[JValue::Int(index)],
                )?
                .l()?;
            let uri = env
                .call_method(
                    &item,
                    jni_str!("getUri"),
                    jni_sig!("()Landroid/net/Uri;"),
                    &[],
                )?
                .l()?;
            uris.extend(uri_string(env, uri)?);
        }
        return Ok(uris);
    }
    let uri = env
        .call_method(
            data,
            jni_str!("getData"),
            jni_sig!("()Landroid/net/Uri;"),
            &[],
        )?
        .l()?;
    Ok(uri_string(env, uri)?.into_iter().collect())
}

fn uri_string(env: &mut Env<'_>, uri: JObject<'_>) -> jni::errors::Result<Option<String>> {
    if uri.is_null() {
        return Ok(None);
    }
    let text = env
        .call_method(
            &uri,
            jni_str!("toString"),
            jni_sig!("()Ljava/lang/String;"),
            &[],
        )?
        .l()?;
    string(env, text)
}

/// Opens the document `uri` names, keeping its permission: a handle where it seeks, a stream
/// where it is a pipe.
pub(crate) fn open_document(
    application: &Application,
    uri: &str,
    writable: bool,
) -> Result<PickedFile, FileDialogError> {
    open_document_inner(application, uri, writable, true)
}

/// Reopens a previously persisted document `uri` without calling `takePersistableUriPermission`.
pub(crate) fn reopen_document(
    application: &Application,
    uri: &str,
    writable: bool,
) -> Result<PickedFile, FileDialogError> {
    open_document_inner(application, uri, writable, false)
}

fn open_document_inner(
    application: &Application,
    uri: &str,
    writable: bool,
    take_permission: bool,
) -> Result<PickedFile, FileDialogError> {
    let opened = application.with(|env, context| {
        let resolver = env
            .call_method(
                context,
                jni_str!("getContentResolver"),
                jni_sig!("()Landroid/content/ContentResolver;"),
                &[],
            )?
            .l()?;
        let text = env.new_string(uri)?;
        let uri_obj = env
            .call_static_method(
                jni_str!("android/net/Uri"),
                jni_str!("parse"),
                jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
                &[JValue::Object(&text)],
            )?
            .l()?;
        let persistable = if take_permission {
            keep_permission(env, &resolver, &uri_obj, writable)
        } else {
            true
        };
        let name = display_name(env, &resolver, &uri_obj).unwrap_or_else(|_| {
            env.exception_clear();
            None
        });
        let mode = env.new_string(if writable { "rw" } else { "r" })?;
        let descriptor = env
            .call_method(
                &resolver,
                jni_str!("openFileDescriptor"),
                jni_sig!("(Landroid/net/Uri;Ljava/lang/String;)Landroid/os/ParcelFileDescriptor;"),
                &[JValue::Object(&uri_obj), JValue::Object(&mode)],
            )?
            .l()?;
        let fd = env
            .call_method(&descriptor, jni_str!("detachFd"), jni_sig!("()I"), &[])?
            .i()?;
        Ok((fd, name, persistable))
    });
    let (fd, name, persistable) = opened.map_err(|error| {
        application.clear_exception();
        FileDialogError::Failed(format!("the document could not be opened: {error}"))
    })?;
    // SAFETY: `detachFd` handed this descriptor over; the file owns it from here.
    let mut file = unsafe { File::from_raw_fd(fd) };
    let name = name.unwrap_or_default();
    let uri = uri.to_owned();
    Ok(if file.stream_position().is_ok() {
        PickedFile::Handle(Box::new(Document {
            file,
            name,
            uri,
            writable,
            persistable,
        }))
    } else {
        PickedFile::Stream(Box::new(DocumentStream { file, name, uri }))
    })
}

/// Takes the pick's permission as persistable, returning whether the provider granted it.
pub(crate) fn keep_permission(
    env: &mut Env<'_>,
    resolver: &JObject<'_>,
    uri: &JObject<'_>,
    writable: bool,
) -> bool {
    let flags = GRANT_READ | if writable { GRANT_WRITE } else { 0 };
    let taken = env.call_method(
        resolver,
        jni_str!("takePersistableUriPermission"),
        jni_sig!("(Landroid/net/Uri;I)V"),
        &[JValue::Object(uri), JValue::Int(flags)],
    );
    if taken.is_err() {
        env.exception_clear();
        false
    } else {
        true
    }
}

/// Checks whether `uri` is currently in the app's persisted URI permission table with the
/// requested read (and, when `writable`, write) access.
pub(crate) fn has_persisted_permission(
    env: &mut Env<'_>,
    resolver: &JObject<'_>,
    uri: &str,
    writable: bool,
) -> jni::errors::Result<bool> {
    let list = env
        .call_method(
            resolver,
            jni_str!("getPersistedUriPermissions"),
            jni_sig!("()Ljava/util/List;"),
            &[],
        )?
        .l()?;
    let size = env
        .call_method(&list, jni_str!("size"), jni_sig!("()I"), &[])?
        .i()?;
    for index in 0..size {
        let perm = env
            .call_method(
                &list,
                jni_str!("get"),
                jni_sig!("(I)Ljava/lang/Object;"),
                &[JValue::Int(index)],
            )?
            .l()?;
        let perm_uri = env
            .call_method(
                &perm,
                jni_str!("getUri"),
                jni_sig!("()Landroid/net/Uri;"),
                &[],
            )?
            .l()?;
        let perm_uri_str = env
            .call_method(
                &perm_uri,
                jni_str!("toString"),
                jni_sig!("()Ljava/lang/String;"),
                &[],
            )?
            .l()?;
        let Some(perm_uri_text) = string(env, perm_uri_str)? else {
            continue;
        };
        if perm_uri_text != uri {
            continue;
        }
        let can_read = env
            .call_method(&perm, jni_str!("isReadPermission"), jni_sig!("()Z"), &[])?
            .z()?;
        let can_write = !writable
            || env
                .call_method(&perm, jni_str!("isWritePermission"), jni_sig!("()Z"), &[])?
                .z()?;
        if can_read && can_write {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Releases any persisted URI permission for `uri`.
pub(crate) fn release_permission(application: &Application, uri: &str) {
    let _ = application.with(|env, context| {
        let resolver = env
            .call_method(
                context,
                jni_str!("getContentResolver"),
                jni_sig!("()Landroid/content/ContentResolver;"),
                &[],
            )?
            .l()?;
        let text = env.new_string(uri)?;
        let uri_obj = env
            .call_static_method(
                jni_str!("android/net/Uri"),
                jni_str!("parse"),
                jni_sig!("(Ljava/lang/String;)Landroid/net/Uri;"),
                &[JValue::Object(&text)],
            )?
            .l()?;
        let flags = GRANT_READ | GRANT_WRITE;
        let released = env.call_method(
            &resolver,
            jni_str!("releasePersistableUriPermission"),
            jni_sig!("(Landroid/net/Uri;I)V"),
            &[JValue::Object(&uri_obj), JValue::Int(flags)],
        );
        if released.is_err() {
            env.exception_clear();
        }
        Ok(())
    });
}

/// The document's name, as its provider shows it.
fn display_name(
    env: &mut Env<'_>,
    resolver: &JObject<'_>,
    uri: &JObject<'_>,
) -> jni::errors::Result<Option<String>> {
    let none = JObject::null();
    let cursor = env
        .call_method(
            resolver,
            jni_str!("query"),
            jni_sig!("(Landroid/net/Uri;[Ljava/lang/String;Ljava/lang/String;[Ljava/lang/String;Ljava/lang/String;)Landroid/database/Cursor;"),
            &[
                JValue::Object(uri),
                JValue::Object(&none),
                JValue::Object(&none),
                JValue::Object(&none),
                JValue::Object(&none),
            ],
        )?
        .l()?;
    if cursor.is_null() {
        return Ok(None);
    }
    let column = env.new_string("_display_name")?;
    let index = env
        .call_method(
            &cursor,
            jni_str!("getColumnIndex"),
            jni_sig!("(Ljava/lang/String;)I"),
            &[JValue::Object(&column)],
        )?
        .i()?;
    let first = env
        .call_method(&cursor, jni_str!("moveToFirst"), jni_sig!("()Z"), &[])?
        .z()?;
    let name = if first && index >= 0 {
        let name = env
            .call_method(
                &cursor,
                jni_str!("getString"),
                jni_sig!("(I)Ljava/lang/String;"),
                &[JValue::Int(index)],
            )?
            .l()?;
        string(env, name)?
    } else {
        None
    };
    env.call_method(&cursor, jni_str!("close"), jni_sig!("()V"), &[])?;
    Ok(name)
}

/// A picked document that seeks: read and, when writable, written in place at any offset.
struct Document {
    file: File,
    name: String,
    /// The `content:` URI the document was picked as, which any app it is granted to reads.
    uri: String,
    writable: bool,
    persistable: bool,
}

impl FileHandle for Document {
    fn name(&self) -> &str {
        &self.name
    }

    fn url(&self) -> String {
        self.uri.clone()
    }

    fn bookmark(&self) -> Option<Bookmark> {
        self.persistable.then(|| bookmark::encode_file(&self.uri))
    }

    fn size(&self) -> FileSizeFuture {
        let size = self.file.metadata().map(|metadata| metadata.len());
        Box::pin(std::future::ready(size))
    }

    fn read_at<'a>(&'a self, offset: u64, buf: &'a mut [u8]) -> FileReadFuture<'a> {
        Box::pin(std::future::ready(self.file.read_at(buf, offset)))
    }

    fn open_write(&self) -> Option<FileOpenFuture<Box<dyn FileWriter>>> {
        if !self.writable {
            return None;
        }
        let writer = self
            .file
            .try_clone()
            .map(|file| Box::new(DocumentWriter { file }) as Box<dyn FileWriter>);
        Some(Box::pin(std::future::ready(writer)))
    }
}

/// Writing a picked document, which lands in place as each write is made.
struct DocumentWriter {
    file: File,
}

impl FileWriter for DocumentWriter {
    fn write_at<'a>(&'a mut self, offset: u64, bytes: &'a [u8]) -> FileWriteFuture<'a> {
        Box::pin(std::future::ready(self.file.write_all_at(bytes, offset)))
    }

    fn set_len(&mut self, len: u64) -> FileWriteFuture<'_> {
        Box::pin(std::future::ready(self.file.set_len(len)))
    }

    /// The writes are in place already; finishing has the provider's file hold them.
    fn finish(self: Box<Self>) -> FileFinishFuture {
        Box::pin(std::future::ready(self.file.sync_all()))
    }
}

/// A picked document that is a pipe: read once, start to end.
struct DocumentStream {
    file: File,
    name: String,
    /// The `content:` URI the document was picked as.
    uri: String,
}

impl FileStream for DocumentStream {
    fn name(&self) -> &str {
        &self.name
    }

    fn url(&self) -> String {
        self.uri.clone()
    }

    fn read<'a>(&'a mut self, buf: &'a mut [u8]) -> FileReadFuture<'a> {
        Box::pin(std::future::ready(self.file.read(buf)))
    }
}

/// The URIs a picker answers, on their way from Android's main thread to the app's.
type Picked = Result<Vec<String>, FileDialogError>;

/// The app's side of a pick: the URIs once the result came, and the picker, finished when the app
/// drops the pick before the result.
struct UrisPicked {
    answered: Answered<Picked>,
    /// The picker still waiting for its result: the request code it started by, and the activity
    /// that started it.
    showing: Option<(jint, Activity)>,
}

impl Future for UrisPicked {
    type Output = Picked;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Picked> {
        Pin::new(&mut self.answered).poll(cx)
    }
}

impl Drop for UrisPicked {
    fn drop(&mut self) {
        let Some((request, activity)) = self.showing.take() else {
            return;
        };
        // The result takes the answer as it comes; one that came already left the picker gone.
        if locked(&PENDING).remove(&request).is_none() {
            return;
        }
        activity.on_main_thread("finishing the picker", move |env, activity| {
            let finished = env.call_method(
                activity,
                jni_str!("finishActivity"),
                jni_sig!("(I)V"),
                &[JValue::Int(request)],
            );
            if finished.is_err() {
                env.exception_clear();
            }
            finished.map(|_| ())
        });
    }
}

/// A pick's answer, a failure if the picker ended without one.
fn one_shot() -> (Answer<Picked>, Answered<Picked>) {
    answer(Err(FileDialogError::Failed(
        "the picker ended without an answer".to_owned(),
    )))
}

/// A pick that failed for `reason` before a picker showed.
fn failed_pick(reason: &str) -> UrisPicked {
    let (failed, answered) = one_shot();
    failed.give(Err(FileDialogError::Failed(reason.to_owned())));
    UrisPicked {
        answered,
        showing: None,
    }
}

fn locked<T>(shared: &Mutex<T>) -> MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}
