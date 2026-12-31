//! The embedder capability the framework holds: [`Platform`], whose answers are each handed to
//! the module that owns them — the clipboard (`clipboard.rs`), native popup menus
//! (`popup_menus.rs`), the mouse cursor (`mouse_cursor.rs`), quitting (`app_exit.rs`), images
//! (`images.rs`), files the system asks the app to open (`system_requests.rs`), the system's
//! notifications (`os/*`, their clicks through `notifications.rs`), the screens (`screens.rs`), the
//! user's languages (`locales.rs`) — and what only macOS offers beyond `Platform` (`macos.rs`).
//!
//! No call here calls the client. What needs the event loop is sent to it as a request, and the
//! rest acts at once: `main_loop/` says which is which.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::app_requests::{AppRequest, AppRequests, EmbedderRequest, WindowRequest};
use crate::clipboard::ClipboardChanges;
use crate::dispatcher::WinitDispatcher;
use crate::file_dialogs::ParentWindows;
use crate::linux::Linux;
use crate::macos::MacOs;
use crate::main_loop::MainLoopProxy;
use crate::menus::MenuEvents;
use crate::notifications::NotificationActivations;
use crate::os::capabilities::{
    FramePresentation, GpuInterop, LocalTimeZone, NativeComposition, NativeMenus, OperatingSystem,
    SystemClipboard, SystemFileDialogs, SystemImageCodecs, SystemMedia, SystemNotifications,
    SystemOpener,
};
use crate::os::{self, System};
use crate::popup_menus::NativePopupMenus;
use crate::state::EmbedderState;
use crate::view::WinitView;
use crate::windows::RequestedWindow;
use crate::windows_os::Windows;
use waft_embedder::image_codecs::ImageCodecs;
use waft_embedder::{
    AppExit, Brightness, Cameras, CaptionSettings, Clipboard, ClipboardEvent, CompositionLayer,
    Compositor, Dispatcher, DockMenu, EditCommand, EmbeddedViewBackend, EmbeddedViewHandle,
    FileDialogs, Files, FontSource, GpuId, HardwareBuffer, HttpClient, ImageCodecFuture, KeyData,
    KeyReply, Locale, MediaAssets, MenuBar, Notifications, Opener, Platform, Players,
    PointerReport, PopupMenus, RequestId, Screens, SignedDuration, SystemFontSource, SystemGpu,
    TargetPlatform, TextEditingValue, TextInputAction, TextInputClientId, TrayIcons, VideoFrame,
    VideoFrameReaders, ViewDelegate, ViewEmbedder, ViewError, ViewFocusDirection, ViewFocusEvent,
    ViewFocusState, ViewId, ViewMetrics, ViewRef, VsyncWaiter, WindowConfig,
};

/// A GPU the platform handed out, kept for the next ask.
type SharedGpu = Rc<dyn SystemGpu>;

/// The long-lived embedder capability held by `App`.
///
/// No call on it calls the client: it answers from what the embedder knows (`state.rs`), and
/// what needs the main loop is sent to it as a request (`main_loop/` says which calls those
/// are).
///
/// Beyond [`Platform`], the embedder hands out its renderer's [`image_context`], for an image
/// from a texture the app makes itself, and what only macOS, Windows and Linux offer, through
/// [`macos`], [`windows`] and [`linux`]. An app reaches these with
/// `platform.downcast_ref::<WinitPlatform>()`.
///
/// [`image_context`]: WinitPlatform::image_context
/// [`macos`]: WinitPlatform::macos
/// [`windows`]: WinitPlatform::windows
/// [`linux`]: WinitPlatform::linux
pub struct WinitPlatform {
    /// What the embedder knows, shared with the main loop, which changes it.
    state: Rc<EmbedderState>,
    /// Where the dispatcher's wakes, the waits on a screen's vsync and a closed menu's word go,
    /// from any thread.
    proxy: MainLoopProxy,
    /// The id of the next request for a view.
    next_request_id: Cell<u64>,
    /// The system's compositor for composition layers, where it has one.
    compositor: Option<Arc<dyn Compositor>>,
    /// The system's GPUs asked for so far, each as the system answered it.
    gpus: RefCell<HashMap<Option<GpuId>, Option<SharedGpu>>>,
    /// Where any thread waits for a screen's next vsync.
    vsync_waiter: Arc<dyn VsyncWaiter>,
    origin: Instant,
    clipboard: os::Clipboard,
    popup_menus: NativePopupMenus,
    /// The system's own menus, each where it has one (`menus/`).
    menu_bar: Option<Rc<dyn MenuBar>>,
    dock_menu: Option<Rc<dyn DockMenu>>,
    tray_icons: Option<Rc<dyn TrayIcons>>,
    /// The system's file dialogs, where it has them (`file_dialogs.rs`).
    file_dialogs: Option<Rc<dyn FileDialogs>>,
    /// `NSURLSession` on macOS (`waft-embedder-apple`'s `http`), and nothing elsewhere yet.
    #[cfg(target_os = "macos")]
    http: waft_embedder_apple::http::AppleHttpClient,
    /// `std`'s file system on the embedder's threads on macOS (`waft-embedder-apple`'s `files`),
    /// and nothing elsewhere yet.
    #[cfg(target_os = "macos")]
    files: waft_embedder_apple::files::AppleFiles,
    /// The system's opener, where it has one.
    opener: Option<Rc<dyn Opener>>,
    /// The system's notifications, where the app has them (`os/*/notifications`).
    notifications: Option<Rc<dyn Notifications>>,
    /// The system's players, its reading of media without playing it and its cameras, and the
    /// frame readers they feed, where it has them (`media.rs`).
    players: Option<Rc<dyn Players>>,
    media_assets: Option<Rc<dyn MediaAssets>>,
    cameras: Option<Rc<dyn Cameras>>,
    /// The system's image codecs, where it has them (`waft-embedder-apple`'s `image_codecs`).
    image_codecs: Option<Rc<dyn ImageCodecs>>,
    video_frame_readers: Option<Rc<dyn VideoFrameReaders>>,
    /// The user's caption settings, where the system keeps them.
    caption_settings: Option<Rc<dyn CaptionSettings>>,
    /// What only macOS offers; `None` elsewhere.
    macos: Option<MacOs>,
    /// What only Windows offers; `None` elsewhere.
    windows: Option<Windows>,
    /// What only Linux offers; `None` elsewhere.
    linux: Option<Linux>,
}

impl WinitPlatform {
    pub(crate) fn new(state: Rc<EmbedderState>, proxy: MainLoopProxy) -> WinitPlatform {
        let clipboard = System::clipboard(Box::new({
            let requests = Rc::clone(state.requests());
            move || requests.send(AppRequest::LookAtClipboard)
        }));
        let menu_events = MenuEvents::new(proxy.clone());
        let popup_menus = NativePopupMenus::new(menu_events.clone(), Rc::clone(&state));
        WinitPlatform {
            next_request_id: Cell::new(1),
            macos: cfg!(target_os = "macos").then(|| MacOs::new(Rc::clone(&state))),
            windows: cfg!(target_os = "windows")
                .then(|| Windows::new(Rc::clone(&state), proxy.clone())),
            linux: cfg!(target_os = "linux").then(|| Linux::new(Rc::clone(&state))),
            file_dialogs: System::file_dialogs(ParentWindows::new(Rc::clone(&state))),
            #[cfg(target_os = "macos")]
            http: waft_embedder_apple::http::AppleHttpClient::new(),
            #[cfg(target_os = "macos")]
            files: waft_embedder_apple::files::AppleFiles::new(Arc::new(WinitDispatcher(
                proxy.clone(),
            ))),
            opener: System::opener(ParentWindows::new(Rc::clone(&state))),
            notifications: System::notifications(NotificationActivations::new(proxy.clone())),
            players: System::players(),
            media_assets: System::media_assets(),
            cameras: System::cameras(),
            image_codecs: System::image_codecs(),
            video_frame_readers: System::video_frame_readers(),
            caption_settings: System::caption_settings(),
            state,
            compositor: System::compositor(),
            gpus: RefCell::default(),
            vsync_waiter: System::vsync_waiter(&proxy),
            origin: Instant::now(),
            clipboard,
            popup_menus,
            menu_bar: System::menu_bar(menu_events.clone()),
            dock_menu: System::dock_menu(menu_events.clone()),
            tray_icons: System::tray_icons(menu_events),
            proxy,
        }
    }

    /// The renderer's image context, on the device every window draws with, which this makes if
    /// nothing has needed it yet: an image made through it, from pixels or from a texture
    /// imported from a buffer only this system has, is one `RawImage` shows.
    pub fn image_context(&self) -> valo::ImageContext {
        self.state.images().store()
    }

    /// What only macOS offers an app: hearing a reopen, a window that slides in, and hiding the
    /// app. `None` on every other system.
    pub fn macos(&self) -> Option<&MacOs> {
        self.macos.as_ref()
    }

    /// What only Windows offers an app: posting notifications as another app. `None` on every
    /// other system.
    pub fn windows(&self) -> Option<&Windows> {
        self.windows.as_ref()
    }

    /// What only Linux offers an app: bringing a window forward with a launch's activation token.
    /// `None` on every other system.
    pub fn linux(&self) -> Option<&Linux> {
        self.linux.as_ref()
    }

    /// Sends the main loop a request, which it serves after those sent before.
    pub(crate) fn send(&self, request: AppRequest) {
        self.state.requests().send(request);
    }

    /// Sends the main loop what the app asks of the views it embeds, in order with the rest.
    fn send_to_embedder(&self, request: EmbedderRequest) {
        self.send(AppRequest::Embedder(Box::new(request)));
    }

    pub(crate) fn elapsed(&self) -> Duration {
        self.elapsed_at(self.now())
    }

    /// The platform's clock at `instant`, since its origin.
    pub(crate) fn elapsed_at(&self, instant: Instant) -> Duration {
        instant.saturating_duration_since(self.origin)
    }

    /// Whether the system's clipboard changed since this was last asked.
    pub(crate) fn clipboard_has_changed(&self) -> bool {
        self.clipboard.has_changed()
    }

    /// When the main loop is to clear a copy of the app's that expires (`clipboard/`).
    pub(crate) fn clipboard_expiry(&self) -> Option<Instant> {
        self.clipboard.expiry()
    }

    /// Clears the app's copy whose time has come by `now`; answers whether it cleared one.
    pub(crate) fn clear_expired_clipboard(&self, now: Instant) -> bool {
        self.clipboard.clear_expired(now)
    }

    /// The id of a new request for a view: a window's, or one on a layer of the app's.
    fn take_request_id(&self) -> RequestId {
        let request_id = RequestId(self.next_request_id.get());
        self.next_request_id.set(request_id.0 + 1);
        request_id
    }

    /// What the embedder knows, for the parts of the platform in other files.
    pub(crate) fn state(&self) -> &EmbedderState {
        &self.state
    }
}

impl Platform for WinitPlatform {
    /// The embedder this binary was built for — the platform adapter is where embedder detection
    /// belongs, as Flutter's `defaultTargetPlatform` bottoms out in `dart:io`.
    fn target_platform(&self) -> TargetPlatform {
        System::TARGET_PLATFORM
    }

    fn platform_brightness(&self) -> Brightness {
        self.state.appearance().brightness()
    }

    /// The system's list, as the app was last told it (`locales.rs`).
    fn locales(&self) -> Vec<Locale> {
        self.state.locales().locales()
    }

    /// Asked of the system on every call (`os::capabilities::LocalTimeZone`).
    fn time_zone_offset(&self, seconds_since_epoch: i64) -> SignedDuration {
        System::time_zone_offset(seconds_since_epoch)
    }

    fn time_zone_name(&self, seconds_since_epoch: i64) -> String {
        System::time_zone_name(seconds_since_epoch)
    }

    /// Drawn at the next vsync of the screen the view's window is on, and held while the window
    /// is minimized or occluded (`frame_scheduler.rs`).
    fn request_frame(&self, view: ViewId) {
        self.send(AppRequest::RequestFrame(view));
    }

    fn now(&self) -> Instant {
        Instant::now()
    }

    fn dispatcher(&self) -> Arc<dyn Dispatcher> {
        Arc::new(WinitDispatcher(self.proxy.clone()))
    }

    /// Every view, whoever holds it, in the order they came: the screen view first, where there is
    /// one.
    fn views(&self) -> Vec<ViewRef> {
        self.state
            .views()
            .all()
            .into_iter()
            .map(|view| view as ViewRef)
            .collect()
    }

    fn view(&self, id: ViewId) -> Option<ViewRef> {
        self.state.views().get(id).map(|view| view as ViewRef)
    }

    fn open_image_codec(&self, bytes: Arc<[u8]>) -> ImageCodecFuture {
        self.state.images().open_codec(bytes)
    }

    /// The OS font database, scanned on request; the shell asks once at start-up.
    fn font_source(&self) -> Option<Box<dyn FontSource>> {
        Some(Box::new(SystemFontSource::new(
            valo_system_fonts::fontmgr::platform(),
        )))
    }

    /// The engine's default families on this OS (`txt/platform_mac.mm`, `platform_windows.cc`,
    /// `platform_linux.cc`).
    fn default_font_families(&self) -> Vec<String> {
        waft_embedder::default_font_families(System::TARGET_PLATFORM)
    }

    fn compositor(&self) -> Option<Arc<dyn Compositor>> {
        self.compositor.clone()
    }

    /// Served at the vsyncs the frames of the views on the screen are drawn at: at the ticks of
    /// its display link, in the run loop's every mode, on macOS (`os/macos/vsync_waiter.rs`), and
    /// by the main loop elsewhere (`vsync_waiter.rs`).
    fn vsync_waiter(&self) -> Option<Arc<dyn VsyncWaiter>> {
        Some(Arc::clone(&self.vsync_waiter))
    }

    /// A window for the view, made on a turn of the main loop.
    fn request_view(
        &self,
        config: WindowConfig,
        initial_data: Option<String>,
    ) -> Result<RequestId, ViewError> {
        let request_id = self.take_request_id();
        self.send(AppRequest::Window(WindowRequest::Open(Box::new(
            RequestedWindow {
                request_id,
                config,
                initial_data,
            },
        ))));
        Ok(request_id)
    }

    /// On every system: the system's own answers where it has them, and otherwise winit's
    /// monitors, while the app has a window to list them through (`screens.rs`).
    fn screens(&self) -> Option<&dyn Screens> {
        Some(self)
    }

    fn import_pixels(&self, pixels: valo::PixelBuffer) -> Option<valo::Image> {
        self.image_context().upload_pixels(pixels, false).ok()
    }

    /// The picture drawn on the device every window draws with, which this makes if nothing has
    /// needed it yet.
    fn picture_to_image_sync(
        &self,
        picture: &waft_embedder::Picture,
        width: u32,
        height: u32,
    ) -> Option<valo::Image> {
        Some(
            self.state
                .images()
                .snapshots()
                .make_raster_snapshot_sync(picture, width, height),
        )
    }

    fn read_image_pixels(
        &self,
        image: &waft_embedder::Image,
    ) -> waft_embedder::image_codecs::ImageFuture<valo::PixelBuffer> {
        let dispatcher = self.dispatcher();
        self.state
            .images()
            .snapshots()
            .read_pixels(image, |device| {
                // The GPU answers once polled: the wait goes off the main thread.
                let device = device.clone();
                dispatcher.dispatch(Box::new(move || {
                    // A lost device fails the read, which says so.
                    let _ = device.poll(wgpu::PollType::wait_indefinitely());
                }));
            })
    }

    /// The frame's buffer as an image, as any buffer is.
    fn import_video_frame(&self, frame: &dyn VideoFrame) -> Option<valo::Image> {
        self.import_hardware_buffer(&*frame.hardware_buffer())
    }

    /// The buffer's texture on the device every window draws with, imported by valo.
    fn import_hardware_buffer(&self, buffer: &dyn HardwareBuffer) -> Option<valo::Image> {
        let images = self.image_context();
        let texture = System::import_texture(buffer, images.device())?;
        images.import_texture(texture, false).ok()
    }

    /// Metal's texture over the buffer's `IOSurface` on macOS (`waft-embedder-apple`'s `gpu_interop`),
    /// and none elsewhere, where the host hands out no buffers.
    fn import_texture(
        &self,
        buffer: &dyn HardwareBuffer,
        device: &wgpu::Device,
    ) -> Option<wgpu::Texture> {
        System::import_texture(buffer, device)
    }

    /// A view of Metal's texture over each plane of the buffer's `IOSurface` on macOS
    /// (`waft-embedder-apple`'s `gpu_interop`), and of each plane aspect of the shared texture
    /// opened on Windows (`shared_textures`). None on Linux, whose dmabufs here are one plane of
    /// ARGB8888, a decoder's planes needing a multi-planar dmabuf import wgpu 30 does not make.
    fn import_planes(
        &self,
        buffer: &dyn HardwareBuffer,
        device: &wgpu::Device,
    ) -> Option<Vec<wgpu::TextureView>> {
        System::import_planes(buffer, device)
    }

    /// The GPU `device` runs on (`GpuInterop::gpu_id`): on Linux the render node of a Vulkan
    /// device's GPU, on Windows the LUID of a D3D12 device's adapter, and none on macOS, which
    /// names no GPU.
    fn gpu_id(&self, device: &wgpu::Device) -> Option<GpuId> {
        System::gpu_id(device)
    }

    /// The system's GPU `id` names, made at its first call (`GpuInterop::gpu`): on macOS one,
    /// with VideoToolbox's decoders and the `IOSurface` allocator.
    fn gpu(&self, id: Option<GpuId>) -> Option<Rc<dyn SystemGpu>> {
        self.gpus
            .borrow_mut()
            .entry(id)
            .or_insert_with(|| System::gpu(id).map(|gpu| Rc::new(gpu) as Rc<dyn SystemGpu>))
            .clone()
    }

    /// The system's clipboard: on macOS its pasteboard, elsewhere its plain text
    /// (`clipboard/`).
    fn clipboard(&self) -> Option<&dyn Clipboard> {
        Some(&self.clipboard)
    }

    /// The menu bar where the system has one, macOS's, which shows the system's standard one
    /// until the app sets its own.
    fn menu_bar(&self) -> Option<&dyn MenuBar> {
        self.menu_bar.as_deref()
    }

    /// The system's menus at a point in a view, where it has them: macOS's and Windows'.
    fn popup_menus(&self) -> Option<&dyn PopupMenus> {
        System::POPUP_MENUS.then_some(&self.popup_menus as &dyn PopupMenus)
    }

    fn tray_icons(&self) -> Option<&dyn TrayIcons> {
        self.tray_icons.as_deref()
    }

    fn dock_menu(&self) -> Option<&dyn DockMenu> {
        self.dock_menu.as_deref()
    }

    fn file_dialogs(&self) -> Option<&dyn FileDialogs> {
        self.file_dialogs.as_deref()
    }

    /// `NSURLSession` on macOS; none elsewhere until that host's client is written.
    fn http(&self) -> Option<&dyn HttpClient> {
        #[cfg(target_os = "macos")]
        {
            Some(&self.http)
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    /// `std`'s file system on macOS; none elsewhere until that host's file system is written.
    fn files(&self) -> Option<&dyn Files> {
        #[cfg(target_os = "macos")]
        {
            Some(&self.files)
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    fn players(&self) -> Option<&dyn Players> {
        self.players.as_deref()
    }

    fn media_assets(&self) -> Option<&dyn MediaAssets> {
        self.media_assets.as_deref()
    }

    fn cameras(&self) -> Option<&dyn Cameras> {
        self.cameras.as_deref()
    }

    fn image_codecs(&self) -> Option<&dyn ImageCodecs> {
        self.image_codecs.as_deref()
    }

    fn video_frame_readers(&self) -> Option<&dyn VideoFrameReaders> {
        self.video_frame_readers.as_deref()
    }

    /// Media Accessibility's on macOS, and none elsewhere.
    fn caption_settings(&self) -> Option<&dyn CaptionSettings> {
        self.caption_settings.as_deref()
    }

    /// On macOS, where a view draws into a composition layer of its own (`os/capabilities.rs`).
    fn view_embedder(&self) -> Option<&dyn ViewEmbedder> {
        System::DRAWS_VIEWS_INTO_LAYERS.then_some(self)
    }

    fn app_exit(&self) -> Option<&dyn AppExit> {
        Some(self)
    }

    fn opener(&self) -> Option<&dyn Opener> {
        self.opener.as_deref()
    }

    /// The system's notifications (`os/*/notifications`).
    fn notifications(&self) -> Option<&dyn Notifications> {
        self.notifications.as_deref()
    }
}

/// The host's side of a view the app added: what its handle asks reaches the main loop on a turn of
/// its own, in order with the app's other requests, as a window's code's changes to its own view
/// do.
struct WinitEmbeddedView {
    view: ViewId,
    requests: Rc<AppRequests>,
}

impl WinitEmbeddedView {
    fn send(&self, request: EmbedderRequest) {
        self.requests.send(AppRequest::Embedder(Box::new(request)));
    }
}

impl EmbeddedViewBackend for WinitEmbeddedView {
    fn set_metrics(&self, metrics: ViewMetrics) {
        self.send(EmbedderRequest::SetViewMetrics(self.view, metrics));
    }

    fn set_in_sight(&self, in_sight: bool) {
        self.send(EmbedderRequest::SetViewInSight(self.view, in_sight));
    }

    fn window_changed(&self) {
        self.send(EmbedderRequest::WindowChanged(self.view));
    }

    fn request_close(&self) {
        self.send(EmbedderRequest::RequestClose(self.view));
    }

    /// As the host's own reports are sent.
    fn send_pointer_reports(&self, reports: Vec<PointerReport>) {
        self.send(EmbedderRequest::SendPointerReports(reports));
    }

    /// As a window's own focus changes are reported.
    fn send_focus_event(&self, state: ViewFocusState, direction: ViewFocusDirection) {
        self.send(EmbedderRequest::SendViewFocusEvent(ViewFocusEvent {
            view_id: self.view,
            state,
            direction,
        }));
    }

    /// As the host's own keys are reported; `reply` hears the framework's answer on that turn, or
    /// not handled if the loop ends first.
    fn send_key_data(&self, data: KeyData, reply: KeyReply) {
        self.send(EmbedderRequest::SendKeyData(data, reply));
    }

    /// As a window's input method's edits are reported.
    fn send_text_input_editing_value(&self, client: TextInputClientId, value: TextEditingValue) {
        self.send(EmbedderRequest::SendTextInputEditingValue(
            self.view, client, value,
        ));
    }

    /// As a window's input method's actions are reported.
    fn send_text_input_action(&self, client: TextInputClientId, action: TextInputAction) {
        self.send(EmbedderRequest::SendTextInputAction(
            self.view, client, action,
        ));
    }

    fn send_text_input_closed(&self, client: TextInputClientId) {
        self.send(EmbedderRequest::SendTextInputClosed(self.view, client));
    }

    /// As the Edit menu's copy, cut and paste are reported.
    fn send_clipboard_event(&self, event: ClipboardEvent) {
        self.send(EmbedderRequest::SendClipboardEvent(self.view, event));
    }

    /// As the Edit menu's other commands are reported.
    fn send_edit_command(&self, command: EditCommand) {
        self.send(EmbedderRequest::SendEditCommand(self.view, command));
    }

    fn remove(&self) {
        self.send(EmbedderRequest::RemoveView(self.view));
    }
}

/// The views the app adds on layers of its own, which only macOS draws (`view_embedder`).
impl ViewEmbedder for WinitPlatform {
    /// A view made now, drawing into `layer`'s content and seeing through where `layer` is not
    /// opaque, and added on a turn of the main loop as a window's view is (`main_loop/views.rs`);
    /// refused for a layer another host made.
    fn add_view(
        &self,
        layer: &Arc<dyn CompositionLayer>,
        metrics: ViewMetrics,
        delegate: Rc<dyn ViewDelegate>,
        initial_data: Option<String>,
    ) -> Result<EmbeddedViewHandle, ViewError> {
        let (view_layer, opaque) = System::view_layer_on(layer).ok_or(ViewError::Unsupported)?;
        let request_id = self.take_request_id();
        let id = self.state.views().take_id();
        let view = Rc::new(
            WinitView::new(id, self.state.gpu(), !opaque, delegate)
                .with_request(request_id, initial_data),
        );
        self.send_to_embedder(EmbedderRequest::AddView(
            Rc::clone(&view),
            view_layer,
            metrics,
        ));
        let embedded = WinitEmbeddedView {
            view: id,
            requests: Rc::clone(self.state.requests()),
        };
        Ok(EmbeddedViewHandle::new(
            request_id,
            view,
            Box::new(embedded),
        ))
    }
}
