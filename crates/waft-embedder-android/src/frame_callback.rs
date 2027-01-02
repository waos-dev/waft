//! The frame callback the display's refreshes arrive by (`vsync.rs`), as the thread it is called on
//! and the app's thread share it: whether it is posted, whether refreshes are wanted, and the
//! refresh the app's thread has not served yet.
//!
//! A choreographer calls a posted callback once, so each call is answered whether to post it again
//! ([`FrameCallback::called`]). It is called on Android's main thread, while the app's thread pauses
//! and resumes it, and neither waits for the other: the lock is held for a few assignments, never
//! across a call into Java or the framework.
//!
//! The invariant a later editor will break: however the two threads interleave, one callback is
//! posted while refreshes are wanted, and never two. So whether it is posted and whether it is
//! wanted change under one lock, and whoever is answered `true` posts it. A callback still posted
//! when refreshes pause is not taken back: its call lets it go, unless they resumed before.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Which choreographer a caller should post to when [`FrameCallback::resume`] asks for one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PostTarget {
    /// Android's main thread's choreographer (`rs.waft.WaftVsync`).
    MainThread,
    /// The app's thread's own `AChoreographer`, used after a main-thread post fails.
    AppThread,
}

/// A frame callback, paused and not posted at first.
pub(crate) struct FrameCallback {
    state: Mutex<State>,
}

struct State {
    /// Whether the callback is posted, or whoever was answered `Some(_)` is about to post it.
    posted: bool,
    /// Whether no refresh is wanted.
    paused: bool,
    /// Whether posting on the main thread has failed, so future posts stay on the app's thread.
    fallback: bool,
    /// The frame time of the latest refresh, until the app's thread takes it.
    refreshed: Option<i64>,
}

impl FrameCallback {
    pub(crate) const fn new() -> FrameCallback {
        FrameCallback {
            state: Mutex::new(State {
                posted: false,
                paused: true,
                fallback: false,
                refreshed: None,
            }),
        }
    }

    /// Refreshes are wanted from now on. Answers where the caller is to post the callback, or
    /// `None` while one is posted already.
    #[must_use]
    pub(crate) fn resume(&self) -> Option<PostTarget> {
        let mut state = self.locked();
        state.paused = false;
        if std::mem::replace(&mut state.posted, true) {
            return None;
        }
        Some(if state.fallback {
            PostTarget::AppThread
        } else {
            PostTarget::MainThread
        })
    }

    /// No refresh is wanted from now on, one not taken yet among them.
    pub(crate) fn pause(&self) {
        let mut state = self.locked();
        state.paused = true;
        state.refreshed = None;
    }

    /// Posting on the main thread failed: releases the reservation and switches to the app's
    /// thread's choreographer for the rest of the process. Answers whether refreshes are still
    /// wanted, so the caller should wake the app's loop to post on its own thread.
    #[must_use]
    pub(crate) fn post_failed(&self) -> bool {
        let mut state = self.locked();
        state.posted = false;
        state.fallback = true;
        !state.paused
    }

    /// Whether posting has fallen back to the app's thread's choreographer.
    pub(crate) fn is_fallback(&self) -> bool {
        self.locked().fallback
    }

    /// If a main-thread post failed while refreshes are still wanted, reserves the callback for
    /// the app's thread and answers `true` so the caller posts on its own `AChoreographer`.
    #[must_use]
    pub(crate) fn take_fallback_post(&self) -> bool {
        let mut state = self.locked();
        if state.fallback && !state.paused && !state.posted {
            state.posted = true;
            true
        } else {
            false
        }
    }

    /// The callback was called for the refresh at `frame_time`, which replaces one the app's thread
    /// has not taken. Answers whether refreshes are wanted, and so whether the caller is to post the
    /// callback again.
    #[must_use]
    pub(crate) fn called(&self, frame_time: i64) -> bool {
        let mut state = self.locked();
        if state.paused {
            state.posted = false;
            return false;
        }
        state.refreshed = Some(frame_time);
        true
    }

    /// Whether the app's loop has work from the display signal: either a refresh not yet taken or
    /// a failed main-thread post that needs posting on the app's thread.
    pub(crate) fn has_refreshed(&self) -> bool {
        let state = self.locked();
        state.refreshed.is_some() || (state.fallback && !state.paused && !state.posted)
    }

    /// The frame time of the latest refresh, if the display refreshed since the last call.
    pub(crate) fn take_refresh(&self) -> Option<i64> {
        self.locked().refreshed.take()
    }

    fn locked(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A callback posted for the first time.
    fn posted() -> FrameCallback {
        let callback = FrameCallback::new();
        assert_eq!(callback.resume(), Some(PostTarget::MainThread));
        callback
    }

    #[test]
    fn resuming_again_posts_no_second_callback() {
        let callback = posted();
        assert_eq!(callback.resume(), None);
    }

    #[test]
    fn a_refresh_is_taken_once() {
        let callback = posted();
        assert!(callback.called(8));
        assert!(callback.has_refreshed());
        assert_eq!(callback.take_refresh(), Some(8));
        assert!(!callback.has_refreshed());
        assert_eq!(callback.take_refresh(), None);
    }

    #[test]
    fn refreshes_during_a_slow_frame_leave_the_latest() {
        let callback = posted();
        assert!(callback.called(8));
        assert!(callback.called(16));
        assert!(callback.called(24));
        assert_eq!(callback.take_refresh(), Some(24));
        assert_eq!(callback.take_refresh(), None);
    }

    #[test]
    fn a_callback_called_after_a_pause_is_let_go() {
        let callback = posted();
        callback.pause();
        assert!(!callback.called(8));
        assert!(!callback.has_refreshed());
        assert_eq!(
            callback.resume(),
            Some(PostTarget::MainThread),
            "it is posted afresh"
        );
    }

    #[test]
    fn resuming_before_the_posted_callback_is_called_goes_on_with_it() {
        let callback = posted();
        callback.pause();
        assert_eq!(callback.resume(), None);
        assert!(callback.called(8));
        assert_eq!(callback.take_refresh(), Some(8));
    }

    #[test]
    fn a_pause_drops_the_refresh_not_taken() {
        let callback = posted();
        assert!(callback.called(8));
        callback.pause();
        assert_eq!(callback.resume(), None);
        assert_eq!(callback.take_refresh(), None);
    }

    #[test]
    fn a_failed_post_switches_to_the_app_thread_without_wedging() {
        let callback = posted();
        assert!(callback.post_failed());
        assert!(callback.is_fallback());
        assert!(callback.has_refreshed());
        assert!(callback.take_fallback_post());
        assert!(!callback.take_fallback_post());
        assert!(!callback.has_refreshed());

        // Subsequent pause/resume (and Drop/start) stay on the app thread cleanly.
        callback.pause();
        assert!(!callback.called(16));
        assert_eq!(callback.resume(), Some(PostTarget::AppThread));
    }

    #[test]
    fn a_failed_post_after_a_pause_wakes_nothing_and_recovers_on_resume() {
        let callback = posted();
        callback.pause();
        assert!(!callback.post_failed());
        assert!(!callback.has_refreshed());
        assert!(!callback.take_fallback_post());
        assert_eq!(callback.resume(), Some(PostTarget::AppThread));
    }

    /// Each operation is whole under the lock, so the two threads' interleavings are the orders of
    /// the operations, including an asynchronous posting failure and fallback takeover.
    #[test]
    fn one_callback_is_posted_while_refreshes_are_wanted_in_every_order() {
        const LENGTH: u32 = 7;
        for order in 0..4_u32.pow(LENGTH) {
            let callback = FrameCallback::new();
            let mut queued_main = 0_u32;
            let mut posted = 0_u32;
            let mut wanted = false;
            for step in 0..LENGTH {
                match order / 4_u32.pow(step) % 4 {
                    0 => {
                        wanted = true;
                        match callback.resume() {
                            Some(PostTarget::MainThread) => queued_main += 1,
                            Some(PostTarget::AppThread) => posted += 1,
                            None => {}
                        }
                    }
                    1 => {
                        wanted = false;
                        callback.pause();
                    }
                    2 => {
                        // A queued main-thread post either succeeds (becomes posted) or fails
                        // (switches to fallback, which the app loop then posts on its own thread).
                        if queued_main > 0 {
                            queued_main -= 1;
                            if step % 2 == 0 {
                                let should_wake = callback.post_failed();
                                assert_eq!(should_wake, wanted);
                                if callback.take_fallback_post() {
                                    posted += 1;
                                }
                            } else {
                                posted += 1;
                            }
                        }
                    }
                    _ => {
                        // A choreographer calls only a callback that is posted.
                        if posted > 0 {
                            posted -= 1;
                            if callback.called(i64::from(step)) {
                                posted += 1;
                            }
                        }
                    }
                }
                let in_flight = queued_main + posted;
                assert!(in_flight <= 1, "order {order}, step {step}: posted twice");
                assert!(
                    !wanted || in_flight == 1,
                    "order {order}, step {step}: wanted and not posted"
                );
            }
        }
    }
}
