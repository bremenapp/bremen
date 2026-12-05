//! Bremen's macOS shell: one window whose web view draws every screen from
//! apps/web. The page owns screen state and reads the core through `core`;
//! the shell relays those requests to the host unchanged, forwards change
//! hints, and does what needs macOS: the window, menus, the menu bar item,
//! quitting, sleep, the Dock icon and badge, task links, files, the clipboard,
//! notifications, and opening links and paths in other apps.
#![cfg_attr(
    not(target_os = "macos"),
    allow(unused, reason = "The shell runs on macOS only.")
)]

#[cfg(target_os = "macos")]
mod attachments;
#[cfg(target_os = "macos")]
mod browser;
#[cfg(target_os = "macos")]
#[macro_use]
mod command_list;
#[cfg(target_os = "macos")]
mod commands;
#[cfg(target_os = "macos")]
mod link;
#[cfg(target_os = "macos")]
mod menu;
#[cfg(target_os = "macos")]
mod native;
#[cfg(target_os = "macos")]
mod preview;
#[cfg(target_os = "macos")]
mod signals;
#[cfg(target_os = "macos")]
mod tray;
#[cfg(target_os = "macos")]
mod update;
#[cfg(target_os = "macos")]
mod window;

#[cfg(target_os = "macos")]
fn main() {
    raise_open_file_limit();
    window::run();
}

/// Product decision: launchd starts an app with a soft limit of 256 open
/// files. A task with a Lead and three roles holds about 22, so ten busy tasks
/// with their terminals and Git calls could reach it and fail to start a CLI.
/// Raise the soft limit to this, within the hard limit; the CLIs inherit it.
#[cfg(target_os = "macos")]
const OPEN_FILES: libc::rlim_t = 8192;

#[cfg(target_os = "macos")]
fn raise_open_file_limit() {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` is a valid rlimit for getrlimit to fill and setrlimit to read.
    unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) != 0 {
            return;
        }
        let wanted = limit.rlim_max.min(OPEN_FILES);
        if limit.rlim_cur < wanted {
            limit.rlim_cur = wanted;
            // A refusal leaves the old limit, which still works for most use.
            libc::setrlimit(libc::RLIMIT_NOFILE, &limit);
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[test]
    fn the_open_file_limit_rises_within_the_hard_limit() {
        super::raise_open_file_limit();
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: `limit` is a valid rlimit for getrlimit to fill.
        let read = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) };
        assert_eq!(read, 0);
        assert!(limit.rlim_cur >= limit.rlim_max.min(super::OPEN_FILES));
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("Bremen runs on macOS.");
}
