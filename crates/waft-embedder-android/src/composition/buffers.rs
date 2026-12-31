//! The buffer a composition layer shows, and what holds its release: the layer keeps the release
//! from its present until a transaction takes the buffer off, and hands it to that transaction
//! (`transaction`). A buffer presented with an acquire fence keeps it until a transaction sets the
//! buffer, which hands the fence to the system. A frame of a picture the system draws onto the
//! layer is one such buffer too, with how it is turned to fit the layer's box.

use std::os::fd::OwnedFd;

use ndk::hardware_buffer::HardwareBufferRef;
use waft_embedder::{LatchOutcome, OnLatched, PixelRect};

use crate::buffer_transform::BufferTransform;
use crate::hardware_buffers::{AndroidHardwareBuffer, PrivatePicture};
use crate::releases::{self, OnReleased, Release};

/// An accepted [`OnLatched`] owned by Android's composition layer. Dropping it without notifying
/// reports [`LatchOutcome::Discarded`] rather than `Unsupported`.
pub(super) struct PendingLatch(Option<OnLatched>);

impl PendingLatch {
    pub(super) fn new(callback: OnLatched) -> Self {
        Self(Some(callback))
    }

    pub(super) fn notify(mut self, outcome: LatchOutcome) {
        if let Some(callback) = self.0.take() {
            callback.notify(outcome);
        }
    }
}

impl Drop for PendingLatch {
    fn drop(&mut self) {
        if let Some(callback) = self.0.take() {
            callback.discard();
        }
    }
}

/// What a layer shows: a buffer a producer presented, or a frame of a picture the system draws
/// onto the layer, in the system's own format.
pub(super) enum ShownBuffer {
    Presented(AndroidHardwareBuffer),
    System(PrivatePicture),
}

impl ShownBuffer {
    /// The `AHardwareBuffer` set on the layer's surface control.
    pub(super) fn buffer(&self) -> &HardwareBufferRef {
        match self {
            ShownBuffer::Presented(buffer) => buffer.buffer(),
            ShownBuffer::System(picture) => picture.buffer(),
        }
    }

    /// Its size, in its own pixels.
    pub(super) fn size(&self) -> [u32; 2] {
        let description = self.buffer().describe();
        [description.width, description.height]
    }
}

/// Whether CPU readback of a presented buffer is synchronized with its acquire fence.
pub(super) enum ReadbackState {
    Ready,
    Pending(OwnedFd),
    Unavailable,
}

/// The buffer presented last, the fence the compositor waits on before it reads it until a
/// transaction takes it, and whether a transaction has set it on the layer's surface control yet:
/// not while the layer has none, before its first placement.
pub(super) struct Shown {
    pub(super) buffer: ShownBuffer,
    pub(super) acquire_fence: Option<OwnedFd>,
    readback: ReadbackState,
    /// Where it differs from the buffer it replaced, in its pixels; empty where all of it may.
    pub(super) damage: Vec<PixelRect>,
    /// Its release, while the layer holds it: `None` once the system does.
    pub(super) release: Option<Release>,
    /// Latch feedback while the layer holds it: `None` once handed to a transaction.
    pub(super) latch: Option<PendingLatch>,
    pub(super) set: bool,
    /// How a system's frame is turned, shown whole within the layer's box; `None` for a
    /// producer's buffer, which fills the layer as it is.
    pub(super) fitted: Option<BufferTransform>,
}

impl Shown {
    /// A producer's `buffer`, to be read once `acquire_fence` signals, `released` run once the
    /// compositor is done with it.
    pub(super) fn presented(
        buffer: AndroidHardwareBuffer,
        acquire_fence: Option<OwnedFd>,
        damage: Vec<PixelRect>,
        released: OnReleased,
        on_latched: Option<OnLatched>,
    ) -> Shown {
        let readback = match &acquire_fence {
            None => ReadbackState::Ready,
            Some(fence) => match fence.try_clone() {
                Ok(dup) => ReadbackState::Pending(dup),
                Err(_) => ReadbackState::Unavailable,
            },
        };
        Shown {
            release: Some(Release::new(buffer.clone(), released)),
            latch: on_latched.map(PendingLatch::new),
            buffer: ShownBuffer::Presented(buffer),
            acquire_fence,
            readback,
            damage,
            set: false,
            fitted: None,
        }
    }

    /// A frame of a system's picture, turned by `transform`, `released` run once the compositor is
    /// done with it.
    pub(super) fn system(
        picture: PrivatePicture,
        transform: BufferTransform,
        released: OnReleased,
    ) -> Shown {
        Shown {
            release: Some(Release::new(picture.clone(), released)),
            latch: None,
            buffer: ShownBuffer::System(picture),
            acquire_fence: None,
            readback: ReadbackState::Ready,
            damage: Vec::new(),
            set: false,
            fitted: Some(transform),
        }
    }

    /// Whether the buffer's GPU writes have finished so CPU readback (`read_pixels`) is safe.
    pub(super) fn is_readback_ready(&mut self) -> bool {
        match &self.readback {
            ReadbackState::Ready => true,
            ReadbackState::Unavailable => false,
            ReadbackState::Pending(fence) => {
                if releases::is_fence_signalled(fence) {
                    self.readback = ReadbackState::Ready;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Whether it is a producer's buffer the compositor was handed, which the next one's damage is
    /// said against.
    pub(super) fn is_presented_and_set(&self) -> bool {
        self.set && matches!(self.buffer, ShownBuffer::Presented(_))
    }
}
