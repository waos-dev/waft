//! Which scene session is a view's window: the persistent identifier UIKit keeps of a window, by
//! which iPadOS brings it forward, closes it for good and restores it at a later launch, while the
//! scene showing it connects and disconnects. A window of the app's own, one the app asked for or
//! one the platform gave, has one session for life, the one its scene connected with as the view
//! was made, and goes with it. The app's main window, Flutter's implicit view, which the app has
//! from launch, has a session only while a scene shows it as the main window: none before the
//! first, and none again once the user closed it for good, until the next scene that connects as
//! the main window shows it.
//!
//! The invariant a later editor could break: a window of its own is made with its session, so the
//! app, which hears of a view once it is made, can close it or bring it forward from the first
//! call.

use std::cell::RefCell;

/// The session whose scenes show a view.
pub(crate) enum ViewSession {
    /// A window of the app's own: the session its scene connected with.
    Own(String),
    /// The app's main window: the session of the scene showing it, while one does.
    Main(RefCell<Option<String>>),
}

impl ViewSession {
    /// The app's main window, which no scene shows yet.
    pub(crate) fn main_window() -> ViewSession {
        ViewSession::Main(RefCell::new(None))
    }

    /// The session whose scenes show the view: its own, or the main window's while a scene shows
    /// it.
    pub(crate) fn current(&self) -> Option<String> {
        match self {
            ViewSession::Own(session) => Some(session.clone()),
            ViewSession::Main(shown_by) => shown_by.borrow().clone(),
        }
    }

    /// The main window is shown by `session`'s scenes from now on; a window of its own keeps the
    /// session it was made with.
    pub(crate) fn show_main_window_in(&self, session: String) {
        if let ViewSession::Main(shown_by) = self {
            *shown_by.borrow_mut() = Some(session);
        }
    }

    /// The view's session was closed for good: whether the view goes with it, as a window of its
    /// own does. The main window stays, shown by no scene until the next connects as it.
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
    fn the_main_window_has_a_session_only_while_a_scene_shows_it() {
        let session = ViewSession::main_window();
        let before = session.current();
        session.show_main_window_in("first".to_owned());
        let shown = session.current();

        assert_eq!((before, shown.as_deref()), (None, Some("first")));
    }

    #[test]
    fn the_main_window_stays_once_its_session_is_closed_and_waits_for_the_next() {
        let session = ViewSession::main_window();
        session.show_main_window_in("first".to_owned());

        let goes = session.closed_for_good();

        assert_eq!((goes, session.current()), (false, None));
    }
}
