//! Handing a buffer back to its producer once the compositor is done with it: a thread of its own
//! waits on the release fences the system hands over for buffers taken off a surface, and runs each
//! one's release when its fence signals, at once for a buffer with no fence.
//!
//! The release fence is the moment, not the transaction's `OnComplete`: on the Pixel 2 XL the
//! callback arrives 5 to 6 ms before the fence of the buffer it replaced signals
//! (`experiments/2026-11-11-android-surface-control`, question 5).
//!
//! The invariant: a buffer's release has one holder at a time, its layer, then the system's
//! callback, then this thread, so it runs once, and a layer that goes hands on the releases it
//! holds rather than running them. It runs outside the compositor's transaction lock.

// Waiting on file descriptors is a C call; this module writes the `unsafe` for it.
#![allow(unsafe_code)]

use std::io::{ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// What a producer asked to run once the compositor has released its buffer.
pub(crate) type OnReleased = Box<dyn FnOnce() + Send + Sync>;

/// One buffer's release, which holds the buffer until it runs.
pub(crate) struct Release {
    _buffer: Box<dyn Send + Sync>,
    on_released: OnReleased,
}

impl Release {
    pub(crate) fn new(buffer: impl Send + Sync + 'static, on_released: OnReleased) -> Release {
        Release {
            _buffer: Box::new(buffer),
            on_released,
        }
    }

    /// The buffer is its producer's again.
    pub(crate) fn run(self) {
        (self.on_released)();
    }
}

/// The thread that waits on release fences, and the fences it waits on. Dropping `Releases` closes
/// its wake channel so the thread exits once all previously handed fences have signalled.
pub(crate) struct Releases {
    waiting: Arc<Waiting>,
    /// Where a byte is written to wake the thread; closed when `Releases` drops.
    wake: UnixStream,
    #[cfg(test)]
    thread: Option<std::thread::JoinHandle<()>>,
}

/// The fences handed over and not yet signalled, and the thread's end of the wake channel.
struct Waiting {
    handed: Mutex<Vec<(OwnedFd, Release)>>,
    woken: UnixStream,
}

/// Whether `fence` is already signalled (non-blocking). Retries `EINTR`; errors are treated as not
/// ready so readback never races pending GPU work.
#[cfg(any(target_os = "android", test))]
pub(crate) fn is_fence_signalled(fence: &OwnedFd) -> bool {
    let mut entry = libc::pollfd {
        fd: fence.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        // SAFETY: `entry` points to one live `pollfd` with an open descriptor for the call.
        let ready = unsafe { libc::poll(&raw mut entry, 1, 0) };
        if ready < 0 {
            if std::io::Error::last_os_error().kind() == ErrorKind::Interrupted {
                continue;
            }
            return false;
        }
        return ready == 1
            && (entry.revents & libc::POLLIN) != 0
            && (entry.revents & (libc::POLLERR | libc::POLLNVAL)) == 0;
    }
}

impl Releases {
    /// The waiting thread, started; `None` where the system gives nothing to wake it by.
    #[allow(
        clippy::disallowed_methods,
        reason = "the host's own thread, which waits for the life of the process"
    )]
    pub(crate) fn start() -> Option<Releases> {
        let (wake, woken) = UnixStream::pair().ok()?;
        wake.set_nonblocking(true).ok()?;
        woken.set_nonblocking(true).ok()?;
        let waiting = Arc::new(Waiting {
            handed: Mutex::new(Vec::new()),
            woken,
        });
        let thread_waiting = Arc::clone(&waiting);
        #[cfg_attr(not(test), allow(unused_variables))]
        let thread = std::thread::Builder::new()
            .name("waft-releases".into())
            .spawn(move || thread_waiting.serve())
            .ok()?;
        Some(Releases {
            waiting,
            wake,
            #[cfg(test)]
            thread: Some(thread),
        })
    }

    /// Runs `release` once `fence` signals, or at once where there is none.
    pub(crate) fn after(&self, fence: Option<OwnedFd>, release: Release) {
        let Some(fence) = fence else {
            release.run();
            return;
        };
        self.waiting.lock().push((fence, release));
        self.wake();
    }

    /// Wakes the thread to pick up newly handed fences. A full stream (`WouldBlock`) means a wake
    /// byte is already queued; `EINTR` is retried so a wakeup is never lost.
    fn wake(&self) {
        loop {
            match (&self.wake).write(&[0]) {
                Ok(_) => return,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == ErrorKind::WouldBlock => return,
                Err(error) => {
                    #[cfg(target_os = "android")]
                    crate::log::warn_to_log!("failed to wake release waiter thread: {error}");
                    let _ = error;
                    return;
                }
            }
        }
    }
}

impl Waiting {
    fn lock(&self) -> MutexGuard<'_, Vec<(OwnedFd, Release)>> {
        self.handed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits on every fence handed over, and on being woken for more, and runs the release of
    /// each fence that signals. Exits cleanly once `Releases` has dropped and no fences remain.
    fn serve(&self) {
        let mut wake_open = true;
        loop {
            let mut polled = self.polled(wake_open);
            if polled.is_empty() {
                return;
            }
            // SAFETY: `polled` holds `polled.len()` entries, of descriptors open for the call:
            // the stream (while open) and the fences, which only this thread takes out of `handed`.
            let ready = unsafe { libc::poll(polled.as_mut_ptr(), polled.len() as _, -1) };
            if ready <= 0 {
                continue;
            }
            let fence_entries = if wake_open {
                let wake_revents = polled[0].revents;
                if (wake_revents & libc::POLLIN) != 0 {
                    self.drain_wake();
                }
                if (wake_revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0 {
                    wake_open = false;
                }
                &polled[1..]
            } else {
                &polled[..]
            };
            let mut signalled = Vec::new();
            for entry in fence_entries {
                if (entry.revents & (libc::POLLIN | libc::POLLHUP)) != 0 {
                    signalled.push(entry.fd);
                } else if (entry.revents & (libc::POLLERR | libc::POLLNVAL)) != 0 {
                    // A sync file reports POLLERR when its fence signalled with an error; POLLNVAL
                    // must be removed so poll does not spin.
                    #[cfg(target_os = "android")]
                    crate::log::warn_to_log!(
                        "release fence fd {} reported poll revents {:#x}",
                        entry.fd,
                        entry.revents
                    );
                    signalled.push(entry.fd);
                }
            }
            if !signalled.is_empty() {
                self.release_signalled(&signalled);
            }
        }
    }

    /// What the thread is woken by (while open), then every fence, as `poll` takes them.
    fn polled(&self, wake_open: bool) -> Vec<libc::pollfd> {
        let entry = |fd: i32| libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let mut fds = Vec::new();
        if wake_open {
            fds.push(entry(self.woken.as_raw_fd()));
        }
        fds.extend(
            self.lock()
                .iter()
                .map(|(fence, _)| entry(fence.as_raw_fd())),
        );
        fds
    }

    /// Reads every byte written to wake the thread, so that the next one wakes it again.
    fn drain_wake(&self) {
        let mut bytes = [0; 64];
        loop {
            match (&self.woken).read(&mut bytes) {
                Ok(read) if read > 0 => {}
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                _ => return,
            }
        }
    }

    /// Runs the release of each fence among `signalled`, outside the lock, and closes the fence.
    fn release_signalled(&self, signalled: &[i32]) {
        let released: Vec<(OwnedFd, Release)> = {
            let mut handed = self.lock();
            let (done, waiting) = std::mem::take(&mut *handed)
                .into_iter()
                .partition(|(fence, _)| signalled.contains(&fence.as_raw_fd()));
            *handed = waiting;
            done
        };
        for (_fence, release) in released {
            release.run();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

    use super::*;

    /// A fence, and what signals it: a stream is readable once a byte is written to its other end,
    /// as a sync file is once it signals.
    fn fence() -> (OwnedFd, UnixStream) {
        let (fence, signal) = UnixStream::pair().expect("a pair of streams");
        (fence.into(), signal)
    }

    fn signal(mut fence: &UnixStream) {
        fence.write_all(&[1]).expect("the fence is waited on");
    }

    /// A release of a buffer that says `name` once it runs.
    fn release_saying(name: &'static str, released: &Sender<&'static str>) -> Release {
        let released = released.clone();
        Release::new(
            (),
            Box::new(move || released.send(name).expect("the test listens")),
        )
    }

    fn releases() -> (Releases, Sender<&'static str>, Receiver<&'static str>) {
        let (sender, released) = mpsc::channel();
        (
            Releases::start().expect("a thread to wait on"),
            sender,
            released,
        )
    }

    #[test]
    fn a_buffer_with_no_fence_goes_back_at_once() {
        let (releases, sender, released) = releases();
        releases.after(None, release_saying("free", &sender));
        assert_eq!(released.try_recv(), Ok("free"));
    }

    #[test]
    fn a_buffer_goes_back_only_once_its_own_fence_signals() {
        let (releases, sender, released) = releases();
        let (first_fence, first) = fence();
        let (second_fence, second) = fence();
        releases.after(Some(first_fence), release_saying("first", &sender));
        releases.after(Some(second_fence), release_saying("second", &sender));

        signal(&second);
        assert_eq!(released.recv(), Ok("second"));
        assert_eq!(released.try_recv(), Err(TryRecvError::Empty));

        signal(&first);
        assert_eq!(released.recv(), Ok("first"));
    }

    #[test]
    fn a_release_outlives_what_handed_it_over() {
        let (releases, sender, released) = releases();
        let (its_fence, signals) = fence();
        releases.after(Some(its_fence), release_saying("late", &sender));
        drop(releases);
        signal(&signals);
        assert_eq!(released.recv(), Ok("late"));
    }

    #[test]
    fn a_release_holds_its_buffer_until_it_runs() {
        let buffer = Arc::new(());
        let release = Release::new(Arc::clone(&buffer), Box::new(|| {}));
        assert_eq!(Arc::strong_count(&buffer), 2);
        release.run();
        assert_eq!(Arc::strong_count(&buffer), 1);
    }

    #[test]
    fn dropping_releases_exits_the_waiter_thread_once_pending_fences_signal() {
        let (mut releases, sender, released) = releases();
        let thread = releases.thread.take().expect("the waiter thread handle");
        let (its_fence, signals) = fence();
        releases.after(Some(its_fence), release_saying("last", &sender));
        drop(releases);

        signal(&signals);
        assert_eq!(released.recv(), Ok("last"));
        thread.join().expect("the waiter thread exits cleanly");
    }

    #[test]
    fn a_hung_up_fence_runs_its_release_without_spinning() {
        let (releases, sender, released) = releases();
        let (its_fence, peer) = fence();
        releases.after(Some(its_fence), release_saying("hup", &sender));
        drop(peer);
        assert_eq!(released.recv(), Ok("hup"));
    }

    #[test]
    fn is_fence_signalled_reports_readiness() {
        let (its_fence, peer) = fence();
        assert!(!is_fence_signalled(&its_fence));
        signal(&peer);
        assert!(is_fence_signalled(&its_fence));
    }
}
