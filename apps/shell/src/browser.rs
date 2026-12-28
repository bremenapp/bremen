//! The in-app browser: one per project folder, shared by the user and the
//! task's roles, shown in a task's column or in a window of its own. Only the
//! main web view's page has a capability, so the browser's pages never reach
//! Bremen's commands. The core decides what it may load and where downloads
//! land; this module applies those rules to `WebKit`.
mod chrome;
mod driver;
mod note;
mod tab;

pub use chrome::{go, pause, point, Go};
pub use driver::{picture, ShellDriver};
pub use note::name_recipient;
pub use tab::{detach, place, show};
