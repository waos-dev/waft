//! iOS host: UIKit's application and scenes, one view of the app's in each scene's window, shaped
//! as Flutter's iOS embedding is (`FlutterAppDelegate`, `FlutterSceneDelegate`,
//! `FlutterViewController`).
//!
//! [`IosEmbedder::run`] hands the process to `UIApplicationMain` with Waft's application delegate
//! (`app_delegate`), which starts the app as the launch finishes, with Flutter's implicit view and
//! no window for it yet. UIKit then connects the app's scenes, each through Waft's scene delegate
//! (`scene_delegate`), as the `UIApplicationSceneManifest` cargo waft writes names it; each scene
//! gets a window whose root view controller shows one view of the app's (`view_controller`,
//! `ui_view`): the implicit view in the app's main window, and on an iPad that has more than one
//! window a view the app asked for in the scene its request made (`view_requests`,
//! `scene_sessions`), each in a window the app manages (`scene_window`). A view outlives its
//! scene's connection: UIKit disconnects a scene in the background and connects it again later, and
//! the view's tree and last picture wait for it (`views`).
//!
//! What UIKit tells a delegate, a view controller, a view or a notice's observer is handed to the
//! host as a [`host::HostEvent`] and served there, one at a time, on the main thread, where the
//! client is called (`host`). The host serves each at once when UIKit calls from its own loop, so a
//! resize draws its frame before UIKit commits the new size, and queues one UIKit calls back while
//! the host is serving another, so the client is never entered twice. Frames are drawn at the
//! display link's ticks (`display_link`), into a `CAMetalLayer` of each view's own beneath which its
//! scenes place their composition layers (`picture`); what the platform hands the app is the
//! platform's (`platform`), with what macOS shares from `waft-embedder-apple`.
//!
//! Elsewhere the crate still builds, with no host in it, so the workspace's tests cover the
//! reckonings that need no UIKit on any machine.

// Proving the GPU device `Send`, to wait on it off the main thread, walks a type graph deeper
// than the default limit.
#![cfg_attr(target_os = "ios", recursion_limit = "256")]

#[cfg(any(target_os = "ios", test))]
mod keyboard_inset;
#[cfg(any(target_os = "ios", test))]
mod keys;
#[cfg(any(target_os = "ios", test))]
mod lifecycle;
#[cfg(any(target_os = "ios", test))]
mod metrics;
#[cfg(any(target_os = "ios", test))]
mod view_requests;
#[cfg(any(target_os = "ios", test))]
mod view_session;

#[cfg(target_os = "ios")]
mod app_delegate;
#[cfg(target_os = "ios")]
mod display_link;
#[cfg(target_os = "ios")]
mod embedder;
#[cfg(target_os = "ios")]
mod file_dialogs;
#[cfg(target_os = "ios")]
mod gpu;
#[cfg(target_os = "ios")]
mod host;
#[cfg(target_os = "ios")]
mod keyboard_notices;
#[cfg(target_os = "ios")]
mod layout_regions;
#[cfg(target_os = "ios")]
mod open_requests;
#[cfg(target_os = "ios")]
mod opener;
#[cfg(target_os = "ios")]
mod pasteboard;
#[cfg(target_os = "ios")]
mod picture;
#[cfg(target_os = "ios")]
mod platform;
#[cfg(target_os = "ios")]
mod presses;
#[cfg(target_os = "ios")]
mod scene_delegate;
#[cfg(target_os = "ios")]
mod scene_sessions;
#[cfg(target_os = "ios")]
mod scene_window;
#[cfg(target_os = "ios")]
mod text_input;
#[cfg(target_os = "ios")]
mod touches;
#[cfg(target_os = "ios")]
mod ui_view;
#[cfg(target_os = "ios")]
mod view;
#[cfg(target_os = "ios")]
mod view_controller;
#[cfg(target_os = "ios")]
mod views;
#[cfg(target_os = "ios")]
mod vsync_waiter;
#[cfg(target_os = "ios")]
mod wakes;

#[cfg(target_os = "ios")]
pub use embedder::IosEmbedder;

/// The text field and what the host hears of it, without the host, for the tests that run in the
/// simulator, which drive the field on the main thread themselves, as UIKit needs. Not an API.
#[cfg(all(target_os = "ios", feature = "test-support"))]
#[doc(hidden)]
pub mod test_support {
    use objc2::rc::Retained;
    use objc2::runtime::Sel;
    use objc2::{MainThreadMarker, msg_send, sel};
    use objc2_foundation::{NSRange, NSString};
    use objc2_ui_kit::{UIKeyInput, UIPasteboard, UITextInput};
    use waft_embedder::{
        TextEditingValue, TextInputAction, TextInputClientId, TextInputConfiguration, ViewId,
    };

    use crate::host::{HostEvent, take_waiting};
    use crate::text_input::field::WaftTextField;
    use crate::text_input::traits::Traits;

    /// What the framework would hear of a field.
    #[derive(Debug, PartialEq)]
    pub enum Heard {
        Edited(TextEditingValue),
        Action(TextInputAction),
        Closed,
    }

    /// A field of client 0 of the view numbered 0, in no `UIView`.
    pub struct Field(Retained<WaftTextField>);

    impl Field {
        pub fn new(main_thread: MainThreadMarker) -> Field {
            take_waiting();
            Field(WaftTextField::new(
                main_thread,
                ViewId(0),
                TextInputClientId(0),
            ))
        }

        /// The field as a new client's, configured with `configuration`.
        pub fn configure(&self, configuration: &TextInputConfiguration) {
            self.0.configure(Traits::of(configuration));
        }

        /// Updates the active field's configuration in place.
        pub fn update_config(&self, configuration: &TextInputConfiguration) {
            self.0.update_traits(Traits::of(configuration));
        }

        pub fn set_state(&self, value: &TextEditingValue) {
            self.0.set_text_input_state(value);
        }

        pub fn insert_text(&self, text: &str) {
            self.0.insertText(&NSString::from_str(text));
        }

        pub fn set_marked_text(&self, text: &str, selected: NSRange) {
            self.0
                .setMarkedText_selectedRange(Some(&NSString::from_str(text)), selected);
        }

        pub fn delete_backward(&self) {
            self.0.deleteBackward();
        }

        /// Whether a new line typed now goes in.
        pub fn takes_new_line(&self) -> bool {
            let range = self.0.selectedTextRange().expect("a selection");
            self.0
                .shouldChangeTextInRange_replacementText(&range, &NSString::from_str("\n"))
        }

        pub fn selected_text(&self) -> String {
            let range = self.0.selectedTextRange().expect("a selection");
            self.0
                .textInRange(&range)
                .map(|text| text.to_string())
                .unwrap_or_default()
        }

        pub fn can_paste(&self) -> bool {
            self.can_perform(sel!(paste:))
        }

        pub fn can_copy(&self) -> bool {
            self.can_perform(sel!(copy:))
        }

        pub fn can_cut(&self) -> bool {
            self.can_perform(sel!(cut:))
        }

        pub fn can_select_all(&self) -> bool {
            self.can_perform(sel!(selectAll:))
        }

        pub fn paste(&self) {
            #[allow(unsafe_code)]
            unsafe {
                let _: () = msg_send![&*self.0, paste: Option::<&objc2::runtime::AnyObject>::None];
            }
        }

        pub fn copy(&self) {
            #[allow(unsafe_code)]
            unsafe {
                let _: () = msg_send![&*self.0, copy: Option::<&objc2::runtime::AnyObject>::None];
            }
        }

        pub fn cut(&self) {
            #[allow(unsafe_code)]
            unsafe {
                let _: () = msg_send![&*self.0, cut: Option::<&objc2::runtime::AnyObject>::None];
            }
        }

        pub fn select_all(&self) {
            #[allow(unsafe_code)]
            unsafe {
                let _: () =
                    msg_send![&*self.0, selectAll: Option::<&objc2::runtime::AnyObject>::None];
            }
        }

        pub fn set_pasteboard_text(text: Option<&str>) {
            #[allow(unsafe_code)]
            unsafe {
                let text = text.map(NSString::from_str);
                UIPasteboard::generalPasteboard().setString(text.as_deref());
            }
        }

        pub fn pasteboard_text() -> Option<String> {
            #[allow(unsafe_code)]
            unsafe {
                UIPasteboard::generalPasteboard()
                    .string()
                    .map(|text| text.to_string())
            }
        }

        fn can_perform(&self, action: Sel) -> bool {
            #[allow(unsafe_code)]
            unsafe {
                msg_send![
                    &*self.0,
                    canPerformAction: action,
                    withSender: Option::<&objc2::runtime::AnyObject>::None
                ]
            }
        }
    }

    /// What the framework would have heard since the last look.
    pub fn heard() -> Vec<Heard> {
        take_waiting()
            .into_iter()
            .filter_map(|event| match event {
                HostEvent::TextEdited(.., value) => Some(Heard::Edited(value)),
                HostEvent::TextInputAction(.., action) => Some(Heard::Action(action)),
                HostEvent::TextInputClosed(..) => Some(Heard::Closed),
                _ => None,
            })
            .collect()
    }
}
#[cfg(target_os = "ios")]
pub use platform::IosPlatform;
