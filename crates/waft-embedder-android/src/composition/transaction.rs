//! One frame of the compositor's tree, as layers build it: the `ASurfaceTransaction`, the buffers
//! it sets and takes off, which go back to their producers once their release fences signal, and
//! what must wait until it is applied, outside the compositor's lock.
//!
//! When a transaction replaces a buffer on a surface control or takes it off, the transaction's
//! `OnComplete` stats report the previous release fence per `ASurfaceControl`, so the same
//! `AHardwareBuffer` shown on multiple layers at once never collides in release attribution.
//!
//! The invariant: transactions are built and applied one at a time, under the compositor's lock,
//! so the buffers a layer records as replaced are the ones the system reports the release of, in
//! the order it applies them; a buffer that was set leaves its surface control in a transaction,
//! by another set in its place or by [`LayerTransaction::take_off`], since the system reports no
//! release fence for one whose surface control is merely let go; and nothing a transaction lets go
//! of, a layer or a producer's release, runs inside that lock.

use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex, PoisonError};

use waft_embedder::LatchOutcome;

use crate::releases::{Release, Releases};
use crate::surface_control::{PreviousRelease, SurfaceControl, Transaction};
use crate::surface_damage::{OnScreen, SurfaceDamage};
use crate::surface_properties::SurfaceProperties;

use super::SurfaceControlLayer;
use super::buffers::{PendingLatch, Shown};

/// What every layer shares: the lock transactions are built and applied under, and the thread that
/// waits on release fences.
pub(super) struct Transactions {
    lock: Mutex<()>,
    releases: Arc<Releases>,
}

impl Transactions {
    pub(super) fn new(releases: Releases) -> Transactions {
        Transactions {
            lock: Mutex::new(()),
            releases: Arc::new(releases),
        }
    }

    /// Runs `release` once `fence` signals, or immediately if `fence` is `None`.
    pub(super) fn release_after(&self, fence: Option<OwnedFd>, release: Release) {
        self.releases.after(fence, release);
    }

    /// Builds one transaction with `build` and applies it, under the lock; what it let go of goes
    /// after.
    pub(super) fn transact(&self, build: impl FnOnce(&mut LayerTransaction)) {
        let held = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let afterwards = self.build_and_apply(build);
        drop(held);
        afterwards.finish();
    }

    /// Builds one transaction with `build` and applies it outside the lock, for a layer that goes:
    /// no other transaction changes it any more, and the thread it goes on may hold the lock.
    pub(super) fn transact_for_a_dropped_layer(&self, build: impl FnOnce(&mut LayerTransaction)) {
        self.build_and_apply(build).finish();
    }

    fn build_and_apply(&self, build: impl FnOnce(&mut LayerTransaction)) -> Afterwards {
        let mut transaction = LayerTransaction {
            transaction: Transaction::new(),
            releases: Arc::clone(&self.releases),
            replaced: Vec::new(),
            damaged: Vec::new(),
            latched: Vec::new(),
            afterwards: Afterwards::new(Arc::clone(&self.releases)),
        };
        build(&mut transaction);
        transaction.apply()
    }
}

/// A surface control of a layer's and what it was last told of itself, which starts from nothing
/// with it.
pub(super) struct LayerSurface {
    pub(super) control: Arc<SurfaceControl>,
    said: SurfaceProperties,
    damage: SurfaceDamage,
}

impl LayerSurface {
    pub(super) fn new(control: SurfaceControl) -> LayerSurface {
        LayerSurface {
            control: Arc::new(control),
            said: SurfaceProperties::default(),
            damage: SurfaceDamage::default(),
        }
    }
}

/// A transaction being built, and what follows from it.
pub(super) struct LayerTransaction {
    pub(super) transaction: Transaction,
    releases: Arc<Releases>,
    /// The buffers it takes off, each on the surface control it takes it off.
    replaced: Vec<(Arc<SurfaceControl>, Release)>,
    /// The buffers it sets with damage, each to be known on screen once it is complete.
    damaged: Vec<OnScreen>,
    /// Latch feedback for buffers set in this transaction, notified at `OnComplete`.
    latched: Vec<PendingLatch>,
    afterwards: Afterwards,
}

/// What waits until a transaction is applied and the lock let go.
struct Afterwards {
    releases: Arc<Releases>,
    /// Releases of buffers never shown, each waiting on its unsubmitted acquire fence if any.
    released: Vec<(Option<OwnedFd>, Release)>,
    /// Latch callbacks of buffers never set in a transaction, discarded outside the lock.
    discarded: Vec<PendingLatch>,
    /// Layers let go, held until the transaction that takes them down is applied.
    kept: Vec<Arc<SurfaceControlLayer>>,
}

impl Afterwards {
    fn new(releases: Arc<Releases>) -> Afterwards {
        Afterwards {
            releases,
            released: Vec::new(),
            discarded: Vec::new(),
            kept: Vec::new(),
        }
    }
}

impl LayerTransaction {
    /// Sets on `surface` what of `wanted` it was not told before.
    pub(super) fn set_properties(&mut self, surface: &mut LayerSurface, wanted: SurfaceProperties) {
        let changed = surface.said.changed_to(wanted);
        let (transaction, control) = (&mut self.transaction, &surface.control);
        if let Some(z) = changed.z_order {
            transaction.set_z_order(control, z);
        }
        if let Some(visible) = changed.visible {
            transaction.set_visible(control, visible);
        }
        if let Some(opaque) = changed.opaque {
            transaction.set_opaque(control, opaque);
        }
        if let Some(transform) = changed.transform {
            transaction.set_buffer_transform(control, transform);
        }
        if let Some(geometry) = &changed.geometry {
            transaction.set_geometry(control, geometry);
        }
    }

    /// Sets `shown`'s buffer on `surface`, with its acquire fence and its damage.
    pub(super) fn set_buffer(&mut self, surface: &mut LayerSurface, shown: &mut Shown) {
        self.say_damage(surface, shown);
        let buffer = shown.buffer.buffer();
        let acquire_fence = shown.acquire_fence.take();
        self.transaction
            .set_buffer(&surface.control, buffer, acquire_fence);
        if let Some(latch) = shown.latch.take() {
            self.latched.push(latch);
        }
        shown.set = true;
    }

    fn say_damage(&mut self, surface: &mut LayerSurface, shown: &Shown) {
        let next = surface.damage.next(&shown.damage, shown.buffer.size());
        if let Some(region) = &next.region {
            self.transaction.set_damage_region(&surface.control, region);
        }
        self.damaged.extend(next.on_screen);
    }

    /// `gone`, which `surface` showed until this transaction where it was set, goes back to its
    /// producer once the system is done with it, or once its unsubmitted acquire fence signals
    /// where it was never set.
    pub(super) fn give_back(&mut self, mut gone: Shown, surface: Option<&LayerSurface>) {
        if let Some(latch) = gone.latch.take() {
            self.afterwards.discarded.push(latch);
        }
        let Some(release) = gone.release else {
            return;
        };
        match surface {
            Some(surface) if gone.set => {
                self.replaced.push((Arc::clone(&surface.control), release))
            }
            _ => self.afterwards.released.push((gone.acquire_fence, release)),
        }
    }

    /// Takes a buffer's `surface` off screen, and the buffer off it, which has the system report
    /// the buffer's release.
    pub(super) fn take_off(&mut self, surface: &LayerSurface) {
        self.transaction.clear_buffer(&surface.control);
        self.transaction.reparent(&surface.control, None);
    }

    /// Keeps `layers` until this is applied, outside the lock.
    pub(super) fn keep(&mut self, layers: impl IntoIterator<Item = Arc<SurfaceControlLayer>>) {
        self.afterwards.kept.extend(layers);
    }

    /// Applies the transaction, and answers what waits for the lock to go.
    fn apply(mut self) -> Afterwards {
        self.follow_completion();
        self.transaction.apply();
        self.afterwards
    }

    /// Has the transaction's completion hand the release of each buffer it took off to the thread
    /// that waits on fences, and say that the buffers it set with damage are on screen.
    fn follow_completion(&mut self) {
        if self.replaced.is_empty() && self.damaged.is_empty() && self.latched.is_empty() {
            return;
        }
        let replaced = std::mem::take(&mut self.replaced);
        let damaged = std::mem::take(&mut self.damaged);
        let latched = std::mem::take(&mut self.latched);
        let releases = Arc::clone(&self.releases);
        self.transaction.on_complete(move |completion| {
            damaged.iter().for_each(OnScreen::set);
            // Hand over previous release fences before running producer latch callbacks so a
            // callback cannot delay unrelated buffer returns.
            for (surface, release) in replaced {
                match completion.previous_release(&surface) {
                    PreviousRelease::Fence(fence) => releases.after(Some(fence), release),
                    PreviousRelease::Free | PreviousRelease::NotReported => release.run(),
                }
            }
            if !latched.is_empty() {
                let outcome = completion
                    .latch_time()
                    .map_or(LatchOutcome::Discarded, LatchOutcome::Latched);
                for pending in latched {
                    pending.notify(outcome);
                }
            }
        });
    }
}

impl Afterwards {
    fn finish(self) {
        drop(self.discarded);
        for (fence, release) in self.released {
            self.releases.after(fence, release);
        }
        drop(self.kept);
    }
}
