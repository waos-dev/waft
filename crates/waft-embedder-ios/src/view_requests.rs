//! Asking for a view on an iPad (`Platform::request_view`): a window scene of its own, which UIKit
//! makes for the user activity the request hands it, as Android starts a document activity whose
//! intent carries the request (`waft-embedder-android`'s `view_requests.rs`); the scene arrives
//! later as the view, carrying the request's number and the view's initial data.
//!
//! The activity's `userInfo` is the request: its number, the process that made it and the view's
//! initial data. The scene's session keeps the initial data in its own `userInfo`, which UIKit
//! keeps with the session, so a window iPadOS restores at a later launch arrives with it again. A
//! scene is told apart so, as it connects:
//!
//! - one whose session showed a view in this run is that view again, never an arrival here;
//! - one whose activity names this process and a request still waiting is that request's view;
//! - one whose activity or session marks a window the app asked for otherwise, as a window an
//!   earlier run asked for and iPadOS restores, is a view the platform gave, carrying the initial
//!   data it was asked for with;
//! - any other is the app's main window where the app has none, its session marked as the main
//!   window's from then on, and otherwise a view the platform gave with no initial data, as for a
//!   window the user opens themselves.
//!
//! A request is answered once: the invariant a later editor will break is that the request leaves
//! [`ViewRequests`] as its view arrives, so no second scene carrying the same activity is told as
//! the same request.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use waft_embedder::{RequestId, WindowConfig};

/// The type of the user activity a request hands UIKit.
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
pub(crate) const ACTIVITY_TYPE: &str = "rs.waft.view";

/// The keys of what an activity and a session carry.
const REQUEST: &str = "rs.waft.request";
const PROCESS: &str = "rs.waft.process";
const INITIAL_DATA: &str = "rs.waft.initial_data";
/// A session's mark that its scene shows a window the app asked for, which is never the main one.
const WINDOW: &str = "rs.waft.window";
/// A session's mark that it is the app's main window, which iPadOS keeps across launches, so a
/// later launch knows its main window before any scene shows it.
const MAIN_WINDOW: &str = "rs.waft.main_window";

/// What a user activity's or a session's `userInfo` carries, by key: its strings, the plist type
/// UIKit keeps of a session.
pub(crate) type Carried = BTreeMap<String, String>;

/// The requests for views whose scenes have not connected.
pub(crate) struct ViewRequests {
    /// This run of the app, which a request's activity names, so a window an earlier run asked for
    /// is not taken for a request of this one with the same number.
    process: String,
    /// The number the next request takes.
    next: Cell<u64>,
    /// The title of the window each request still waiting asked for, the one thing of a window
    /// an iPad's app decides; the system places and sizes the rest.
    waiting: RefCell<BTreeMap<RequestId, String>>,
}

/// What a scene that connects for no view of this run arrives as.
#[derive(Debug, PartialEq)]
pub(crate) enum Arrival {
    /// The view a request asked for, in a window titled `title`, with `initial_data`.
    Requested {
        request: RequestId,
        title: String,
        initial_data: Option<String>,
    },
    /// A window the app asked for that no request of this run waits on, which the platform gives
    /// the app with the initial data it was asked for with.
    Given { initial_data: Option<String> },
    /// The app's main window, which carries nothing.
    Main,
}

impl ViewRequests {
    /// The requests of the run `process` names.
    pub(crate) fn new(process: String) -> ViewRequests {
        ViewRequests {
            process,
            next: Cell::new(1),
            waiting: RefCell::new(BTreeMap::new()),
        }
    }

    /// A new request for a view in a window like `config`, with `initial_data`: its number, and
    /// what the user activity that asks UIKit for its scene carries.
    pub(crate) fn request(
        &self,
        config: WindowConfig,
        initial_data: Option<String>,
    ) -> (RequestId, Carried) {
        let request = RequestId(self.next.get());
        self.next.set(request.0 + 1);
        self.waiting.borrow_mut().insert(request, config.title);
        let mut carried = Carried::new();
        carried.insert(REQUEST.to_owned(), request.0.to_string());
        carried.insert(PROCESS.to_owned(), self.process.clone());
        if let Some(initial_data) = initial_data {
            carried.insert(INITIAL_DATA.to_owned(), initial_data);
        }
        (request, carried)
    }

    /// The request numbered `request` got no scene: it waits no more.
    #[cfg_attr(not(target_os = "ios"), allow(dead_code))]
    pub(crate) fn failed(&self, request: RequestId) {
        self.waiting.borrow_mut().remove(&request);
    }

    /// What a scene arrives as that connects for no view of this run, carrying `activity`, its
    /// connection's user activity of [`ACTIVITY_TYPE`], and `session`, its session's `userInfo`;
    /// the request it answers waits no more.
    pub(crate) fn arrival(&self, activity: &Carried, session: &Carried) -> Arrival {
        let initial_data = activity
            .get(INITIAL_DATA)
            .or_else(|| session.get(INITIAL_DATA))
            .cloned();
        if let Some((request, title)) = self.waiting_for(activity) {
            return Arrival::Requested {
                request,
                title,
                initial_data,
            };
        }
        if activity.contains_key(REQUEST) || session.contains_key(WINDOW) {
            return Arrival::Given { initial_data };
        }
        Arrival::Main
    }

    /// The request `activity` names, taken from those waiting, if this run made it.
    fn waiting_for(&self, activity: &Carried) -> Option<(RequestId, String)> {
        if activity.get(PROCESS) != Some(&self.process) {
            return None;
        }
        let request = RequestId(activity.get(REQUEST)?.parse().ok()?);
        let title = self.waiting.borrow_mut().remove(&request)?;
        Some((request, title))
    }
}

/// What the session of the app's main window keeps: its mark as the main window's.
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
pub(crate) fn main_window_info() -> Carried {
    Carried::from([(MAIN_WINDOW.to_owned(), "1".to_owned())])
}

/// Whether a session keeping `kept` is the app's main window.
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
pub(crate) fn is_main_window(kept: &Carried) -> bool {
    kept.contains_key(MAIN_WINDOW)
}

/// What the session of a window the app asked for keeps, so the window arrives with its initial
/// data again when iPadOS restores it at a later launch.
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
pub(crate) fn session_info(initial_data: Option<&str>) -> Carried {
    let mut carried = Carried::new();
    carried.insert(WINDOW.to_owned(), "1".to_owned());
    if let Some(initial_data) = initial_data {
        carried.insert(INITIAL_DATA.to_owned(), initial_data.to_owned());
    }
    carried
}

/// This run of the app, told apart from every other: its process and when it started.
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
pub(crate) fn this_run() -> String {
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{}-{started}", std::process::id())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titled(title: &str) -> WindowConfig {
        WindowConfig {
            title: title.to_owned(),
            ..WindowConfig::default()
        }
    }

    #[test]
    fn a_request_arrives_as_its_view_through_the_activity_it_carries() {
        let requests = ViewRequests::new("run".to_owned());
        let (request, carried) = requests.request(titled("Two"), Some("2".to_owned()));

        let arrival = requests.arrival(&carried, &Carried::new());

        assert_eq!(
            arrival,
            Arrival::Requested {
                request,
                title: "Two".to_owned(),
                initial_data: Some("2".to_owned()),
            }
        );
    }

    #[test]
    fn a_request_is_answered_once() {
        let requests = ViewRequests::new("run".to_owned());
        let (_, carried) = requests.request(titled("Two"), Some("2".to_owned()));
        requests.arrival(&carried, &Carried::new());

        let again = requests.arrival(&carried, &Carried::new());

        assert_eq!(
            again,
            Arrival::Given {
                initial_data: Some("2".to_owned())
            }
        );
    }

    #[test]
    fn a_request_that_failed_waits_no_more() {
        let requests = ViewRequests::new("run".to_owned());
        let (request, carried) = requests.request(titled("Two"), None);
        requests.failed(request);

        let arrival = requests.arrival(&carried, &Carried::new());

        assert_eq!(arrival, Arrival::Given { initial_data: None });
    }

    #[test]
    fn a_window_an_earlier_run_asked_for_arrives_as_one_the_platform_gave() {
        let earlier = ViewRequests::new("earlier".to_owned());
        let (_, carried) = earlier.request(titled("Three"), Some("3".to_owned()));
        let now = ViewRequests::new("now".to_owned());
        now.request(titled("Mine"), None);

        let arrival = now.arrival(&carried, &Carried::new());

        assert_eq!(
            arrival,
            Arrival::Given {
                initial_data: Some("3".to_owned())
            }
        );
    }

    #[test]
    fn a_window_restored_with_its_session_arrives_with_its_initial_data() {
        let requests = ViewRequests::new("now".to_owned());

        let arrival = requests.arrival(&Carried::new(), &session_info(Some("4")));

        assert_eq!(
            arrival,
            Arrival::Given {
                initial_data: Some("4".to_owned())
            }
        );
    }

    #[test]
    fn a_scene_carrying_nothing_is_the_main_window() {
        let requests = ViewRequests::new("now".to_owned());

        let arrival = requests.arrival(&Carried::new(), &Carried::new());

        assert_eq!(arrival, Arrival::Main);
    }
}
