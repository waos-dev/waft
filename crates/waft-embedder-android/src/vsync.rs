//! The display's refresh, from the system's own signal: the `Choreographer` of Android's main
//! thread, which Waft's frame callback (`rs.waft.WaftVsync`, which waft-cli builds into the app)
//! hears, as Flutter's `VsyncWaiter.java` does where Android has no `AChoreographer`.
//!
//! The invariant a later editor will break: it is the main thread's choreographer, though the app
//! runs on a thread of its own. Android hands a touch's moves to an activity's input queue once a
//! refresh, resampled for it, from that choreographer's input callbacks, which
//! `Choreographer.doFrame` runs before its frame callbacks. So a refresh is told after that
//! frame's touches have been placed in the queue, eliminating the cross-thread race where
//! `AChoreographer` on the app's own thread fires before the main thread enqueues them (measured
//! on a 120 Hz tablet at ~13.5% zero-move stall frames and ~13.5% two-move jump frames). The
//! app's own `AChoreographer` is heard only when the main-thread path is unavailable.
//!
//! A callback fires once, so each one asks for the next; `frame_callback.rs` keeps whether one is
//! asked for, as the app's thread pauses and resumes the signal while the main thread hears it.
//!
//! Each refresh carries the time the choreographer gives it, `CLOCK_MONOTONIC`'s, which is the
//! clock Rust's `Instant` reads on Android; it is handed on as an `Instant` (`instant_of`), whose
//! error is the time between reading the two clocks once (typically well under a microsecond).
//!
//! The rate the panel runs at is the system's own choice. `ANativeWindow_setFrameRate`
//! would ask for one; Flutter's engine does not ask — it reads the rate the display reports
//! and paces to it — so neither does this.

// JNI hands the native method raw arguments, and registering it takes its function as a raw
// pointer; the app's thread's choreographer is a C API with no binding in the `ndk` crate, and its
// clock is read by `clock_gettime`.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use jni::objects::JClass;
use jni::sys::{jboolean, jlong};
use jni::{EnvUnowned, NativeMethod, jni_sig, jni_str};

use crate::application::{Application, package_class};
use crate::frame_callback::{FrameCallback, PostTarget};
use crate::log::warn_to_log;
use crate::loop_waker::wake_app_loop;

/// Waft's frame callback, which declares the native method registered here.
const WAFT_VSYNC: &str = "rs.waft.WaftVsync";

/// The process's one frame callback. It outlives a [`Vsync`], so one started while the callback of
/// the one before is still posted goes on with it.
static FRAME_CALLBACK: FrameCallback = FrameCallback::new();

/// The display's signal, stopped when dropped. The app's thread's, which has one at a time.
pub(crate) struct Vsync {
    choreographer: Choreographer,
}

/// Whose choreographer the frame callback is posted to, the same one for the process.
enum Choreographer {
    /// Android's main thread's, through Waft's frame callback, a class of the application's
    /// package.
    MainThread(Application),
    /// The app's thread's own.
    AppThread,
}

impl Vsync {
    /// Starts the signal. `None` where no thread has a choreographer to hear, which leaves the
    /// caller to pace frames itself.
    pub(crate) fn start(application: &Application) -> Option<Vsync> {
        let vsync = Vsync {
            choreographer: Choreographer::of(application)?,
        };
        vsync.set_paused(false);
        Some(vsync)
    }

    /// Stops the refreshes, or starts them again.
    pub(crate) fn set_paused(&self, paused: bool) {
        if paused {
            FRAME_CALLBACK.pause();
        } else if let Some(target) = FRAME_CALLBACK.resume() {
            self.choreographer.post(target);
        }
    }

    /// Whether the display refreshed since the last [`Vsync::take_refresh`], or a failed
    /// main-thread post needs fallback recovery on the app's thread.
    pub(crate) fn has_refreshed(&self) -> bool {
        FRAME_CALLBACK.has_refreshed()
    }

    /// The moment the latest vsync occurred, if the display refreshed since the last call.
    pub(crate) fn take_refresh(&self) -> Option<Instant> {
        if FRAME_CALLBACK.take_fallback_post() {
            post_on_app_thread();
        }
        FRAME_CALLBACK.take_refresh().map(instant_of)
    }
}

impl Drop for Vsync {
    fn drop(&mut self) {
        // A refresh may already be asked for; pausing is what tells its callback to let go
        // rather than ask for another.
        FRAME_CALLBACK.pause();
    }
}

impl Choreographer {
    fn of(application: &Application) -> Option<Choreographer> {
        if !FRAME_CALLBACK.is_fallback()
            && crate::main_thread::is_served()
            && main_thread_is_heard(application)
        {
            return Some(Choreographer::MainThread(application.clone()));
        }
        // SAFETY: the instance for the calling thread, which is the app's own and has the looper a
        // choreographer needs. Null where it has none.
        let own = unsafe { ndk_sys::AChoreographer_getInstance() };
        (!own.is_null()).then_some(Choreographer::AppThread)
    }

    /// Asks for the next refresh, and returns at once.
    fn post(&self, target: PostTarget) {
        match (self, target) {
            (Choreographer::MainThread(application), PostTarget::MainThread) => {
                post_on_main_thread(application.clone());
            }
            _ => post_on_app_thread(),
        }
    }
}

/// Registers the frame callback's `onVsync`, which it calls on the main thread, once for the
/// process, and answers whether it is registered: not in a package without the frame callback.
fn main_thread_is_heard(application: &Application) -> bool {
    static HEARD: OnceLock<bool> = OnceLock::new();
    *HEARD.get_or_init(|| {
        let method = [
            // SAFETY: `on_vsync` takes the arguments `(J)Z` names, and answers what it names, as a
            // static method's native function does.
            unsafe {
                NativeMethod::from_raw_parts(
                    jni_str!("onVsync"),
                    jni_str!("(J)Z"),
                    on_vsync as *mut c_void,
                )
            },
        ];
        // SAFETY: the method's function matches its signature, above.
        let registered = unsafe { application.register_native_methods(WAFT_VSYNC, &method) };
        if registered.is_err() {
            warn_to_log!(
                "waft: the display's refresh may come before its touches: the package has no {WAFT_VSYNC}"
            );
        }
        registered.is_ok()
    })
}

/// Has the main thread post Waft's frame callback to its choreographer, which
/// `Choreographer.getInstance` hands to that thread alone. Asked through the looper itself
/// (`main_thread.rs`) rather than a `Handler`, whose messages a view waiting to be laid out holds
/// up until the next refresh, the one asked for.
fn post_on_main_thread(application: Application) {
    crate::main_thread::run_on_main_thread(move || {
        let posted = application.with(|env, context| {
            let class = package_class(env, context, WAFT_VSYNC)?;
            env.call_static_method(&class, jni_str!("post"), jni_sig!("()V"), &[])
                .map(drop)
        });
        if let Err(error) = posted {
            application.clear_exception();
            warn_to_log!(
                "waft: main-thread vsync post failed, falling back to app-thread choreographer: {error}"
            );
            if FRAME_CALLBACK.post_failed() {
                wake_app_loop();
            }
        }
    });
}

/// What `WaftVsync.doFrame` hands on, on the main thread: a refresh whose vsync occurred at
/// `frame_time_nanos`, set down for the app's loop, which is woken. Answers whether the next one is
/// wanted.
extern "system" fn on_vsync<'local>(
    _env: EnvUnowned<'local>,
    _class: JClass<'local>,
    frame_time_nanos: jlong,
) -> jboolean {
    let wanted = FRAME_CALLBACK.called(frame_time_nanos);
    if wanted {
        wake_app_loop();
    }
    wanted
}

/// Posts the callback to the app's thread's choreographer, on that thread.
fn post_on_app_thread() {
    // SAFETY: the calling thread is the app's; returns null if it has no looper.
    let own = unsafe { ndk_sys::AChoreographer_getInstance() };
    if own.is_null() {
        return;
    }
    // SAFETY: `own` is a non-null choreographer for this thread, and `on_refresh` matches the
    // callback signature and ignores its userdata.
    unsafe {
        ndk_sys::AChoreographer_postFrameCallback64(own, Some(on_refresh), std::ptr::null_mut());
    }
}

/// One refresh of the display, on the app's thread, whose vsync occurred at `frame_time_nanos`. The
/// looper the loop waits on calls this, so the loop makes a pass after it without being woken.
extern "C" fn on_refresh(frame_time_nanos: i64, _data: *mut c_void) {
    if FRAME_CALLBACK.called(frame_time_nanos) {
        post_on_app_thread();
    }
}

/// The moment `nanos` on `CLOCK_MONOTONIC` is, as an `Instant`: as far before now as the clock
/// reads past it, and now for a moment the clock has not reached, as Flutter's Android waiter
/// clamps a frame time ahead of now (`VsyncWaiterAndroid::OnVsyncFromNDK`).
pub(crate) fn instant_of(nanos: i64) -> Instant {
    let now = Instant::now();
    let mut clock = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a plain read of a clock every Android has, into a `timespec` of this frame.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut clock) };
    let clock_nanos = i128::from(clock.tv_sec) * 1_000_000_000 + i128::from(clock.tv_nsec);
    let ago = u64::try_from(clock_nanos - i128::from(nanos)).unwrap_or(0);
    now.checked_sub(Duration::from_nanos(ago)).unwrap_or(now)
}
