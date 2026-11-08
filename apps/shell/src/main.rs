//! Bremen's macOS shell: one window whose web view draws every screen from
//! apps/web. The page owns screen state and reads the core through `core`;
//! the shell relays those requests to the host unchanged, forwards change
//! hints, and does what needs macOS: the window, menus, quitting, sleep, the
//! Dock, files, the clipboard and notifications.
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
mod tray;
#[cfg(target_os = "macos")]
mod updates;
#[cfg(target_os = "macos")]
mod window;

#[cfg(target_os = "macos")]
fn main() {
    window::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("Bremen runs on macOS.");
}
