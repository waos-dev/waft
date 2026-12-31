//! What a window's view asks of the system ([`ViewDelegate`]): the input methods of its window
//! (`text_input.rs`), the cursor, which it sets on its window at once (`mouse_cursor.rs`), and the
//! focus, which the event loop gives the view's window (`view_focus.rs`) on a turn of its own, since
//! a focus request is made inside the framework's call (`app_requests.rs`).
//!
//! The window's code makes the delegate with the view and holds it beside the view's window, as an
//! app holds the delegate of a view it adds: keys and input methods arrive at the window, and the
//! loop hands them to the delegate's text input.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Weak};

use waft_embedder::{
    KeyData, SystemMouseCursorKind, TextEditingValue, TextInputClientId, TextInputHost,
    ViewDelegate, ViewFocusDirection, ViewFocusEvent, ViewFocusState, ViewId,
};
use winit::event::{Ime, KeyEvent};
use winit::keyboard::ModifiersState;
use winit::window::Window;

use crate::app_requests::{AppRequest, AppRequests, WindowRequest};
use crate::mouse_cursor;
use crate::os::System;
use crate::os::capabilities::NativeMenus;
use crate::text_input::{TextInput, Typed};

/// The delegate of one window's view.
pub(crate) struct WindowViewDelegate {
    view: ViewId,
    /// The view's window, held weakly: the delegate of a view with no window, before its window
    /// opens or once it closed, shows no cursor.
    window: RefCell<Option<Weak<dyn Window>>>,
    text_input: TextInput,
    /// Where the focus requests go, to the loop.
    requests: Rc<AppRequests>,
}

impl WindowViewDelegate {
    /// The delegate of view `view`, whose window opens later, sending its requests through
    /// `requests`.
    pub(crate) fn new(view: ViewId, requests: Rc<AppRequests>) -> WindowViewDelegate {
        WindowViewDelegate {
            view,
            window: RefCell::new(None),
            text_input: TextInput::new(),
            requests,
        }
    }

    /// The view's window from now on: it shows the view's cursor, and its input methods edit the
    /// view's text.
    pub(crate) fn attach(&self, window: &Arc<dyn Window>) {
        *self.window.borrow_mut() = Some(Arc::downgrade(window));
        self.text_input.attach(window);
    }

    /// What a key the framework did not handle does to the view's active text input.
    pub(crate) fn type_key(&self, event: &KeyEvent, modifiers: ModifiersState) -> Typed {
        self.text_input.type_key(event, modifiers)
    }

    /// The editing value an IME event makes for the client of the view's text input.
    pub(crate) fn take_ime(&self, ime: &Ime) -> Option<(TextInputClientId, TextEditingValue)> {
        self.text_input.take_ime(ime)
    }
}

impl ViewDelegate for WindowViewDelegate {
    fn text_input(&self) -> Option<&dyn TextInputHost> {
        Some(&self.text_input)
    }

    /// On the view's window, which shows it while the pointer is over it; one mouse, so the device
    /// picks nothing.
    fn activate_system_cursor(&self, _device: i64, kind: SystemMouseCursorKind) {
        let window = self.window.borrow().as_ref().and_then(Weak::upgrade);
        if let Some(window) = window {
            mouse_cursor::show(&*window, kind);
        }
    }

    fn request_focus_change(&self, state: ViewFocusState, direction: ViewFocusDirection) {
        self.requests
            .send(AppRequest::Window(WindowRequest::ChangeFocus(
                ViewFocusEvent {
                    view_id: self.view,
                    state,
                    direction,
                },
            )));
    }

    /// None: a desktop's window has no system bars over it; it fills a screen through
    /// [`HostWindow::set_fullscreen`](waft_embedder::HostWindow::set_fullscreen).
    fn system_bars(&self) -> Option<&dyn waft_embedder::SystemBars> {
        None
    }

    /// Offers a key claimed when it came and left unhandled since back to the system's menus.
    fn redispatch_key(&self, key: &KeyData) {
        System::redispatch_key(key);
    }
}
