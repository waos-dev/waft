//! The file dialogs: UIKit's `UIDocumentPickerViewController`, presented by the parent view's view
//! controller, or that of a view in sight (`Views::presenter`), answering the paths of the
//! documents picked. A future dropped before the picker answers dismisses it.
//!
//! A document outside the app's sandbox is reached only while its security-scoped access lasts,
//! between `startAccessingSecurityScopedResource` and its stop. A path carries no lifetime the app
//! could end it by, so the access starts when the pick is answered and is kept for the app's life:
//! the URLs are kept here, never stopped, and the system ends their access when the app quits.
//! Each holds a sandbox extension of the kernel's, which an app picking without end would run
//! out of; an app picks a few files a session.
//!
//! iOS has no dialog that answers a file yet to be written: its picker exports a file that
//! exists. A save makes an empty file under the suggested name, in a folder of its own in the
//! temporary folder, and has the picker move it where the user chooses; the URL it answers is the
//! file there, which the app then writes, its access kept as an open's is. A folder pick opens
//! the folder type. A type's extensions and MIME types become the uniform types the picker offers;
//! iOS shows no type's label and no confirming label of the app's. Every pick may be read and
//! written, as the picker opens in place, so `writable` asks nothing more here.

// UIKit's classes need `unsafe`; this module writes it for them.
#![allow(unsafe_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};

use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_foundation::{
    NSArray, NSData, NSObject, NSObjectProtocol, NSString, NSURL, NSURLBookmarkCreationOptions,
    NSURLBookmarkResolutionOptions,
};
use objc2_ui_kit::{UIDocumentPickerDelegate, UIDocumentPickerViewController};
use objc2_uniform_type_identifiers::{UTType, UTTypeFolder, UTTypeItem};
use waft_embedder::{
    Bookmark, FileDialogError, FileDialogFuture, FileDialogs, FileType, FolderOptions, OpenOptions,
    PickedFile, PickedFolder, PickedItem, PickedRef, Reopened, SaveOptions, ViewId,
};
use waft_embedder_apple::answer::{Answer, Answered, answer};

use crate::views::Views;

struct AccessedUrl {
    url: Retained<NSURL>,
    scoped: bool,
    count: usize,
}

thread_local! {
    /// The pickers' delegates until they answer, which UIKit holds only weakly. Main thread.
    static ANSWERING: RefCell<Vec<Retained<PickerDelegate>>> = RefCell::default();
    /// Security-scoped URLs kept active by path until revoked or the app quits. Main thread.
    static ACCESSED: RefCell<HashMap<PathBuf, AccessedUrl>> = RefCell::default();
}

/// UIKit's document pickers, presented from the app's views.
pub(crate) struct DocumentPickers {
    views: Rc<Views>,
}

impl DocumentPickers {
    pub(crate) fn new(views: Rc<Views>) -> DocumentPickers {
        DocumentPickers { views }
    }
}

/// The system's side of a dialog's answer: given once, or a failure if dropped unused.
type DialogAnswer<T> = Answer<Result<T, FileDialogError>>;

/// A dialog's answer: what the system gives, and the answer the app awaits, in the picker's own
/// future ([`PickerFuture`]).
fn dialog_answer<T: Send + 'static>() -> (DialogAnswer<T>, Answered<Result<T, FileDialogError>>) {
    answer(Err(FileDialogError::Failed(
        "the dialog closed without an answer".to_owned(),
    )))
}

/// A picker's future: the paths the picker answers, and the picker, dismissed when the app drops
/// the future before the picker has answered.
struct PickerFuture {
    answered: Answered<Result<Vec<PathBuf>, FileDialogError>>,
    /// The picker still presented and the delegate answering it, until either answers.
    showing: Option<(
        Retained<UIDocumentPickerViewController>,
        Retained<PickerDelegate>,
    )>,
}

impl Future for PickerFuture {
    type Output = Result<Vec<PathBuf>, FileDialogError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.answered).poll(cx)
    }
}

impl Drop for PickerFuture {
    fn drop(&mut self) {
        let Some((picker, delegate)) = self.showing.take() else {
            return;
        };
        // UIKit is the main thread's alone, where the app drops its own future. A delegate the
        // picker answered took itself out of the answering ones, and its picker is gone already.
        if MainThreadMarker::new().is_none() {
            return;
        }
        let showing = ANSWERING.with_borrow_mut(|answering| {
            let Some(index) = answering
                .iter()
                .position(|answering| std::ptr::eq(&**answering, &*delegate))
            else {
                return false;
            };
            answering.remove(index);
            true
        });
        // Dismissed by the controller that presented it, which takes with it anything the picker
        // presented in turn; asked of the picker, UIKit would dismiss only that.
        if showing && let Some(presenter) = picker.presentingViewController() {
            presenter.dismissViewControllerAnimated_completion(true, None);
        }
    }
}

impl FileDialogs for DocumentPickers {
    fn open_file(
        &self,
        parent: Option<ViewId>,
        options: OpenOptions,
    ) -> FileDialogFuture<Option<PickedFile>> {
        let chosen = self.open(
            parent,
            &content_types(&options.types),
            &options.initial_folder,
            false,
        );
        Box::pin(async move { Ok(chosen.await?.into_iter().next().map(PickedFile::Path)) })
    }

    fn open_files(
        &self,
        parent: Option<ViewId>,
        options: OpenOptions,
    ) -> FileDialogFuture<Vec<PickedFile>> {
        let chosen = self.open(
            parent,
            &content_types(&options.types),
            &options.initial_folder,
            true,
        );
        Box::pin(async move { Ok(chosen.await?.into_iter().map(PickedFile::Path).collect()) })
    }

    fn open_folder(
        &self,
        parent: Option<ViewId>,
        options: FolderOptions,
    ) -> FileDialogFuture<Option<PickedFolder>> {
        // SAFETY: a constant UniformTypeIdentifiers exports for the life of the process.
        let folder = unsafe { UTTypeFolder };
        let chosen = self.open(
            parent,
            &NSArray::from_slice(&[folder]),
            &options.initial_folder,
            false,
        );
        Box::pin(async move { Ok(chosen.await?.into_iter().next().map(PickedFolder::Path)) })
    }

    fn save_file(
        &self,
        parent: Option<ViewId>,
        options: SaveOptions,
    ) -> FileDialogFuture<Option<PickedFile>> {
        let file = match empty_file(options.suggested_name.as_deref()) {
            Ok(file) => file,
            Err(error) => return failed(error.to_string()),
        };
        let Some(url) = NSURL::from_file_path(&file) else {
            return failed(format!("no URL for {}", file.display()));
        };
        let Some(main_thread) = MainThreadMarker::new() else {
            return failed("a save asked off the main thread".to_owned());
        };
        let picker = UIDocumentPickerViewController::initForExportingURLs_asCopy(
            main_thread.alloc(),
            &NSArray::from_retained_slice(&[url]),
            false,
        );
        if let Some(folder) = options
            .initial_folder
            .as_ref()
            .and_then(NSURL::from_directory_path)
        {
            picker.setDirectoryURL(Some(&folder));
        }
        let chosen = self.present(parent, &picker);
        Box::pin(async move { Ok(chosen.await?.into_iter().next().map(PickedFile::Path)) })
    }

    fn bookmark(&self, item: PickedRef<'_>) -> Option<Bookmark> {
        let path = match item {
            PickedRef::File(PickedFile::Path(path)) => path.as_path(),
            PickedRef::Folder(PickedFolder::Path(path)) => path.as_path(),
            _ => return None,
        };
        let url = accessed_url(path).or_else(|| {
            if path.is_dir() {
                NSURL::from_directory_path(path)
            } else {
                NSURL::from_file_path(path)
            }
        })?;
        create_bookmark(&url)
    }

    fn reopen(&self, bookmark: &Bookmark, _writable: bool) -> FileDialogFuture<Reopened> {
        Box::pin(std::future::ready(reopen_bookmark(bookmark)))
    }

    fn revoke_bookmark(&self, bookmark: &Bookmark) {
        release_bookmark(bookmark);
    }
}

impl DocumentPickers {
    fn open(
        &self,
        parent: Option<ViewId>,
        types: &NSArray<UTType>,
        initial_folder: &Option<PathBuf>,
        multiple: bool,
    ) -> FileDialogFuture<Vec<PathBuf>> {
        let Some(main_thread) = MainThreadMarker::new() else {
            return failed("a pick asked off the main thread".to_owned());
        };
        let picker = UIDocumentPickerViewController::initForOpeningContentTypes_asCopy(
            main_thread.alloc(),
            types,
            false,
        );
        picker.setAllowsMultipleSelection(multiple);
        if let Some(folder) = initial_folder.as_ref().and_then(NSURL::from_directory_path) {
            picker.setDirectoryURL(Some(&folder));
        }
        self.present(parent, &picker)
    }

    /// Presents `picker` from `parent`'s view controller, or that of a view in sight, and answers
    /// the paths picked, none if the user cancelled.
    fn present(
        &self,
        parent: Option<ViewId>,
        picker: &UIDocumentPickerViewController,
    ) -> FileDialogFuture<Vec<PathBuf>> {
        let Some(presenter) = self.views.presenter(parent) else {
            return failed("no view controller to present the picker from".to_owned());
        };
        let (answer, answered) = dialog_answer();
        let delegate = PickerDelegate::new(presenter.mtm(), answer);
        picker.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        ANSWERING.with_borrow_mut(|answering| answering.push(delegate.clone()));
        presenter.presentViewController_animated_completion(picker, true, None);
        Box::pin(PickerFuture {
            answered,
            showing: Some((picker.retain(), delegate)),
        })
    }
}

fn failed<T: 'static>(reason: String) -> FileDialogFuture<T> {
    Box::pin(std::future::ready(Err(FileDialogError::Failed(reason))))
}

/// The uniform types `types` name, by extension and by MIME type; any document when they name
/// none.
fn content_types(types: &[FileType]) -> Retained<NSArray<UTType>> {
    let by_extension = types
        .iter()
        .flat_map(|kind| &kind.extensions)
        .filter_map(|extension| {
            UTType::typeWithFilenameExtension(&NSString::from_str(
                extension.trim_start_matches('.'),
            ))
        });
    let by_mime_type = types
        .iter()
        .flat_map(|kind| &kind.mime_types)
        .filter_map(|mime| UTType::typeWithMIMEType(&NSString::from_str(mime)));
    let mut content_types: Vec<Retained<UTType>> = by_extension.chain(by_mime_type).collect();
    if content_types.is_empty() {
        // SAFETY: a constant UniformTypeIdentifiers exports for the life of the process.
        content_types.push(unsafe { UTTypeItem }.retain());
    }
    NSArray::from_retained_slice(&content_types)
}

/// A file a save has the picker move where the user chooses: empty, under `name`, in a folder of
/// its own in the temporary folder, so two saves of one name never meet.
fn empty_file(name: Option<&str>) -> std::io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let folder = std::env::temp_dir().join(format!(
        "waft-save-{}",
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&folder)?;
    let file = folder.join(name.filter(|name| !name.is_empty()).unwrap_or("Untitled"));
    std::fs::write(&file, [])?;
    Ok(file)
}

/// Where a picker's answer goes.
struct Pick {
    answer: RefCell<Option<DialogAnswer<Vec<PathBuf>>>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and `PickerDelegate` has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "WaftDocumentPickerDelegate"]
    #[ivars = Pick]
    struct PickerDelegate;

    unsafe impl NSObjectProtocol for PickerDelegate {}

    unsafe impl UIDocumentPickerDelegate for PickerDelegate {
        #[unsafe(method(documentPicker:didPickDocumentsAtURLs:))]
        fn picked(&self, _picker: &UIDocumentPickerViewController, urls: &NSArray<NSURL>) {
            let paths = urls.iter().filter_map(|url| keep_access(&url)).collect();
            self.answer(Ok(paths));
        }

        #[unsafe(method(documentPickerWasCancelled:))]
        fn cancelled(&self, _picker: &UIDocumentPickerViewController) {
            self.answer(Ok(Vec::new()));
        }
    }
);

impl PickerDelegate {
    fn new(
        main_thread: MainThreadMarker,
        answer: DialogAnswer<Vec<PathBuf>>,
    ) -> Retained<PickerDelegate> {
        let this = main_thread.alloc::<PickerDelegate>().set_ivars(Pick {
            answer: RefCell::new(Some(answer)),
        });
        // SAFETY: plain NSObject initialisation of an allocated instance.
        unsafe { msg_send![super(this), init] }
    }

    /// Answers the picker once, and lets the delegate go.
    fn answer(&self, answer: Result<Vec<PathBuf>, FileDialogError>) {
        if let Some(waiting) = self.ivars().answer.borrow_mut().take() {
            waiting.give(answer);
        }
        let this: *const PickerDelegate = self;
        ANSWERING.with_borrow_mut(|answering| {
            answering.retain(|delegate| !std::ptr::eq(&**delegate, this));
        });
    }
}

/// Starts the access `url` needs, keeps it until revoked or app exit, and answers its path.
fn keep_access(url: &NSURL) -> Option<PathBuf> {
    let path = url.to_file_path()?;
    ACCESSED.with_borrow_mut(|accessed| {
        if let Some(entry) = accessed.get_mut(&path) {
            entry.count += 1;
            return;
        }
        // SAFETY: a URL the picker answered, whose access it grants until stopped.
        let scoped = unsafe { url.startAccessingSecurityScopedResource() };
        accessed.insert(
            path.clone(),
            AccessedUrl {
                url: url.retain(),
                scoped,
                count: 1,
            },
        );
    });
    Some(path)
}

fn accessed_url(path: &Path) -> Option<Retained<NSURL>> {
    ACCESSED.with_borrow(|accessed| accessed.get(path).map(|entry| entry.url.retain()))
}

fn create_bookmark(url: &NSURL) -> Option<Bookmark> {
    url.bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
        NSURLBookmarkCreationOptions::empty(),
        None,
        None,
    )
    .ok()
    .map(|data| Bookmark::from_bytes(data.to_vec()))
}

fn reopen_bookmark(bookmark: &Bookmark) -> Result<Reopened, FileDialogError> {
    let ns_data = NSData::with_bytes(bookmark.as_bytes());
    let mut is_stale = Bool::NO;
    // SAFETY: `ns_data` is valid bookmark data and `is_stale` is a valid out-pointer.
    let url = unsafe {
        NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
            &ns_data,
            NSURLBookmarkResolutionOptions::empty(),
            None,
            &mut is_stale,
        )
    }
    .map_err(|error| FileDialogError::Failed(format!("failed to resolve iOS bookmark: {error}")))?;

    let path = url.to_file_path().ok_or_else(|| {
        FileDialogError::Failed("resolved iOS bookmark has no file path".to_owned())
    })?;

    let already_accessed = ACCESSED.with_borrow(|accessed| accessed.contains_key(&path));
    let newly_scoped = if already_accessed {
        false
    } else {
        // SAFETY: `url` was just resolved from a security-scoped bookmark.
        unsafe { url.startAccessingSecurityScopedResource() }
    };

    let metadata = match std::fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) => {
            if newly_scoped {
                // SAFETY: balances the `startAccessingSecurityScopedResource` call above.
                unsafe { url.stopAccessingSecurityScopedResource() };
            }
            return Err(FileDialogError::Failed(format!(
                "could not reopen {}: {error}",
                path.display()
            )));
        }
    };

    ACCESSED.with_borrow_mut(|accessed| {
        if let Some(entry) = accessed.get_mut(&path) {
            entry.count += 1;
        } else {
            accessed.insert(
                path.clone(),
                AccessedUrl {
                    url: url.retain(),
                    scoped: newly_scoped,
                    count: 1,
                },
            );
        }
    });

    let refreshed = is_stale.as_bool().then(|| create_bookmark(&url)).flatten();
    let item = if metadata.is_dir() {
        PickedItem::Folder(PickedFolder::Path(path))
    } else {
        PickedItem::File(PickedFile::Path(path))
    };
    Ok(Reopened { item, refreshed })
}

fn release_bookmark(bookmark: &Bookmark) {
    let ns_data = NSData::with_bytes(bookmark.as_bytes());
    // SAFETY: `ns_data` is valid bookmark bytes; null stale out-pointer is allowed.
    let Ok(url) = (unsafe {
        NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
            &ns_data,
            NSURLBookmarkResolutionOptions::empty(),
            None,
            std::ptr::null_mut(),
        )
    }) else {
        return;
    };
    let Some(path) = url.to_file_path() else {
        return;
    };
    ACCESSED.with_borrow_mut(|accessed| {
        let should_remove = match accessed.get_mut(&path) {
            Some(entry) if entry.count > 1 => {
                entry.count -= 1;
                false
            }
            Some(_) => true,
            None => false,
        };
        if should_remove
            && let Some(entry) = accessed.remove(&path)
            && entry.scoped
        {
            // SAFETY: balances the `startAccessingSecurityScopedResource` recorded in `entry`.
            unsafe { entry.url.stopAccessingSecurityScopedResource() };
        }
    });
}
