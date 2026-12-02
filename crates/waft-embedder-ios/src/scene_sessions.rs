//! What the host asks of UIKit's scene sessions, and what a session carries: a new scene for a view
//! the app asks for, its request in the scene's user activity (`view_requests.rs`); a session's
//! scene brought forward, or closed for good, for its view's window (`scene_window.rs`); and the
//! initial data a session keeps of the window it shows, which UIKit keeps with the session.
//!
//! An iPad has more than one window of an app only where the app's `Info.plist` turns it on
//! (`UIApplicationSupportsMultipleScenes`, off by default); an iPhone never does, and
//! `UIApplication.supportsMultipleScenes` answers both.

// `NSUserActivity`'s and `UISceneSession`'s `userInfo` setters are `unsafe` for their dictionaries'
// generics, and an error handler's error comes as a pointer; this module writes the `unsafe` for
// them.
#![allow(unsafe_code)]

use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker};
use objc2_foundation::{NSDictionary, NSError, NSSet, NSString, NSUserActivity};
use objc2_ui_kit::{UIApplication, UISceneSession};

use crate::view_requests::{ACTIVITY_TYPE, Carried};

/// Whether the app may have more than one window: on an iPad, where its `Info.plist` says so.
pub(crate) fn supports_multiple_scenes(main_thread: MainThreadMarker) -> bool {
    UIApplication::sharedApplication(main_thread).supportsMultipleScenes()
}

/// Asks UIKit for a new scene, its user activity carrying `carried`; `failed` hears why, where
/// UIKit makes none.
pub(crate) fn request_scene(
    main_thread: MainThreadMarker,
    carried: &Carried,
    failed: impl Fn(String) + 'static,
) {
    let activity = NSUserActivity::initWithActivityType(
        NSUserActivity::alloc(),
        &NSString::from_str(ACTIVITY_TYPE),
    );
    // SAFETY: a dictionary of strings by string keys is the property list `userInfo` takes; its
    // generics are Rust's alone.
    unsafe {
        let user_info: Retained<NSDictionary> = Retained::cast_unchecked(user_info_of(carried));
        activity.setUserInfo(Some(&user_info));
    }
    let handler = RcBlock::new(move |error: NonNull<NSError>| {
        // SAFETY: UIKit hands the handler an error that lives as long as the call.
        let error = unsafe { error.as_ref() };
        failed(error.localizedDescription().to_string());
    });
    // `activateSceneSessionForRequest:errorHandler:` is iOS 17's; this is the call iOS 15 and 16
    // have too.
    #[allow(deprecated)]
    UIApplication::sharedApplication(main_thread)
        .requestSceneSessionActivation_userActivity_options_errorHandler(
            None,
            Some(&activity),
            None,
            Some(&handler),
        );
}

/// Brings the scene of the session `session` names forward, connecting it again where UIKit had
/// disconnected it.
pub(crate) fn activate(main_thread: MainThreadMarker, session: &str) {
    let Some(session) = open_session(main_thread, session) else {
        return;
    };
    // As in `request_scene`: the call every iOS the app runs on has.
    #[allow(deprecated)]
    UIApplication::sharedApplication(main_thread)
        .requestSceneSessionActivation_userActivity_options_errorHandler(
            Some(&session),
            None,
            None,
            None,
        );
}

/// The open session of the app's main window, connected or not, that a launch before marked as it
/// (`view_requests::main_window_info`); none before the first, or once the user closed it for good.
pub(crate) fn main_window_session(main_thread: MainThreadMarker) -> Option<String> {
    UIApplication::sharedApplication(main_thread)
        .openSessions()
        .iter()
        .find(|session| crate::view_requests::is_main_window(&carried_by_session(session)))
        .map(|session| session.persistentIdentifier().to_string())
}

/// Asks UIKit for a new scene carrying nothing, which connects as the app's main window where the
/// app has none.
pub(crate) fn request_main_window(main_thread: MainThreadMarker) {
    // As in `request_scene`: the call every iOS the app runs on has.
    #[allow(deprecated)]
    UIApplication::sharedApplication(main_thread)
        .requestSceneSessionActivation_userActivity_options_errorHandler(None, None, None, None);
}

/// Closes the scene of the session `session` names for good: UIKit disconnects it and then tells
/// the app's delegate that the session was discarded.
pub(crate) fn destroy(main_thread: MainThreadMarker, session: &str) {
    let Some(session) = open_session(main_thread, session) else {
        return;
    };
    UIApplication::sharedApplication(main_thread)
        .requestSceneSessionDestruction_options_errorHandler(&session, None, None);
}

/// The open session `session` names, connected or not.
fn open_session(main_thread: MainThreadMarker, session: &str) -> Option<Retained<UISceneSession>> {
    UIApplication::sharedApplication(main_thread)
        .openSessions()
        .iter()
        .find(|open| open.persistentIdentifier().to_string() == session)
}

/// What the user activity of Waft's own among `activities`, a scene's connection's, carries.
pub(crate) fn carried_by_activities(activities: &NSSet<NSUserActivity>) -> Carried {
    activities
        .iter()
        .find(|activity| activity.activityType().to_string() == ACTIVITY_TYPE)
        .and_then(|activity| activity.userInfo())
        .map(|user_info| {
            let (keys, values) = user_info.to_vecs();
            strings(
                keys.iter().map(|key| key.downcast_ref::<NSString>()),
                &values,
            )
        })
        .unwrap_or_default()
}

/// What `session` keeps.
pub(crate) fn carried_by_session(session: &UISceneSession) -> Carried {
    let Some(user_info) = session.userInfo() else {
        return Carried::new();
    };
    let (keys, values) = user_info.to_vecs();
    strings(keys.iter().map(|key| Some(&**key)), &values)
}

/// `session` keeps `carried` from now on, which UIKit keeps with the session.
pub(crate) fn keep_in_session(session: &UISceneSession, carried: &Carried) {
    // SAFETY: a dictionary of strings by string keys is the property list `userInfo` takes.
    unsafe { session.setUserInfo(Some(&user_info_of(carried))) };
}

/// The string values of `values` by their keys, `keys` in the same order, each a string or not.
fn strings<'a>(
    keys: impl Iterator<Item = Option<&'a NSString>>,
    values: &[Retained<AnyObject>],
) -> Carried {
    keys.zip(values)
        .filter_map(|(key, value)| {
            let value = value.downcast_ref::<NSString>()?;
            Some((key?.to_string(), value.to_string()))
        })
        .collect()
}

/// `carried`, as a `userInfo`.
fn user_info_of(carried: &Carried) -> Retained<NSDictionary<NSString, AnyObject>> {
    let keys: Vec<Retained<NSString>> = carried.keys().map(|key| NSString::from_str(key)).collect();
    let values: Vec<Retained<AnyObject>> = carried
        .values()
        .map(|value| Retained::into_super(Retained::into_super(NSString::from_str(value))))
        .collect();
    let keys: Vec<&NSString> = keys.iter().map(|key| &**key).collect();
    NSDictionary::from_retained_objects(&keys, &values)
}
