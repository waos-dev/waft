//! Opening: `NSWorkspace`'s. A link or a file opens in the app Launch Services gives its kind,
//! asked first (`URLForApplicationToOpenURL:`), so that no app is told from a failure; a file is
//! revealed in the Finder, selected in its folder (`activateFileViewerSelectingURLs:`).
//!
//! Each mutating call dispatches onto the main queue so it runs outside winit's active event
//! handler: activating Finder or another app can synchronously deliver `windowDidResignKey:` or
//! `applicationDidResignActive:` on the main thread, which would re-enter winit's handler.

use std::path::Path;
use std::rc::Rc;

use dispatch2::DispatchQueue;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSArray, NSString, NSURL};
use waft_embedder::{OpenError, OpenFuture, Opener};

use super::AppKit;
use crate::answer::answer;
use crate::file_dialogs::ParentWindows;
use crate::os::capabilities::SystemOpener;

impl SystemOpener for AppKit {
    fn opener(_windows: ParentWindows) -> Option<Rc<dyn Opener>> {
        Some(Rc::new(Workspace))
    }
}

/// `NSWorkspace`, which any thread may ask.
struct Workspace;

impl Opener for Workspace {
    fn open_link(&self, link: &str) -> OpenFuture {
        if NSURL::URLWithString(&NSString::from_str(link)).is_none() {
            return answered(Err(OpenError::Failed(format!("{link} is no link"))));
        }
        let link = link.to_owned();
        on_main_queue(
            move || match NSURL::URLWithString(&NSString::from_str(&link)) {
                Some(url) => open(&url),
                None => Err(OpenError::Failed(format!("{link} is no link"))),
            },
        )
    }

    fn open_file(&self, path: &Path) -> OpenFuture {
        if let Err(error) = file_url(path) {
            return answered(Err(error));
        }
        let path = path.to_path_buf();
        on_main_queue(move || {
            let url = file_url(&path)?;
            open(&url)
        })
    }

    fn reveal_file(&self, path: &Path) -> OpenFuture {
        if let Err(error) = file_url(path) {
            return answered(Err(error));
        }
        let path = path.to_path_buf();
        on_main_queue(move || {
            let url = file_url(&path)?;
            NSWorkspace::sharedWorkspace()
                .activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
            Ok(())
        })
    }

    fn can_open_link(&self, link: &str) -> Option<bool> {
        let url = NSURL::URLWithString(&NSString::from_str(link))?;
        Some(
            NSWorkspace::sharedWorkspace()
                .URLForApplicationToOpenURL(&url)
                .is_some(),
        )
    }
}

/// Opens `url` in the app Launch Services gives it.
fn open(url: &NSURL) -> Result<(), OpenError> {
    let workspace = NSWorkspace::sharedWorkspace();
    if workspace.URLForApplicationToOpenURL(url).is_none() {
        return Err(OpenError::NoApp);
    }
    if workspace.openURL(url) {
        Ok(())
    } else {
        Err(OpenError::Failed(
            "Launch Services did not open it".to_owned(),
        ))
    }
}

/// The URL of the file at `path`, which must be there.
fn file_url(path: &Path) -> Result<objc2::rc::Retained<NSURL>, OpenError> {
    if !path.exists() {
        return Err(OpenError::Failed(format!(
            "{} is not there",
            path.display()
        )));
    }
    NSURL::from_file_path(path)
        .ok_or_else(|| OpenError::Failed(format!("{} has no URL", path.display())))
}

fn answered(result: Result<(), OpenError>) -> OpenFuture {
    Box::pin(std::future::ready(result))
}

/// Runs `open` on the next turn of the main queue so AppKit focus notifications cannot re-enter
/// winit's active event handler.
fn on_main_queue(open: impl FnOnce() -> Result<(), OpenError> + Send + 'static) -> OpenFuture {
    let (answer, answered) = answer(Err(OpenError::Failed(
        "NSWorkspace ended without an answer".to_owned(),
    )));
    DispatchQueue::main().exec_async(move || {
        answer.give(open());
    });
    Box::pin(answered)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_with_an_app_can_be_opened_and_a_missing_file_fails() {
        let workspace = Workspace;
        assert_eq!(workspace.can_open_link("https://example.org"), Some(true));
        assert_eq!(
            workspace.can_open_link("waft-no-such-scheme-1234:anything"),
            Some(false)
        );
        let missing = Path::new("/no/such/waft/file");
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        let answer = workspace.open_file(missing).as_mut().poll(&mut context);
        assert!(matches!(
            answer,
            std::task::Poll::Ready(Err(OpenError::Failed(_)))
        ));
    }
}
