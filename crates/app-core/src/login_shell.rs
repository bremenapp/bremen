//! The account login shell, shared by PATH discovery and the user terminal.
use std::ffi::{CStr, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

pub(crate) fn login_shell() -> PathBuf {
    // The account's shell, as Terminal opens it; $SHELL is often unset for apps.
    if let Some(shell) = account_shell() {
        if shell.is_absolute() && shell.exists() {
            return shell;
        }
    }
    std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| "/bin/zsh".into())
}

fn account_shell() -> Option<PathBuf> {
    // The reentrant API keeps account data in this call's buffer; getpwuid's
    // shared buffer can be overwritten by another thread. std has no equivalent.
    let mut buffer = vec![0u8; 1024];
    loop {
        let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut result = std::ptr::null_mut();
        // SAFETY: entry, result and buffer are live writable allocations. The
        // buffer size matches its allocation and getuid has no preconditions.
        let error = unsafe {
            libc::getpwuid_r(
                libc::getuid(),
                entry.as_mut_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut result,
            )
        };
        if error == libc::ERANGE {
            buffer.resize(buffer.len().checked_mul(2)?, 0);
            continue;
        }
        if error != 0 || result.is_null() {
            return None;
        }
        // SAFETY: success with a non-null result initializes entry; pw_shell
        // points into buffer, which remains alive until the path is copied.
        let shell = unsafe { CStr::from_ptr((*result).pw_shell) };
        return Some(PathBuf::from(OsStr::from_bytes(shell.to_bytes())));
    }
}
