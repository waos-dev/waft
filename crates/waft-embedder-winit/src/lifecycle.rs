//! The application's lifecycle state, as Flutter's macOS embedder derives it from what the
//! system says of the application (`FlutterEngine.mm`'s `handleWillBecomeActive:`,
//! `handleWillResignActive:` and `handleDidChangeOcclusionState:`): resumed while it is active
//! and some of it is visible, inactive while it is visible behind another application, hidden
//! while none of it is visible. The embedder reports each state it enters to the client, and the
//! framework fills in the states between, as Flutter's `ServicesBinding` does.
//!
//! The application is more than this process's windows: a view the app added in a window it keeps
//! (`ViewDelegate::window`), as one another process shows, is as much in front or in sight as its
//! window is, which only the app knows and says.

use std::collections::BTreeSet;

use waft_embedder::{AppLifecycleState, ViewId};

/// What the system says of the application as a whole, which Flutter's macOS embedder hears
/// through its application delegate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    not(any(target_os = "macos", test)),
    expect(dead_code, reason = "only macOS says these")
)]
pub(crate) enum LifecycleNotice {
    /// The application is about to become active, with whether any of its windows is
    /// visible then: AppKit's `NSApplicationWillBecomeActiveNotification`.
    WillBecomeActive { any_window_visible: bool },
    /// The application is about to stop being active: `NSApplicationWillResignActiveNotification`.
    WillResignActive,
    /// Whether any part of the application is visible changed, and whether it is now:
    /// `NSApplicationDidChangeOcclusionStateNotification`.
    OcclusionChanged { visible: bool },
}

/// Whether the application is active and whether any of it is visible, Flutter's `_active` and
/// `_visible`: as the system says of this process, neither until it does, or as the app says of
/// the views it added in windows of its own, which the system may keep for another process.
#[derive(Default)]
pub(crate) struct AppLifecycle {
    process_active: bool,
    process_visible: bool,
    /// The added view that has the focus.
    focused_view: Option<ViewId>,
    /// The added views in sight.
    views_in_sight: BTreeSet<ViewId>,
}

impl AppLifecycle {
    /// The state `notice` puts the application in, which is reported whether or not it is the
    /// one it was in, as Flutter's embedder reports it.
    pub(crate) fn state_after(&mut self, notice: LifecycleNotice) -> AppLifecycleState {
        match notice {
            LifecycleNotice::WillBecomeActive { any_window_visible } => {
                self.process_active = true;
                // The application's occlusion state can be stale when it comes back to the
                // front (Flutter issue 155977), so a window ordered in counts as visible; a
                // minimized one is not.
                if any_window_visible {
                    self.process_visible = true;
                }
            }
            LifecycleNotice::WillResignActive => self.process_active = false,
            LifecycleNotice::OcclusionChanged { visible } => self.process_visible = visible,
        }
        self.state()
    }

    /// The added `view` gained the focus: the state that puts the application in, if another.
    pub(crate) fn view_focused(&mut self, view: ViewId) -> Option<AppLifecycleState> {
        self.changed_by(|this| this.focused_view = Some(view))
    }

    /// `view` lost the focus: the state that puts the application in, if another. A view another
    /// one took the focus from changes nothing.
    pub(crate) fn view_unfocused(&mut self, view: ViewId) -> Option<AppLifecycleState> {
        self.changed_by(|this| {
            this.focused_view.take_if(|focused| *focused == view);
        })
    }

    /// The added `view` came into sight: the state that puts the application in, if another.
    pub(crate) fn view_shown(&mut self, view: ViewId) -> Option<AppLifecycleState> {
        self.changed_by(|this| {
            this.views_in_sight.insert(view);
        })
    }

    /// `view` went out of sight: the state that puts the application in, if another.
    pub(crate) fn view_hidden(&mut self, view: ViewId) -> Option<AppLifecycleState> {
        self.changed_by(|this| {
            this.views_in_sight.remove(&view);
        })
    }

    /// `view` was removed: the state that puts the application in, if another.
    pub(crate) fn view_removed(&mut self, view: ViewId) -> Option<AppLifecycleState> {
        self.changed_by(|this| {
            this.view_unfocused(view);
            this.view_hidden(view);
        })
    }

    fn changed_by(&mut self, change: impl FnOnce(&mut Self)) -> Option<AppLifecycleState> {
        let before = self.state();
        change(self);
        let after = self.state();
        (after != before).then_some(after)
    }

    fn state(&self) -> AppLifecycleState {
        let active = self.process_active || self.focused_view.is_some();
        let visible = self.process_visible || !self.views_in_sight.is_empty();
        match (visible, active) {
            (true, true) => AppLifecycleState::Resumed,
            (true, false) => AppLifecycleState::Inactive,
            (false, _) => AppLifecycleState::Hidden,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHOWN: LifecycleNotice = LifecycleNotice::OcclusionChanged { visible: true };
    const COVERED_ALL_OVER: LifecycleNotice = LifecycleNotice::OcclusionChanged { visible: false };
    const TO_THE_FRONT: LifecycleNotice = LifecycleNotice::WillBecomeActive {
        any_window_visible: true,
    };

    #[test]
    fn an_application_in_front_and_visible_is_resumed() {
        let mut lifecycle = AppLifecycle::default();
        assert_eq!(
            lifecycle.state_after(TO_THE_FRONT),
            AppLifecycleState::Resumed
        );
        assert_eq!(lifecycle.state_after(SHOWN), AppLifecycleState::Resumed);
    }

    #[test]
    fn an_application_behind_another_is_inactive_while_it_is_visible() {
        let mut lifecycle = AppLifecycle::default();
        lifecycle.state_after(TO_THE_FRONT);
        assert_eq!(
            lifecycle.state_after(LifecycleNotice::WillResignActive),
            AppLifecycleState::Inactive
        );
        assert_eq!(
            lifecycle.state_after(COVERED_ALL_OVER),
            AppLifecycleState::Hidden
        );
        assert_eq!(lifecycle.state_after(SHOWN), AppLifecycleState::Inactive);
    }

    #[test]
    fn an_application_none_of_which_is_visible_is_hidden_even_in_front() {
        let mut lifecycle = AppLifecycle::default();
        lifecycle.state_after(COVERED_ALL_OVER);
        assert_eq!(
            lifecycle.state_after(LifecycleNotice::WillBecomeActive {
                any_window_visible: false,
            }),
            AppLifecycleState::Hidden
        );
        assert_eq!(
            lifecycle.state_after(LifecycleNotice::WillResignActive),
            AppLifecycleState::Hidden
        );
    }

    #[test]
    fn a_window_ordered_in_counts_as_visible_when_the_application_comes_to_the_front() {
        let mut lifecycle = AppLifecycle::default();
        lifecycle.state_after(COVERED_ALL_OVER);
        assert_eq!(
            lifecycle.state_after(TO_THE_FRONT),
            AppLifecycleState::Resumed
        );
    }

    const VIEW: ViewId = ViewId(1);
    const OTHER_VIEW: ViewId = ViewId(2);

    /// An application behind another one, its own windows covered all over, with [`VIEW`] added
    /// and in sight.
    fn covered_with_a_view_in_sight() -> AppLifecycle {
        let mut lifecycle = AppLifecycle::default();
        lifecycle.state_after(TO_THE_FRONT);
        lifecycle.view_shown(VIEW);
        lifecycle.state_after(LifecycleNotice::WillResignActive);
        lifecycle.state_after(COVERED_ALL_OVER);
        lifecycle
    }

    #[test]
    fn an_added_view_with_the_focus_keeps_an_application_behind_another_resumed() {
        let mut lifecycle = covered_with_a_view_in_sight();
        assert_eq!(
            lifecycle.view_focused(VIEW),
            Some(AppLifecycleState::Resumed)
        );
        assert_eq!(
            lifecycle.state_after(LifecycleNotice::WillResignActive),
            AppLifecycleState::Resumed
        );
    }

    #[test]
    fn an_added_view_in_sight_without_the_focus_keeps_a_covered_application_inactive() {
        let mut lifecycle = covered_with_a_view_in_sight();
        lifecycle.view_focused(VIEW);
        assert_eq!(
            lifecycle.view_unfocused(VIEW),
            Some(AppLifecycleState::Inactive)
        );
        assert_eq!(lifecycle.view_hidden(VIEW), Some(AppLifecycleState::Hidden));
    }

    #[test]
    fn an_application_whose_added_view_was_removed_is_what_its_own_windows_are() {
        let mut lifecycle = covered_with_a_view_in_sight();
        lifecycle.view_focused(VIEW);
        assert_eq!(
            lifecycle.view_removed(VIEW),
            Some(AppLifecycleState::Hidden)
        );
        assert_eq!(lifecycle.state_after(SHOWN), AppLifecycleState::Inactive);
    }

    #[test]
    fn an_added_view_losing_the_focus_late_leaves_it_to_the_one_that_gained_it() {
        let mut lifecycle = covered_with_a_view_in_sight();
        lifecycle.view_focused(VIEW);
        lifecycle.view_focused(OTHER_VIEW);
        assert_eq!(lifecycle.view_unfocused(VIEW), None);
        assert_eq!(lifecycle.state(), AppLifecycleState::Resumed);
    }

    #[test]
    fn an_added_view_changes_nothing_of_an_application_in_front() {
        let mut lifecycle = AppLifecycle::default();
        lifecycle.state_after(TO_THE_FRONT);
        assert_eq!(lifecycle.view_shown(VIEW), None);
        assert_eq!(lifecycle.view_focused(VIEW), None);
        assert_eq!(lifecycle.view_removed(VIEW), None);
    }
}
