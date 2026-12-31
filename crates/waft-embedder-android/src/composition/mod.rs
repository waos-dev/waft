//! Composition layers as SurfaceFlinger's surface controls beneath the view's picture.
//!
//! A composition layer is two surface controls. Its container is the layer placed in its parent:
//! moved, scaled and cropped by its placement (`layer_geometry`), which crops its children with it,
//! and holding, as siblings, its children's containers (z 0 to n − 1) and on top its buffer's
//! surface control (z n), whose buffer is the `AHardwareBuffer` its producer presented last. Child
//! beneath buffer is among siblings, the one order the NDK documents (`setZOrder`). A layer is a
//! record of the host's first: a surface control needs a parent, so its container is made at its
//! first placement, under the placer, and reparented after, to another parent or to none, which
//! takes it off screen. Its buffer's is there only while the layer shows a buffer, and leaves the
//! tree with it: one that shows its children alone has nothing of its own for the display to blend
//! over them. The view's own picture is such a layer (`view_layer`), placed filling the window's
//! surface control, its children the composition layers the view's scene places, so the picture and
//! the layers beneath it land in one transaction, as Waft's contract asks and as Chromium's
//! `SurfaceControl` output does. Every length is in physical pixels from the top-left, as a
//! placement's are. The experiment `experiments/2026-11-11-android-surface-control` settled the
//! choices here.
//!
//! A picture the system draws onto a layer, a camera's preview, is a stream of buffers the system
//! hands out, each presented to the layer's buffer surface control as a producer's is, but shown
//! whole within the layer's box, centred and turned upright (`present_system_frame`), as Apple's
//! preview layer shows its camera's; what such a layer shows is read from the system's picture,
//! which answers it as a frame in RGBA (`SystemPicture`), since the buffers it shows are in the
//! camera's own format.
//!
//! The module holds the compositor and the composition layer; `buffers` what a layer shows and who
//! holds its release, `transaction` one frame of the tree and the buffers it sets and takes off,
//! `view_layer` the view's own picture, `frames_in_flight` how far the view's frames run ahead of
//! the GPU, and `window_surface` the window's own surface beneath it, whose buffer Android sizes the
//! window's input by. Beside it, `surface_properties` is what a surface control was told of itself,
//! `surface_damage` what its buffers changed of it, and `releases` the thread that waits on release
//! fences. A producer's buffer is presented with its acquire fence, or with none, its GPU work done;
//! the view's own carries its frame's fence (`frame_fence`).
//!
//! A transaction says of a surface control only what changes, so that a producer's present, with
//! nothing around it moving, is a buffer, its fence and its damage alone, which SurfaceFlinger takes
//! by its quick path (`surface_properties`).
//!
//! Every present, placement and letting go is built and applied as one transaction under the
//! compositor's lock, from any thread: a producer presents from its own, a view from the loop's.
//! The invariants a later editor must keep: a buffer that was set goes back to its producer only
//! once the system hands over its release and the release's fence has signalled, whether another
//! buffer replaced it or its layer went; and a layer has one placer at a time, from the placement
//! that adopts it until that placer lets it go. A window's placer names its view, so a layer two
//! views' scenes place is one view's, and is reported for the other.

mod buffers;
mod frames_in_flight;
mod transaction;
mod view_layer;
mod window_surface;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use waft_embedder::{
    AcceptedBuffers, AcceptedFormat, CompositionLayer, Compositor, GpuMemory, HardwareBuffer,
    HardwareBufferFormat, LayerPicture, Placement, PresentOptions, VideoFrame, ViewId,
};

use crate::acquire_fence;
use crate::buffer_transform::BufferTransform;
use crate::hardware_buffers::{AndroidHardwareBuffer, PrivatePicture};
use crate::layer_geometry::{self, Geometry};
use crate::releases::{OnReleased, Releases};
use crate::surface_control::SurfaceControl;
use crate::surface_properties::SurfaceProperties;

use buffers::{Shown, ShownBuffer};
use transaction::{LayerSurface, LayerTransaction, Transactions};

pub(crate) use view_layer::SurfaceControlViewLayer;

/// The compositor of Android: every layer it makes shares one lock to build transactions under
/// and one thread that waits on release fences.
pub(crate) struct SurfaceControlCompositor {
    transactions: Arc<Transactions>,
}

impl SurfaceControlCompositor {
    /// The compositor, its fence thread started; `None` where the system starts none.
    pub(crate) fn new() -> Option<SurfaceControlCompositor> {
        Some(SurfaceControlCompositor {
            transactions: Arc::new(Transactions::new(Releases::start()?)),
        })
    }

    fn layer(&self, opaque: bool) -> Arc<SurfaceControlLayer> {
        Arc::new(SurfaceControlLayer::new(
            opaque,
            Arc::clone(&self.transactions),
        ))
    }
}

impl Compositor for SurfaceControlCompositor {
    fn make_layer(&self, opaque: bool) -> Arc<dyn CompositionLayer> {
        self.layer(opaque)
    }

    /// RGBA8 `AHardwareBuffer`s, which open on the device's GPU.
    fn accepted_buffers(&self) -> AcceptedBuffers {
        AcceptedBuffers {
            gpu_memory: vec![GpuMemory {
                gpu: None,
                formats: vec![AcceptedFormat {
                    format: HardwareBufferFormat::Rgba8,
                    modifiers: Vec::new(),
                }],
            }],
            shared_memory: false,
        }
    }
}

/// One frame of a picture the system draws onto a layer, such as a camera's preview: shown whole
/// within the layer's box, centred, turned by `transform`, as Apple's preview layer shows its
/// camera's with `resizeAspect`.
pub(crate) struct SystemFrame {
    pub(crate) picture: PrivatePicture,
    pub(crate) transform: BufferTransform,
}

/// A picture the system draws onto a layer, which the layer reads what it shows now from.
pub(crate) trait SystemPicture: Send + Sync {
    /// The frame it shows now, in RGBA, as a frame reader hands one out; `None` before the first.
    fn current_frame(&self) -> Option<Arc<dyn VideoFrame>>;
}

/// Who places a layer: the presents of one layer, by its number, or a window, the picture of the
/// view named in its window's surface control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Placer {
    Layer(u64),
    Window(ViewId),
}

/// A composition layer: who places it, and its state, which every transaction changes under its
/// lock, its parent's taken first.
pub(crate) struct SurfaceControlLayer {
    /// What a child names its parent by.
    number: u64,
    /// Whether it was made opaque: its buffer is shown so while no children lie beneath it.
    opaque: bool,
    transactions: Arc<Transactions>,
    /// The placer holding the layer, from the placement that adopted it until it lets the layer
    /// go; `None` while nothing places it.
    placer: Mutex<Option<Placer>>,
    /// Whether a placement by a second placer was reported already.
    misplacement_reported: AtomicBool,
    state: Mutex<LayerState>,
}

/// What a layer shows and where.
struct LayerState {
    /// Its surface controls, its container's made at its first placement.
    surfaces: Option<LayerSurfaces>,
    /// What it shows; `None` before the first present, and once it is withdrawn.
    shown: Option<Shown>,
    /// The children its last present showed, bottom-most first.
    children: Vec<(Arc<SurfaceControlLayer>, Placement)>,
    /// The device pixel ratio the layer was last placed at, which its children are laid out at;
    /// `None` until it is placed.
    pixel_ratio: Option<f64>,
    /// The layer's box in its own pixels, as it was last placed, which a system's frame is fitted
    /// in; `None` until it is placed.
    box_size: Option<[f64; 2]>,
    /// Whether the last layout failed to create a surface control and must be retried on the next
    /// placement, without losing valid placement dimensions.
    layout_incomplete: bool,
    /// The picture the system draws onto the layer, while its frames are what the layer shows.
    system_picture: Option<Weak<dyn SystemPicture>>,
}

/// A layer's surface controls: the container its placement moves, and its buffer's on top of its
/// children in it, while it shows a buffer; and the number of the surface control the container
/// lies in, none once its placer let it go, which took it out of its parent.
struct LayerSurfaces {
    container: LayerSurface,
    buffer: Option<LayerSurface>,
    parent: Option<u64>,
}

impl LayerSurfaces {
    /// The surface control the layer's buffer is shown on, made in the container where there is
    /// none; `None` where the system made none.
    fn buffer_or_make(&mut self) -> Option<&mut LayerSurface> {
        if self.buffer.is_none() {
            let made =
                SurfaceControl::under(&self.container.control, c"waft composition layer's buffer");
            self.buffer = made.map(LayerSurface::new);
        }
        self.buffer.as_mut()
    }
}

impl SurfaceControlLayer {
    fn new(opaque: bool, transactions: Arc<Transactions>) -> SurfaceControlLayer {
        static NEXT_NUMBER: AtomicU64 = AtomicU64::new(0);
        SurfaceControlLayer {
            number: NEXT_NUMBER.fetch_add(1, Ordering::Relaxed),
            opaque,
            transactions,
            placer: Mutex::new(None),
            misplacement_reported: AtomicBool::new(false),
            state: Mutex::new(LayerState {
                surfaces: None,
                shown: None,
                children: Vec::new(),
                pixel_ratio: None,
                box_size: None,
                layout_incomplete: false,
                system_picture: None,
            }),
        }
    }

    /// A layer as this one was made, with nothing presented and placed nowhere, to take the place
    /// of this one where it is dropped for what it holds.
    fn successor(&self) -> Arc<SurfaceControlLayer> {
        Arc::new(SurfaceControlLayer::new(
            self.opaque,
            Arc::clone(&self.transactions),
        ))
    }

    /// The host's own layer behind a placed one; `None` for a layer no compositor of this host
    /// made.
    pub(crate) fn downcast_from(
        layer: &Arc<dyn CompositionLayer>,
    ) -> Option<Arc<SurfaceControlLayer>> {
        let layer = Arc::clone(layer);
        let any: Arc<dyn std::any::Any + Send + Sync> = layer;
        any.downcast().ok()
    }

    fn state(&self) -> MutexGuard<'_, LayerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether `placer` holds the layer, adopting it when nothing does, and reporting once when
    /// another placer does.
    fn adopted_by(&self, placer: Placer) -> bool {
        let mut holder = self.placer.lock().unwrap_or_else(PoisonError::into_inner);
        if *holder.get_or_insert(placer) == placer {
            return true;
        }
        if !self.misplacement_reported.swap(true, Ordering::Relaxed) {
            crate::log::warn_to_log!(
                "a composition layer {:?} holds was placed by {placer:?}; it is not shown there",
                *holder
            );
        }
        false
    }

    /// Its placer lets it go: it is taken off screen until a placer adopts it again.
    fn let_go(&self, transaction: &mut LayerTransaction) {
        *self.placer.lock().unwrap_or_else(PoisonError::into_inner) = None;
        if let Some(surfaces) = &mut self.state().surfaces {
            transaction
                .transaction
                .reparent(&surfaces.container.control, None);
            surfaces.parent = None;
        }
    }

    /// Places the layer's container under `parent` and updates its box and pixel ratio without
    /// laying out its current children or buffer; used by the view layer immediately before
    /// `present_in` or `show_children_in` installs the incoming frame's children.
    fn attach_in(
        &self,
        transaction: &mut LayerTransaction,
        parent: &SurfaceControl,
        z: i32,
        geometry: Option<Geometry>,
        box_size: [f64; 2],
        pixel_ratio: f64,
    ) -> bool {
        let mut state = self.state();
        if state.surfaces_in(parent, transaction).is_none() {
            return false;
        }
        let Some(surfaces) = &mut state.surfaces else {
            return false;
        };
        transaction.set_properties(
            &mut surfaces.container,
            SurfaceProperties {
                z_order: Some(z),
                visible: Some(geometry.is_some()),
                geometry,
                ..SurfaceProperties::default()
            },
        );
        state.pixel_ratio = Some(pixel_ratio);
        state.box_size = Some(box_size);
        true
    }

    /// Shows the layer in `parent` at `z` among its siblings, where `geometry` says, or hides it
    /// where nothing of it shows, its box `box_size` of its own pixels, its children laid out at
    /// `pixel_ratio`; its surface controls are made under `parent` if it has none, and moved into
    /// it if they lie elsewhere.
    fn show_in(
        &self,
        transaction: &mut LayerTransaction,
        parent: &SurfaceControl,
        z: i32,
        geometry: Option<Geometry>,
        box_size: [f64; 2],
        pixel_ratio: f64,
    ) -> bool {
        let mut state = self.state();
        let Some(attached_or_new) = state.surfaces_in(parent, transaction) else {
            return false;
        };
        let Some(surfaces) = &mut state.surfaces else {
            return false;
        };
        transaction.set_properties(
            &mut surfaces.container,
            SurfaceProperties {
                z_order: Some(z),
                visible: Some(geometry.is_some()),
                geometry,
                ..SurfaceProperties::default()
            },
        );
        if attached_or_new
            || state.layout_incomplete
            || state.pixel_ratio != Some(pixel_ratio)
            || state.box_size != Some(box_size)
        {
            state.pixel_ratio = Some(pixel_ratio);
            state.box_size = Some(box_size);
            if !state.lay_out(transaction, self.opaque, false) {
                return false;
            }
        }
        true
    }

    /// Shows `shown`, a producer's buffer, and places `children` beneath it in `transaction`,
    /// letting go of the children no longer named; the buffer it replaces goes back to its producer
    /// once the compositor is done with it. Answers whether the buffer was placed on a surface
    /// control.
    fn present_in(
        &self,
        transaction: &mut LayerTransaction,
        mut shown: Shown,
        children: Vec<(Arc<SurfaceControlLayer>, Placement)>,
    ) -> bool {
        let mut state = self.state();
        state.system_picture = None;
        let before = state.shown.as_ref();
        if !before.is_some_and(Shown::is_presented_and_set) {
            // The damage is against the buffer before, which says nothing of what is on screen
            // where the compositor was never handed that one.
            shown.damage.clear();
        }
        let replaced = state.shown.replace(shown);
        state.hold(
            adopted_by(children, Placer::Layer(self.number)),
            transaction,
        );
        state.show_in_place_of(transaction, replaced, self.opaque, false)
    }

    /// Shows `children` alone in `transaction`, letting go of the children no longer named, with
    /// nothing above them: the buffer's surface control is detached from the tree so the display
    /// has no extra plane to blend, and the buffer it showed goes back to its producer once the
    /// compositor is done with it. Answers whether every child was laid out.
    fn show_children_in(
        &self,
        transaction: &mut LayerTransaction,
        children: Vec<(Arc<SurfaceControlLayer>, Placement)>,
    ) -> bool {
        let mut state = self.state();
        state.system_picture = None;
        let withdrawn = state.shown.take();
        state.hold(
            adopted_by(children, Placer::Layer(self.number)),
            transaction,
        );
        state.show_in_place_of(transaction, withdrawn, self.opaque, true)
    }

    /// Shows `frame` of `picture`, a picture the system draws onto the layer, in place of what
    /// the layer showed, the children it holds kept beneath it; the buffer it replaces goes back
    /// to its producer once the compositor is done with it, and `released` runs once the
    /// compositor is done with this one.
    pub(crate) fn present_system_frame(
        &self,
        frame: SystemFrame,
        picture: Weak<dyn SystemPicture>,
        released: OnReleased,
    ) {
        self.transactions.transact(|transaction| {
            let mut state = self.state();
            state.system_picture = Some(picture);
            let shown = Shown::system(frame.picture, frame.transform, released);
            let replaced = state.shown.replace(shown);
            state.show_in_place_of(transaction, replaced, self.opaque, false);
        });
    }

    /// The layer shows nothing of `picture` from now on, nor anything else until its next
    /// present, where `picture` is what it shows.
    pub(crate) fn withdraw_system_picture(&self, picture: &Weak<dyn SystemPicture>) {
        self.transactions.transact(|transaction| {
            let mut state = self.state();
            let shows_it = state
                .system_picture
                .as_ref()
                .is_some_and(|shown| Weak::ptr_eq(shown, picture));
            if !shows_it {
                return;
            }
            state.system_picture = None;
            let withdrawn = state.shown.take();
            // Keep the buffer control attached and hidden rather than clearing/detaching it so
            // Android 12/13 camera streams do not lose release synchronization.
            state.show_in_place_of(transaction, withdrawn, self.opaque, false);
        });
    }

    /// What the layer shows now: the frame of the system's picture on it, or the buffer presented
    /// last once its acquire fence has signalled so CPU readback cannot race pending GPU work.
    fn shown_picture(&self) -> Option<LayerPicture> {
        let mut state = self.state();
        if let Some(picture) = &state.system_picture {
            let picture = picture.upgrade()?;
            drop(state);
            return picture.current_frame().map(LayerPicture::Frame);
        }
        let shown = state.shown.as_mut()?;
        if !shown.is_readback_ready() {
            return None;
        }
        match &shown.buffer {
            ShownBuffer::Presented(buffer) => Some(LayerPicture::Buffer(Arc::new(buffer.clone()))),
            ShownBuffer::System(_) => None,
        }
    }
}

impl LayerState {
    /// Holds `children`, the layer's own to place, in place of those it held, and lets go of the
    /// ones no longer named in `transaction`.
    fn hold(
        &mut self,
        children: Vec<(Arc<SurfaceControlLayer>, Placement)>,
        transaction: &mut LayerTransaction,
    ) {
        let previous = std::mem::replace(&mut self.children, children);
        for (gone, _) in previous.iter().filter(|(old, _)| !self.names(old)) {
            gone.let_go(transaction);
        }
        transaction.keep(previous.into_iter().map(|(layer, _)| layer));
    }

    /// Shows what is on screen now, a buffer or none, in place of `replaced`, which goes back to
    /// its producer once the compositor is done with it, at once where it was never set, in
    /// `transaction`.
    fn show_in_place_of(
        &mut self,
        transaction: &mut LayerTransaction,
        replaced: Option<Shown>,
        opaque: bool,
        detach_when_empty: bool,
    ) -> bool {
        let buffer_surface = self
            .surfaces
            .as_ref()
            .and_then(|surfaces| surfaces.buffer.as_ref());
        if let Some(replaced) = replaced {
            transaction.give_back(replaced, buffer_surface);
        }
        self.lay_out(transaction, opaque, detach_when_empty)
    }

    /// Makes the layer's container under `parent` if it has none, or moves it into `parent` if it
    /// lies elsewhere or nowhere, as one let go and placed again does, and answers whether it is
    /// new or was reattached from being detached; `None` where the system made none.
    fn surfaces_in(
        &mut self,
        parent: &SurfaceControl,
        transaction: &mut LayerTransaction,
    ) -> Option<bool> {
        if let Some(surfaces) = &mut self.surfaces {
            let reattached = surfaces.parent.is_none();
            if surfaces.parent != Some(parent.number()) {
                transaction
                    .transaction
                    .reparent(&surfaces.container.control, Some(parent));
                surfaces.parent = Some(parent.number());
            }
            return Some(reattached);
        }
        let container = SurfaceControl::under(parent, c"waft composition layer")?;
        self.surfaces = Some(LayerSurfaces {
            container: LayerSurface::new(container),
            buffer: None,
            parent: Some(parent.number()),
        });
        Some(true)
    }

    /// Whether the last present names `layer` among its children.
    fn names(&self, layer: &Arc<SurfaceControlLayer>) -> bool {
        self.children
            .iter()
            .any(|(child, _)| Arc::ptr_eq(child, layer))
    }

    /// Lays the children out in the container, and the buffer on screen above them, once the layer
    /// has been placed.
    fn lay_out(
        &mut self,
        transaction: &mut LayerTransaction,
        opaque: bool,
        detach_when_empty: bool,
    ) -> bool {
        let (Some(surfaces), Some(pixel_ratio)) = (&self.surfaces, self.pixel_ratio) else {
            return true;
        };
        // A layer detached via `let_go()` (or whose parent was dropped) stays offscreen until a
        // placer adopts it again; do not submit new buffers or trigger latch callbacks on an
        // unparented surface control. If an earlier set buffer was just replaced or withdrawn,
        // take off its buffer control so SurfaceFlinger drops it and reports its real release
        // fence, and clear pending damage because reattachment creates a fresh buffer control.
        // Note: attachment is tracked per immediate parent (`surfaces.parent`).
        if surfaces.parent.is_none() {
            if let Some(shown) = &mut self.shown {
                shown.damage.clear();
            }
            self.empty_buffer_surface(transaction, true);
            return true;
        }
        let container = Arc::clone(&surfaces.container.control);
        let mut all_shown = true;
        for ((child, placement), z) in self.children.iter().zip(0..) {
            let geometry = layer_geometry::of(placement, pixel_ratio);
            let box_size = layer_geometry::box_size(placement, pixel_ratio);
            all_shown &= child.show_in(transaction, &container, z, geometry, box_size, pixel_ratio);
        }
        let complete = if self.shown.is_none() {
            self.empty_buffer_surface(transaction, detach_when_empty);
            all_shown
        } else {
            self.lay_out_buffer(transaction, opaque) && all_shown
        };
        self.layout_incomplete = !complete;
        complete
    }

    /// Takes the buffer's surface control off screen, out of the tree where `detach`, and hidden in
    /// it otherwise.
    fn empty_buffer_surface(&mut self, transaction: &mut LayerTransaction, detach: bool) {
        let Some(surfaces) = &mut self.surfaces else {
            return;
        };
        if detach {
            if let Some(emptied) = surfaces.buffer.take() {
                transaction.take_off(&emptied);
            }
        } else if let Some(buffer_surface) = &mut surfaces.buffer {
            let hidden = SurfaceProperties {
                visible: Some(false),
                ..SurfaceProperties::default()
            };
            transaction.set_properties(buffer_surface, hidden);
        }
    }

    /// Sets the buffer on screen on its surface control where no transaction has, and places it
    /// there above the children: a producer's as it is, filling the layer, and a system's frame
    /// turned and fitted in the layer's box. It is shown opaque while the layer is opaque and has no
    /// children, which would never show beneath it. Answers whether there is a surface control to
    /// show it on.
    fn lay_out_buffer(&mut self, transaction: &mut LayerTransaction, opaque: bool) -> bool {
        let surface = self
            .surfaces
            .as_mut()
            .and_then(LayerSurfaces::buffer_or_make);
        let (Some(surface), Some(shown)) = (surface, &mut self.shown) else {
            return false;
        };
        if !shown.set {
            transaction.set_buffer(surface, shown);
        }
        let size = shown.buffer.size();
        let (transform, geometry) = match (shown.fitted, self.box_size) {
            (Some(transform), Some(box_size)) => {
                (transform, layer_geometry::fitted(size, transform, box_size))
            }
            _ => (BufferTransform::IDENTITY, layer_geometry::unfitted(size)),
        };
        transaction.set_properties(
            surface,
            SurfaceProperties {
                z_order: Some(self.children.len() as i32),
                visible: Some(true),
                opaque: Some(opaque && self.children.is_empty()),
                transform: Some(transform),
                geometry: Some(geometry),
            },
        );
        true
    }
}

impl CompositionLayer for SurfaceControlLayer {
    /// Shows the buffer, once its acquire fence signals where it has one, and places the children
    /// in one transaction. A buffer another host handed out, or whose fence it did, is not shown,
    /// and is reported.
    fn present_with(
        &self,
        buffer: Arc<dyn HardwareBuffer>,
        children: Vec<(Arc<dyn CompositionLayer>, Placement)>,
        mut options: PresentOptions,
        released: Box<dyn FnOnce() + Send + Sync>,
    ) {
        let buffer: &dyn std::any::Any = &*buffer;
        let Some(buffer) = buffer.downcast_ref::<AndroidHardwareBuffer>() else {
            report_foreign_buffer();
            if let Some(on_latched) = options.on_latched.take() {
                on_latched.discard();
            }
            released();
            return;
        };
        let acquire_fence = match options
            .acquire_fence
            .take()
            .map(acquire_fence::sync_file_of)
        {
            Some(None) => {
                report_foreign_fence();
                if let Some(on_latched) = options.on_latched.take() {
                    on_latched.discard();
                }
                released();
                return;
            }
            own_or_none => own_or_none.flatten(),
        };
        let children = own_layers(&children);
        let shown = Shown::presented(
            buffer.clone(),
            acquire_fence,
            std::mem::take(&mut options.damage),
            released,
            options.on_latched.take(),
        );
        self.transactions.transact(|transaction| {
            self.present_in(transaction, shown, children);
        });
    }

    /// The buffer presented last, or the frame of the system's picture on it, which it reads from
    /// the picture: a surface control reads nothing back.
    fn current_picture(&self) -> Option<LayerPicture> {
        self.shown_picture()
    }
}

impl Drop for SurfaceControlLayer {
    /// The container leaves its parent, its children with it, which are let go, and the buffer on
    /// screen is taken off its surface control, to go back to its producer as a replaced one does,
    /// once the compositor is done with it; the ones it replaced are on their way already.
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
        let shown = state.shown.take();
        // Take all children first and clear every child's `surfaces.parent` BEFORE releasing its
        // `placer`, with no child reparent in `transact_for_a_dropped_layer` (which runs outside
        // `Transactions.lock`): this layer's own container leaves its parent, taking children
        // offscreen with it, while any thread that adopts a child afterward cannot race with an
        // unlocked reparent-to-None or a stale `surfaces.parent = None` overwrite.
        let children = std::mem::take(&mut state.children);
        for (child, _) in &children {
            if let Some(surfaces) = &mut child.state().surfaces {
                surfaces.parent = None;
            }
            // Release last: from here another thread may adopt the child.
            *child.placer.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }
        if let Some(surfaces) = state.surfaces.take() {
            self.transactions
                .transact_for_a_dropped_layer(|transaction| {
                    transaction
                        .transaction
                        .reparent(&surfaces.container.control, None);
                    if let Some(shown) = shown {
                        transaction.give_back(shown, surfaces.buffer.as_ref());
                    }
                    if let Some(buffer_surface) = &surfaces.buffer {
                        transaction.take_off(buffer_surface);
                    }
                });
        } else if let Some(never_set) = shown
            && let Some(release) = never_set.release
        {
            self.transactions
                .release_after(never_set.acquire_fence, release);
        }
        drop(children);
    }
}

/// The layers among `placements` `placer` holds, adopting those nothing holds, in paint order.
fn adopted_by(
    placements: Vec<(Arc<SurfaceControlLayer>, Placement)>,
    placer: Placer,
) -> Vec<(Arc<SurfaceControlLayer>, Placement)> {
    placements
        .into_iter()
        .filter(|(layer, _)| layer.adopted_by(placer))
        .collect()
}

/// This host's layers among `placements`, with their placements, in paint order.
fn own_layers(
    placements: &[(Arc<dyn CompositionLayer>, Placement)],
) -> Vec<(Arc<SurfaceControlLayer>, Placement)> {
    placements
        .iter()
        .filter_map(|(layer, placement)| {
            let Some(layer) = SurfaceControlLayer::downcast_from(layer) else {
                report_foreign_layer();
                return None;
            };
            Some((layer, placement.clone()))
        })
        .collect()
}

/// Says, once, that a buffer no host of this system handed out was presented, and is not shown.
fn report_foreign_buffer() {
    static REPORTED: AtomicBool = AtomicBool::new(false);
    if !REPORTED.swap(true, Ordering::Relaxed) {
        crate::log::warn_to_log!(
            "a buffer this host did not hand out was presented to a layer; not shown"
        );
    }
}

/// Says, once, that a buffer presented with a fence that is not this host's is not shown.
fn report_foreign_fence() {
    static REPORTED: AtomicBool = AtomicBool::new(false);
    if !REPORTED.swap(true, Ordering::Relaxed) {
        crate::log::warn_to_log!(
            "a buffer was presented to a layer with a fence of another host's; not shown"
        );
    }
}

/// Says, once, that a placed layer this host did not make is not shown.
fn report_foreign_layer() {
    static REPORTED: AtomicBool = AtomicBool::new(false);
    if !REPORTED.swap(true, Ordering::Relaxed) {
        crate::log::warn_to_log!(
            "a composition layer this host did not make was placed; it is not shown"
        );
    }
}
