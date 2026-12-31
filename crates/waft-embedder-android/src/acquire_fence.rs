//! The acquire fence a producer presents its buffer with: a sync file, as Android's own calls take
//! and hand out one.

use std::any::Any;
use std::os::fd::OwnedFd;

use waft_embedder::AcquireFence;

/// A sync file as the fence of a buffer presented to a composition layer
/// ([`PresentOptions::acquire_fence`](waft_embedder::PresentOptions::acquire_fence)), made of the
/// `OwnedFd` that `vkGetSemaphoreFdKHR` or `eglDupNativeFenceFDANDROID` hands out after the work
/// drawing the buffer is submitted. SurfaceFlinger waits on it before it reads the buffer.
///
/// Only pass `None` when the GPU work is already complete: a `-1` return from
/// `eglDupNativeFenceFDANDROID` (`EGL_NO_NATIVE_FENCE_FD_ANDROID`) can indicate an export error
/// rather than completion.
pub struct AndroidAcquireFence(OwnedFd);

impl From<OwnedFd> for AndroidAcquireFence {
    fn from(sync_file: OwnedFd) -> AndroidAcquireFence {
        AndroidAcquireFence(sync_file)
    }
}

impl AcquireFence for AndroidAcquireFence {}

/// The sync file of `fence`; `None` for a fence that is not this host's.
pub(crate) fn sync_file_of(fence: Box<dyn AcquireFence>) -> Option<OwnedFd> {
    let fence: Box<dyn Any + Send + Sync> = fence;
    fence
        .downcast::<AndroidAcquireFence>()
        .ok()
        .map(|fence| fence.0)
}
