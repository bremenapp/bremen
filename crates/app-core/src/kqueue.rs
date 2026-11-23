//! A kqueue that one worker waits on and other threads wake through its user
//! event. A kqueue is close-on-exec from creation and a child never inherits
//! it, so no spawn can race its setup.
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::time::Duration;

pub(crate) struct Kqueue(OwnedFd);
/// The user event `wake` triggers.
const WAKE: usize = 0;
impl Kqueue {
    /// A queue with its user event registered. `EV_CLEAR` reports each
    /// trigger once, and a trigger nobody has taken yet stays pending.
    pub(crate) fn try_new() -> io::Result<Self> {
        // SAFETY: kqueue takes no arguments and returns a new descriptor.
        let queue = unsafe { libc::kqueue() };
        if queue == -1 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: kqueue returned a new descriptor that nothing else owns.
        let queue = Self(unsafe { OwnedFd::from_raw_fd(queue) });
        queue.change(WAKE, libc::EVFILT_USER, libc::EV_ADD | libc::EV_CLEAR, 0)?;
        Ok(queue)
    }
    pub(crate) fn wake(&self) -> io::Result<()> {
        self.change(WAKE, libc::EVFILT_USER, 0, libc::NOTE_TRIGGER)
    }
    pub(crate) fn change(
        &self,
        ident: usize,
        filter: i16,
        flags: u16,
        fflags: u32,
    ) -> io::Result<()> {
        let change = libc::kevent {
            ident,
            filter,
            flags,
            fflags,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        // SAFETY: one initialized change is read and no events are written.
        let changed = unsafe {
            libc::kevent(
                self.0.as_raw_fd(),
                &change,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        if changed == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    /// Take one event, waiting at most `timeout`, or without limit for None.
    /// A zero timeout takes a pending event without waiting.
    pub(crate) fn wait(&self, timeout: Option<Duration>) -> io::Result<()> {
        let timeout = timeout.map(|timeout| libc::timespec {
            tv_sec: timeout.as_secs() as libc::time_t,
            tv_nsec: timeout.subsec_nanos().into(),
        });
        // SAFETY: kevent is plain data; the zeroed value is only written to.
        let mut event: libc::kevent = unsafe { std::mem::zeroed() };
        // SAFETY: no changes are read, at most one event is written, and the
        // timeout is null or a live timespec.
        let waited = unsafe {
            libc::kevent(
                self.0.as_raw_fd(),
                std::ptr::null(),
                0,
                &mut event,
                1,
                timeout
                    .as_ref()
                    .map_or(std::ptr::null(), std::ptr::from_ref),
            )
        };
        if waited == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
impl AsFd for Kqueue {
    /// poll(2) reports the queue readable while it holds an event.
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::Kqueue;
    use std::os::fd::{AsFd, AsRawFd};
    use std::time::Duration;

    fn readable(queue: &Kqueue) -> bool {
        let mut fd = libc::pollfd {
            fd: queue.as_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one live pollfd is passed and poll does not retain it.
        unsafe { libc::poll(&mut fd, 1, 0) == 1 }
    }

    // A poll(2) waiter sees a wake until the worker takes it, including a
    // wake sent before the wait began.
    #[test]
    fn poll_sees_a_wake_until_it_is_taken() {
        let queue = Kqueue::try_new().unwrap();
        assert!(!readable(&queue));
        queue.wake().unwrap();
        assert!(readable(&queue));
        queue.wait(Some(Duration::ZERO)).unwrap();
        assert!(!readable(&queue));
    }
}
