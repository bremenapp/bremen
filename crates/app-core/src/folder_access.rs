//! macOS asks the user before an app reads Desktop, Documents, removable or
//! network folders, and the reading call waits for the answer. A project
//! folder is first read on a probe thread so a pending prompt never holds the
//! host's request queue; a denial names the folder and where to allow it.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::Duration;

const WAIT: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Granted,
    Pending,
    Denied,
}

/// Why a project folder could not be read; the app offers System Settings.
#[derive(Debug)]
pub struct FolderAccessError {
    pub folder: PathBuf,
    pub pending: bool,
}

impl std::fmt::Display for FolderAccessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = self
            .folder
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.folder.display().to_string());
        if self.pending {
            write!(
                f,
                "Waiting for macOS to allow access to “{name}”. Answer the macOS prompt."
            )
        } else {
            write!(f, "{} can't read “{name}”. Allow it in System Settings › Privacy & Security › Files & Folders.", crate::Product::current().display_name)
        }
    }
}

impl std::error::Error for FolderAccessError {}

fn states() -> &'static Mutex<HashMap<PathBuf, State>> {
    static STATES: OnceLock<Mutex<HashMap<PathBuf, State>>> = OnceLock::new();
    STATES.get_or_init(Default::default)
}

/// Fails fast while macOS waits for the user, and when it was refused.
/// A granted folder is not probed again in this process until it is forgotten.
pub fn ensure(folder: &Path) -> anyhow::Result<()> {
    let folder = folder.to_path_buf();
    match states()
        .lock()
        .expect("Folder access state must not be poisoned")
        .get(&folder)
    {
        Some(State::Granted) => return Ok(()),
        Some(State::Pending) => {
            return Err(FolderAccessError {
                folder,
                pending: true,
            }
            .into())
        }
        _ => {}
    }
    states()
        .lock()
        .expect("Folder access state must not be poisoned")
        .insert(folder.clone(), State::Pending);
    let (sent, answer) = mpsc::channel();
    let probe = folder.clone();
    std::thread::spawn(move || {
        let state = match std::fs::read_dir(&probe) {
            Err(e) if e.raw_os_error() == Some(libc::EPERM) => State::Denied,
            // A missing or unreadable folder is reported by the operation itself.
            _ => State::Granted,
        };
        states()
            .lock()
            .expect("Folder access state must not be poisoned")
            .insert(probe, state);
        let _ = sent.send(state);
    });
    match answer.recv_timeout(WAIT).unwrap_or(State::Pending) {
        State::Granted => Ok(()),
        state => Err(FolderAccessError {
            folder,
            pending: state == State::Pending,
        }
        .into()),
    }
}

/// Whether macOS refused this folder or is still asking about it, as far as
/// this process has seen. A caller that only looks at the path skips it.
#[must_use]
pub fn refused_or_pending(folder: &Path) -> bool {
    states()
        .lock()
        .expect("Folder access state must not be poisoned")
        .get(folder)
        .is_some_and(|state| *state != State::Granted)
}

/// Drops what this process saw for `folder`, a removed checkout's Git folder,
/// so each task does not leave an entry behind. macOS still decides access;
/// a later `ensure` only probes again.
pub(crate) fn forget(folder: &Path) {
    states()
        .lock()
        .expect("Folder access state must not be poisoned")
        .remove(folder);
}

/// Whether this process holds any state for `folder`.
#[cfg(test)]
pub(crate) fn seen(folder: &Path) -> bool {
    states().lock().unwrap().contains_key(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_readable_or_missing_folder_passes_and_a_refusal_names_settings() {
        let dir = tempfile::tempdir().unwrap();
        super::ensure(dir.path()).unwrap();
        super::ensure(dir.path()).unwrap();
        assert_eq!(super::states().lock().unwrap()[dir.path()], State::Granted);
        // A missing folder is the operation's error to report, not a consent question.
        super::ensure(&dir.path().join("missing")).unwrap();
        assert!(!super::refused_or_pending(dir.path()));
        states()
            .lock()
            .unwrap()
            .insert(dir.path().join("asking"), State::Pending);
        assert!(super::refused_or_pending(&dir.path().join("asking")));
        let denied = FolderAccessError {
            folder: "/Users/me/Desktop".into(),
            pending: false,
        };
        assert!(
            denied.to_string().contains("“Desktop”")
                && denied.to_string().contains("System Settings")
        );
    }

    #[test]
    fn a_forgotten_folder_is_probed_again_and_others_stay() {
        let dir = tempfile::tempdir().unwrap();
        let refused = dir.path().join("refused");
        states()
            .lock()
            .unwrap()
            .insert(refused.clone(), State::Denied);
        ensure(dir.path()).unwrap();
        forget(dir.path());
        assert!(!seen(dir.path()));
        assert!(refused_or_pending(&refused));
        ensure(dir.path()).unwrap();
        assert_eq!(states().lock().unwrap()[dir.path()], State::Granted);
    }
}
