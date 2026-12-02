//! Which scene session is a view's window: the persistent identifier UIKit keeps of a window, by
//! which iPadOS brings it forward, closes it for good and restores it at a later launch, while the
//! scene showing it connects and disconnects. A window of the app's own, one the app asked for or
//! one the platform gave, has one session for life, the one its scene connected with as the view
//! was made, and goes with it. The app's main window, Flutter's implicit view, which the app has
//! from launch, is the session marked as the main window's, which iPadOS keeps across launches,
//! whether a scene shows it or not: from launch where an earlier one marked it, else from the
//! first scene that connects as the main window; none once the user closed it for good, until the
//! next.
//!
//! The invariant a later editor could break: a window is its session from the first call, so the
//! app can close it or bring it forward while no scene shows it.

use std::cell::RefCell;

/// The session whose scenes show a view.
pub(crate) enum ViewSession {
    /// A window of the app's own: the session its scene connected with.
    Own(String),
    /// The app's main window: its session, while it has one.
    Main(RefCell<Option<String>>),
}

impl ViewSession {
    /// The app's main window, whose session is `session`, the one a launch before marked as it,
    /// where iPadOS still keeps it.
    pub(crate) fn main_window(session: Option<String>) -> ViewSession {
        ViewSession::Main(RefCell::new(session))
    }

    /// The session whose scenes show the view: its own, or the main window's while it has one.
    pub(crate) fn current(&self) -> Option<String> {
        match self {
            ViewSession::Own(session) => Some(session.clone()),
            ViewSession::Main(shown_by) => shown_by.borrow().clone(),
        }
    }

    /// The main window is `session` from now on; a window of its own keeps the session it was made
    /// with.
    #[cfg_attr(not(target_os = "ios"), allow(dead_code))]
    pub(crate) fn show_main_window_in(&self, session: String) {
        if let ViewSession::Main(shown_by) = self {
            *shown_by.borrow_mut() = Some(session);
        }
    }

    /// The view's session was closed for good: whether the view goes with it, as a window of its
    /// own does. The main window stays, with no session until the next scene that connects as it.
    pub(crate) fn closed_for_good(&self) -> bool {
        match self {
            ViewSession::Own(_) => true,
            ViewSession::Main(shown_by) => {
                *shown_by.borrow_mut() = None;
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_of_its_own_has_its_session_from_the_start() {
        let session = ViewSession::Own("restored".to_owned());

        assert_eq!(session.current().as_deref(), Some("restored"));
    }

    #[test]
    fn a_window_of_its_own_goes_with_its_session() {
        let session = ViewSession::Own("restored".to_owned());

        assert!(session.closed_for_good());
    }

    #[test]
    fn the_main_window_stays_once_its_session_is_closed_and_waits_for_the_next() {
        let session = ViewSession::main_window(Some("first".to_owned()));

        let goes = session.closed_for_good();

        assert_eq!((goes, session.current()), (false, None));
    }
}
