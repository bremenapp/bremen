//! The in-app browser: one window per project folder, shared by the user and
//! the task's roles. The window has no capability, so its pages never reach
//! Bremen's commands. The core decides what it may load and where downloads
//! land; this module applies those rules to `WebKit`.
mod chrome;
mod driver;
mod note;
mod tab;

pub use driver::ShellDriver;
pub use tab::show;
