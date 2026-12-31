//! Native content the OS compositor shows beside the framework's picture: the capability a host
//! with a compositor hands out, and the composition layer a producer feeds from a thread of its
//! own. The Core Animation hosts' `composition` module, in `waft-embedder-apple`, says
//! why it is shaped as it is. A producer that paces by the screen's refreshes waits on the
//! platform's [`VsyncWaiter`](crate::VsyncWaiter).
//!
//! A composition layer is a node of the compositor's tree, as Core Animation's `CALayer`,
//! DirectComposition's visual and Android's `SurfaceControl` are: it shows buffers presented to
//! it, or a layer the system draws itself, and holds children beneath it. It is made on its own
//! ([`Compositor::make_layer`]) and adopted by whoever places it, as `addSublayer` decides a
//! `CALayer`'s parent: a view's frame, whose [`Scene`](crate::Scene) places it through its
//! [`slices`](crate::slices), or another layer, whose [`CompositionLayer::present`] places its
//! children in its buffer's pixels, beneath its buffer. Each frame names every child it shows, as
//! a frame-based compositor takes them: Chromium's `SubmitCompositorFrame` lists the surfaces a
//! frame embeds, and Flutter's embedder hands its compositor each frame's layers. The host lands
//! a frame in the one transaction its compositor has for it (a `CATransaction`, a parent's
//! `wl_surface.commit`, `IDCompositionDevice::Commit`, a `SurfaceControl.Transaction`). A
//! program whose picture is itself a layer in another app's window shows its own layers as that
//! picture's children, and the placement of the picture moves, clips and scales the whole group
//! as one. What a layer shows can be read back ([`CompositionLayer::current_picture`]): the raw
//! buffer presented to it, or the lent frame of the video or camera on it, so a tool that takes a
//! picture of a window draws its layers beneath the picture above them as the compositor shows
//! them.
//!
//! The invariant: a layer is on screen only where its parent's last frame placed it, it has one
//! parent at a time, and the host, not the framework, owns the native object behind it.

use std::any::Any;
use std::sync::Arc;

use web_time::Instant;

use crate::{GpuId, HardwareBuffer, HardwareBufferFormat, PixelRect, Placement, VideoFrame};

/// The host's compositor, as an app reaches it.
pub trait Compositor: Send + Sync {
    /// A layer placed nowhere yet, fed by a producer from any thread, and shown wherever the one
    /// that places it says: a view's scenes, or another layer's presents. `opaque` says whether
    /// its buffers carry no alpha the compositor must blend; a present that gives it children,
    /// which show through the clear pixels of its buffer, has that buffer blended all the same.
    /// The layer goes when its last handle does: its producer's, and those of the frames that
    /// place it.
    fn make_layer(&self, opaque: bool) -> Arc<dyn CompositionLayer>;

    /// The buffers its layers show: what a producer that makes its own buffers makes, so that
    /// none is refused or copied between GPUs. It answers as the compositor was made, and does not
    /// change after.
    fn accepted_buffers(&self) -> AcceptedBuffers;
}

/// What a compositor shows a layer's pictures from ([`Compositor::accepted_buffers`]): GPU memory
/// it imports, and shared memory it maps. A producer makes buffers of a format both it and the
/// compositor take, never of the compositor's list alone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AcceptedBuffers {
    /// The GPU memory it imports, one entry per GPU, in its order of preference: the first is the
    /// GPU it composites on, where a producer's buffers show with no copy. Empty where it imports
    /// none.
    pub gpu_memory: Vec<GpuMemory>,
    /// Whether it also shows pictures from shared memory, which the producer writes with the CPU:
    /// Wayland's `wl_shm`. No other system Waft runs on has it.
    pub shared_memory: bool,
}

impl AcceptedBuffers {
    /// The GPU it composites on, where its system names it.
    pub fn gpu(&self) -> Option<GpuId> {
        self.gpu_memory.first().and_then(|memory| memory.gpu)
    }
}

/// The formats a compositor imports from one GPU's memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuMemory {
    /// The GPU the buffers are made on; `None` where the system names none (macOS, iOS and
    /// Android, whose compositors take memory of any of the machine's GPUs).
    pub gpu: Option<GpuId>,
    /// The formats, in the compositor's order of preference.
    pub formats: Vec<AcceptedFormat>,
}

/// One format a compositor imports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcceptedFormat {
    pub format: HardwareBufferFormat,
    /// The DRM format modifiers it imports the format in, Linux's alone, in its order of
    /// preference: `DRM_FORMAT_MOD_INVALID` alone means the driver's implicit layout. Empty
    /// elsewhere, where the system's allocator picks the layout and the compositor takes it.
    pub modifiers: Vec<u64>,
}

/// One layer of the compositor's tree. Every method may be called from any thread.
///
/// The handle is the layer's identity: a frame places the `Arc` itself, so only a layer that
/// exists can be placed, and it lives while anything shows it. A host gets its own type back
/// from a placed layer by downcasting through `Any`.
pub trait CompositionLayer: Any + Send + Sync {
    /// Shows `buffer`, which fills the layer, and `children` beneath it, the bottom-most first,
    /// from the compositor's next frame on, in one step, in place of what the layer showed: the
    /// buffers presented before, or a layer the system draws into, such as a player's, whose
    /// picture goes nowhere then. A layer shows one source at a time, the last given it. Each
    /// child lies where its placement says in the buffer's pixels, as a scene places a layer in
    /// its view's, so the buffer's own placement moves, clips and scales it with it. A child the
    /// last present showed and this one does not name is let go; a layer another parent holds is
    /// not shown here, and is reported.
    ///
    /// Returns once the host holds the buffer, not once it is on screen. `released` runs, on any
    /// thread, when the compositor has finished with the buffer and the producer may draw into
    /// it again, as Wayland's `wl_buffer.release`; at once for a buffer another host handed out,
    /// which is not shown. On Apple platforms the host learns that from `IOSurfaceIsInUse` at the
    /// layer's next present, or when the layer goes, so a producer
    /// there never waits for a buffer to come back: it draws into one it knows is free, or a new
    /// one. Core Animation takes no fence, so a producer that draws the buffer on the GPU
    /// presents it once that work is scheduled (`waitUntilScheduled`), as Chromium does before
    /// it hands Core Animation a surface.
    ///
    /// The buffer's GPU work is done, and all of the buffer may differ from the one before it: a
    /// producer that says otherwise calls [`present_with`](Self::present_with).
    fn present(
        &self,
        buffer: Arc<dyn HardwareBuffer>,
        children: Vec<(Arc<dyn CompositionLayer>, Placement)>,
        released: Box<dyn FnOnce() + Send + Sync>,
    ) {
        self.present_with(buffer, children, PresentOptions::default(), released);
    }

    /// Shows `buffer` and `children` as [`present`](Self::present) does, with what `options` says
    /// of the buffer: the fence of the GPU work still drawing it, and what of it changed.
    fn present_with(
        &self,
        buffer: Arc<dyn HardwareBuffer>,
        children: Vec<(Arc<dyn CompositionLayer>, Placement)>,
        options: PresentOptions,
        released: Box<dyn FnOnce() + Send + Sync>,
    );

    /// What the layer shows now: the last buffer presented, or the current frame of the video or
    /// camera it shows. `None` while it shows nothing, while its latest buffer's acquire fence is
    /// still pending, and while it shows a layer the system draws into that the host does not read,
    /// such as one an app shows on it itself.
    fn current_picture(&self) -> Option<LayerPicture>;
}

/// Outcome reported to [`OnLatched`] for a buffer passed to [`CompositionLayer::present_with`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LatchOutcome {
    /// The OS compositor latched the transaction containing this buffer at this monotonic instant.
    ///
    /// Note that latching precedes hardware scanout and is reported at transaction granularity: in
    /// a multi-layer transaction, or if the layer is hidden, a latch time does not by itself prove
    /// visibility on screen.
    Latched(Instant),
    /// The buffer was rejected, replaced, or dropped before the compositor latched it.
    Discarded,
    /// This host does not report compositor latch times.
    Unsupported,
}

/// Run once on any thread (possibly a system compositor callback thread — must not block) to report
/// the [`LatchOutcome`] of a buffer passed to [`CompositionLayer::present_with`].
///
/// If a host does not consume `OnLatched` (e.g. a platform that does not report latch times),
/// dropping it automatically reports [`LatchOutcome::Unsupported`]. Producers that capture a
/// reference to their own layer inside this callback should hold a `Weak` to avoid a reference
/// cycle while the layer is unplaced.
pub struct OnLatched(Option<Box<dyn FnOnce(LatchOutcome) + Send + Sync>>);

impl OnLatched {
    pub fn new(callback: impl FnOnce(LatchOutcome) + Send + Sync + 'static) -> Self {
        Self(Some(Box::new(callback)))
    }

    pub fn notify(mut self, outcome: LatchOutcome) {
        if let Some(callback) = self.0.take() {
            callback(outcome);
        }
    }

    pub fn discard(self) {
        self.notify(LatchOutcome::Discarded);
    }
}

impl Drop for OnLatched {
    fn drop(&mut self) {
        if let Some(callback) = self.0.take() {
            callback(LatchOutcome::Unsupported);
        }
    }
}

/// What a producer says of a buffer it presents ([`CompositionLayer::present_with`]). By default its
/// GPU work is done, and all of it may have changed.
#[derive(Default)]
pub struct PresentOptions {
    /// Signals once the GPU work drawing the buffer is done: the compositor waits on it before it
    /// reads the buffer, and the producer does not wait. `None` for a buffer whose work is done. A
    /// buffer with a fence of another host's is not shown, and goes back at once.
    pub acquire_fence: Option<Box<dyn AcquireFence>>,
    /// Where the buffer differs from the one presented to the layer before it, in the buffer's
    /// pixels: the compositor may leave the rest of the display as it is, as Android's does told of
    /// it (`ASurfaceTransaction_setDamageRegion`). Empty where all of it may differ. The buffer is
    /// drawn whole all the same: a compositor that takes no damage, as Core Animation and
    /// DirectComposition here, shows all of it, and any may.
    pub damage: Vec<PixelRect>,
    /// Optional latch-time callback notified once the compositor latches the transaction, or with
    /// [`LatchOutcome::Discarded`] / [`LatchOutcome::Unsupported`]. Ordering relative to `released`
    /// is unspecified.
    pub on_latched: Option<OnLatched>,
}

/// A fence of the system's, which the compositor waits on before it reads a buffer
/// ([`PresentOptions::acquire_fence`]): Android's sync file, `waft-embedder-android`'s
/// `AndroidAcquireFence`. A host whose compositor takes one has the type that holds it, which the
/// host gets back by downcasting through `Any`; elsewhere there is none to give, and a producer
/// presents a buffer as [`CompositionLayer::present`] says.
pub trait AcquireFence: Any + Send + Sync {}

/// What a composition layer shows now ([`CompositionLayer::current_picture`]), as raw memory or a
/// lent frame, as the app holds either.
pub enum LayerPicture {
    /// The buffer presented to the layer last, which fills it.
    Buffer(Arc<dyn HardwareBuffer>),
    /// The frame of the video or the camera shown on the layer, lent: held while the picture is
    /// kept, since its pool hands its memory out again once nothing holds it. The system shows it
    /// whole, keeping its shape.
    Frame(Arc<dyn VideoFrame>),
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use web_time::Instant;

    use super::{LatchOutcome, OnLatched, PresentOptions};

    #[test]
    fn on_latched_reports_unsupported_on_drop_and_notifies_once() {
        let reported = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&reported);
        let options = PresentOptions {
            on_latched: Some(OnLatched::new(move |outcome| {
                sink.lock().unwrap().push(outcome);
            })),
            ..PresentOptions::default()
        };
        drop(options);

        let sink = Arc::clone(&reported);
        OnLatched::new(move |outcome| sink.lock().unwrap().push(outcome)).discard();

        let now = Instant::now();
        let sink = Arc::clone(&reported);
        let options = PresentOptions {
            on_latched: Some(OnLatched::new(move |outcome| {
                sink.lock().unwrap().push(outcome);
            })),
            ..PresentOptions::default()
        };
        options
            .on_latched
            .unwrap()
            .notify(LatchOutcome::Latched(now));

        assert_eq!(
            *reported.lock().unwrap(),
            vec![
                LatchOutcome::Unsupported,
                LatchOutcome::Discarded,
                LatchOutcome::Latched(now),
            ]
        );
    }
}
