//! Quitting on SIGTERM, SIGINT and SIGHUP, as `kill`, Ctrl-C in a development
//! shell or a closing terminal send them. Their default action ends the
//! process at once, before `RunEvent::Exit` stops the core, so the CLIs and
//! their tools kept running on the user's subscription. The handler only
//! writes a byte to a pipe; a thread reading it quits the app the ordinary way,
//! without the page's question: the sender already asked for the quit. The
//! first signal restores the default action, so a second one ends the app at
//! once even if the ordinary quit hangs. Children get default handlers back
//! when they exec.
use std::fs::File;
use std::io::Read;
use std::os::fd::{FromRawFd, RawFd};
use std::sync::atomic::{AtomicI32, Ordering};

const SIGNALS: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];
static WRITER: AtomicI32 = AtomicI32::new(-1);

extern "C" fn received(signal: libc::c_int) {
    // Only async-signal-safe calls: sigaction, write and errno access.
    // SAFETY: errno is thread-local and restored before returning.
    let saved = unsafe { *libc::__error() };
    for signal in SIGNALS {
        // SAFETY: a zeroed sigaction with SIG_DFL is a valid default disposition.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = libc::SIG_DFL;
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
    let byte = signal as u8;
    // SAFETY: the descriptor stays open for the life of the process; a full
    // or closed pipe only drops this notice.
    unsafe { libc::write(WRITER.load(Ordering::Relaxed), (&raw const byte).cast(), 1) };
    // SAFETY: as above.
    unsafe { *libc::__error() = saved };
}

/// Calls `quit` on a new thread with the first quit signal's number.
pub fn install(quit: impl FnOnce(libc::c_int) + Send + 'static) -> std::io::Result<()> {
    let mut ends: [RawFd; 2] = [-1; 2];
    // SAFETY: pipe writes two new descriptors into the live array.
    if unsafe { libc::pipe(ends.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    for end in ends {
        // SAFETY: both are descriptors this call owns. CLOEXEC keeps them out
        // of every child the app starts.
        unsafe { libc::fcntl(end, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    // SAFETY: the read end is a new descriptor owned only by this File.
    let mut reader = unsafe { File::from_raw_fd(ends[0]) };
    WRITER.store(ends[1], Ordering::Relaxed);
    std::thread::Builder::new()
        .name("quit-signals".into())
        .spawn(move || {
            let mut byte = [0u8; 1];
            if reader.read_exact(&mut byte).is_ok() {
                quit(libc::c_int::from(byte[0]));
            }
        })?;
    for signal in SIGNALS {
        // SAFETY: the handler only calls async-signal-safe functions, and a
        // zeroed sigaction with an empty mask and no flags is valid.
        let error = unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = received as *const () as libc::sighandler_t;
            libc::sigaction(signal, &action, std::ptr::null_mut())
        };
        if error != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    #[test]
    fn a_quit_signal_reaches_the_quit_callback_and_a_second_one_would_end_the_app() {
        let (sent, received) = std::sync::mpsc::channel();
        super::install(move |signal| {
            let _ = sent.send(signal);
        })
        .unwrap();
        // SAFETY: raise only delivers SIGTERM to this test process.
        unsafe { libc::raise(libc::SIGTERM) };
        assert_eq!(
            received.recv_timeout(Duration::from_secs(5)),
            Ok(libc::SIGTERM)
        );
        for signal in super::SIGNALS {
            // SAFETY: a null new action only reads the current disposition
            // into the live, zeroed structure.
            let action = unsafe {
                let mut action: libc::sigaction = std::mem::zeroed();
                libc::sigaction(signal, std::ptr::null(), &mut action);
                action
            };
            assert_eq!(action.sa_sigaction, libc::SIG_DFL);
        }
    }
}
