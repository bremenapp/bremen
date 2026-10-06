//! In-process display hints. SQLite remains the source of truth; hints contain
//! no event payload, execution authority or queue of retained history.
use crate::Store;
use anyhow::Result;
use rusqlite::{ffi, Connection};
use std::{
    collections::HashMap,
    ffi::{c_char, c_int, c_void},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock, Weak},
};

type Listener = dyn Fn() + Send + Sync;
static SIGNALS: OnceLock<Mutex<HashMap<PathBuf, Weak<Signal>>>> = OnceLock::new();

#[derive(Default)]
pub(crate) struct Signal {
    listeners: Mutex<Vec<Weak<Listener>>>,
}
impl Signal {
    fn for_path(path: &Path) -> Arc<Self> {
        let mut signals = SIGNALS.get_or_init(Mutex::default).lock().unwrap();
        if let Some(signal) = signals.get(path).and_then(Weak::upgrade) {
            return signal;
        }
        signals.retain(|_, signal| signal.strong_count() != 0);
        let signal = Arc::new(Self::default());
        signals.insert(path.to_path_buf(), Arc::downgrade(&signal));
        signal
    }

    pub(crate) fn notify(&self) {
        let listeners = {
            let mut listeners = self.listeners.lock().unwrap();
            listeners.retain(|listener| listener.strong_count() != 0);
            listeners
                .iter()
                .filter_map(Weak::upgrade)
                .collect::<Vec<_>>()
        };
        for listener in listeners {
            // An observer cannot turn a committed write into an execution error.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener()));
        }
    }
}

/// Dropping this subscription detaches its listener. A callback already in
/// flight may finish, so listeners must schedule a refresh rather than reenter
/// the store/runtime. Callbacks run on the writer's thread and must not block.
pub struct ChangeSubscription {
    _listener: Arc<Listener>,
    _signal: Arc<Signal>,
}

impl Store {
    pub fn observe_changes(
        &self,
        listener: impl Fn() + Send + Sync + 'static,
    ) -> ChangeSubscription {
        let listener: Arc<Listener> = Arc::new(listener);
        let mut listeners = self.notifications.signal.listeners.lock().unwrap();
        listeners.retain(|listener| listener.strong_count() != 0);
        listeners.push(Arc::downgrade(&listener));
        ChangeSubscription {
            _listener: listener,
            _signal: self.change_signal(),
        }
    }

    pub(crate) fn change_signal(&self) -> Arc<Signal> {
        self.notifications.signal.clone()
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        // Unregister while both the connection and its context are still alive.
        unsafe { ffi::sqlite3_wal_hook(self.db.handle(), None, std::ptr::null_mut()) };
    }
}

// This allocation must outlive its SQLite connection. Store drops db before
// this field; SQLite does not own or free the callback's context pointer.
pub(crate) struct DatabaseNotifications {
    signal: Arc<Signal>,
    checkpoint_pages: c_int,
}
pub(crate) fn install(db: &Connection, path: &Path) -> Result<Box<DatabaseNotifications>> {
    let notifications = Box::new(DatabaseNotifications {
        signal: Signal::for_path(path),
        checkpoint_pages: db.pragma_query_value(None, "wal_autocheckpoint", |row| row.get(0))?,
    });
    // The WAL hook runs after commit and release of the writer lock. A commit
    // hook runs too early and could leave a reader permanently one event behind.
    // Installing it replaces SQLite's default auto-checkpoint hook, so retain
    // its PASSIVE threshold behavior below.
    unsafe {
        ffi::sqlite3_wal_hook(
            db.handle(),
            Some(committed),
            (&*notifications as *const DatabaseNotifications)
                .cast_mut()
                .cast(),
        );
    }
    Ok(notifications)
}

unsafe extern "C" fn committed(
    context: *mut c_void,
    db: *mut ffi::sqlite3,
    name: *const c_char,
    pages: c_int,
) -> c_int {
    // SAFETY: install registers a stable Box held until after db is closed.
    let notifications = unsafe { &*context.cast::<DatabaseNotifications>() };
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        notifications.signal.notify();
    }));
    if notifications.checkpoint_pages > 0 && pages >= notifications.checkpoint_pages {
        // Match SQLite's default hook: PASSIVE, no busy wait, ignore its result.
        unsafe { ffi::sqlite3_wal_checkpoint(db, name) };
    }
    ffi::SQLITE_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn changes_are_committed_visible_and_survive_connection_reopen() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("tasks.sqlite");
        let mut store = Store::open(&path)?;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorded = seen.clone();
        let source = path.clone();
        let subscription = store.observe_changes(move || {
            // This independent reader must see the commit that caused the hint.
            let db =
                Connection::open_with_flags(&source, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .unwrap();
            let value: i64 = db
                .query_row("SELECT value FROM task_sequence", [], |row| row.get(0))
                .unwrap();
            recorded.lock().unwrap().push(value);
        });
        let tx = store.db.transaction()?;
        tx.execute("UPDATE task_sequence SET value=10", [])?;
        assert!(seen.lock().unwrap().is_empty());
        tx.rollback()?;
        assert!(seen.lock().unwrap().is_empty());
        store.db.execute("UPDATE task_sequence SET value=20", [])?;
        assert_eq!(*seen.lock().unwrap(), vec![20]);
        drop(store);
        let store = Store::open(&path)?;
        store.db.execute("UPDATE task_sequence SET value=30", [])?;
        assert_eq!(*seen.lock().unwrap(), vec![20, 30]);
        drop(subscription);
        store.db.execute("UPDATE task_sequence SET value=40", [])?;
        assert_eq!(*seen.lock().unwrap(), vec![20, 30]);
        Ok(())
    }

    #[test]
    fn reads_and_other_databases_do_not_notify() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::open(&root.path().join("tasks.sqlite"))?;
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let _subscription = store.observe_changes(move || {
            count.fetch_add(1, Ordering::Relaxed);
        });
        let reopened = Store::open(&store.path)?;
        reopened.tasks(None, 50)?;
        let other = Store::open(&root.path().join("other.sqlite"))?;
        other.db.execute("UPDATE task_sequence SET value=1", [])?;
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        reopened
            .db
            .execute("UPDATE task_sequence SET value=1", [])?;
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        Ok(())
    }

    #[test]
    fn observer_preserves_automatic_checkpointing_and_cannot_fail_commit() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
        store
            .db
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA wal_autocheckpoint=1;")?;
        store.notifications = install(&store.db, &store.path)?;
        let before = std::fs::metadata(&store.path)?.len();
        let _subscription = store.observe_changes(|| panic!("observer failure"));
        store.db.execute_batch("CREATE TABLE checkpoint_fixture(value BLOB); INSERT INTO checkpoint_fixture VALUES(zeroblob(65536));")?;
        assert!(std::fs::metadata(&store.path)?.len() > before);
        assert_eq!(
            store
                .db
                .query_row("SELECT length(value) FROM checkpoint_fixture", [], |row| {
                    row.get::<_, i64>(0)
                })?,
            65536
        );
        Ok(())
    }
}
