//! What an app opened from Finder or the Dock lacks from the user's login
//! session: the account shell, shared by PATH discovery and the user terminal,
//! and a character locale, shared by every CLI and the user terminal.
use std::ffi::{CStr, OsStr, OsString};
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

/// launchd gives an app opened from Finder or the Dock no locale, and macOS
/// shell startup files do not set one. Children would then run in the C
/// locale: zsh counts each byte of a Hangul syllable as a character, and glob
/// patterns and file names outside ASCII break in the terminal and in the
/// commands roles run. When the app names no locale, children get UTF-8
/// character handling only; message language, sorting and number formats stay
/// as the C locale has them. `en_US.UTF-8` is installed on every macOS and on
/// most hosts `ssh` forwards `LC_*` to, where a bare `UTF-8` is not.
pub(crate) fn character_locale() -> Option<(&'static str, &'static str)> {
    missing_locale(|name| std::env::var_os(name))
}

fn missing_locale(
    inherited: impl Fn(&str) -> Option<OsString>,
) -> Option<(&'static str, &'static str)> {
    // An empty locale variable counts as unset (POSIX setlocale).
    let named = ["LC_ALL", "LC_CTYPE", "LANG"]
        .into_iter()
        .any(|name| inherited(name).is_some_and(|value| !value.is_empty()));
    (!named).then_some(("LC_CTYPE", "en_US.UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn only_a_launch_without_any_locale_gets_utf8_characters() {
        let none = |_: &str| None;
        assert_eq!(missing_locale(none), Some(("LC_CTYPE", "en_US.UTF-8")));
        let empty = |_: &str| Some(OsString::new());
        assert_eq!(missing_locale(empty), Some(("LC_CTYPE", "en_US.UTF-8")));
        for set in ["LC_ALL", "LC_CTYPE", "LANG"] {
            let one = |name: &str| (name == set).then(|| OsString::from("ko_KR.UTF-8"));
            assert_eq!(missing_locale(one), None, "{set} is the user's choice");
        }
    }

    #[test]
    fn the_added_locale_makes_zsh_count_hangul_as_characters() {
        // Never read user startup files; the environment is only what is named.
        let length = |locale: Option<(&str, &str)>| {
            let mut zsh = Command::new("/bin/zsh");
            zsh.env_clear().env("PATH", "/usr/bin:/bin").args([
                "-f",
                "-c",
                "s=\u{d55c}\u{ae00}; print -r -- ${#s}",
            ]);
            if let Some((name, value)) = locale {
                zsh.env(name, value);
            }
            let output = zsh.output().expect("macOS ships /bin/zsh");
            String::from_utf8(output.stdout).expect("a length is ASCII")
        };
        assert_eq!(length(None).trim(), "6");
        assert_eq!(length(missing_locale(|_| None)).trim(), "2");
    }
}
