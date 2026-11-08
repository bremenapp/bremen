//! In-process display hints. SQLite remains the source of truth; hints name
//! what changed but carry no rows, execution authority or retained history.
use crate::Store;
use anyhow::Result;
use rusqlite::functions::FunctionFlags;
use rusqlite::{ffi, Connection};
use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::ffi::{c_char, c_int, c_void, CStr};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

/// Overview changes also invalidate the selected task. Timeline-only commits
/// must not reload every task, account and crew on each streamed text chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Task,
    Overview,
}
/// One committed change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub kind: ChangeKind,
    /// The tasks whose rows changed, in ascending order. None when the change
    /// may show in any task's view: rows of teams, accounts or workspace
    /// leases, rows with no task, or a commit no trigger saw.
    pub tasks: Option<Vec<i64>>,
}
type Listener = dyn Fn(&Change) + Send + Sync;
static SIGNALS: OnceLock<Mutex<HashMap<PathBuf, Weak<Signal>>>> = OnceLock::new();

#[derive(Default)]
pub(crate) struct Signal {
    listeners: Mutex<Vec<Weak<Listener>>>,
}
impl Signal {
    fn for_path(path: &Path) -> Arc<Self> {
        let mut signals = SIGNALS
            .get_or_init(Mutex::default)
            .lock()
            .expect("Change subscription state must not be poisoned");
        if let Some(signal) = signals.get(path).and_then(Weak::upgrade) {
            return signal;
        }
        signals.retain(|_, signal| signal.strong_count() != 0);
        let signal = Arc::new(Self::default());
        signals.insert(path.to_path_buf(), Arc::downgrade(&signal));
        signal
    }

    pub(crate) fn notify(&self, change: &Change) {
        let listeners = {
            let mut listeners = self
                .listeners
                .lock()
                .expect("Change subscription state must not be poisoned");
            listeners.retain(|listener| listener.strong_count() != 0);
            listeners
                .iter()
                .filter_map(Weak::upgrade)
                .collect::<Vec<_>>()
        };
        for listener in listeners {
            // An observer cannot turn a committed write into an execution error.
            #[expect(
                clippy::disallowed_methods,
                reason = "An observer panic must not unwind a committed write or a SQLite callback."
            )]
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listener(change)));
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
        listener: impl Fn(&Change) + Send + Sync + 'static,
    ) -> ChangeSubscription {
        let listener: Arc<Listener> = Arc::new(listener);
        let mut listeners = self
            .notifications
            .signal
            .listeners
            .lock()
            .expect("Change subscription state must not be poisoned");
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
        // SAFETY: both the connection and its boxed context are still alive.
        // Unregister before either is dropped; rusqlite does not expose WAL hooks.
        unsafe {
            ffi::sqlite3_wal_hook(self.db.handle(), None, std::ptr::null_mut());
            ffi::sqlite3_update_hook(self.db.handle(), None, std::ptr::null_mut());
        }
    }
}

// This allocation must outlive its SQLite connection. Store drops db before
// this field; SQLite does not own or free the callback's context pointer.
pub(crate) struct DatabaseNotifications {
    signal: Arc<Signal>,
    checkpoint_pages: c_int,
    overview_dirty: Cell<bool>,
    touched: Arc<Mutex<Touched>>,
}

// The tasks whose rows the open transaction changed. The touch triggers fill
// it; the WAL hook takes it. A rollback leaves its tasks for the next commit,
// which costs at most an extra refresh.
#[derive(Default)]
struct Touched {
    shared: bool,
    tasks: BTreeSet<i64>,
}
impl Touched {
    fn take(&mut self) -> Option<Vec<i64>> {
        let Self { shared, tasks } = std::mem::take(self);
        (!shared && !tasks.is_empty()).then(|| tasks.into_iter().collect())
    }
}

const TOUCH: &str = "bremen_touch";
// These rows name a task but describe what other tasks also show, such as
// which task holds a workspace.
const SHARED_TABLES: [&str; 2] = ["leases", "command_leases"];

// Each table gets temporary triggers on this connection that report the task
// a changed row belongs to, or NULL when it belongs to none. Triggers also see
// WITHOUT ROWID tables, which update_hook does not. Tables created after this
// have no triggers, so a commit that only changes them names no task.
fn install_touch_triggers(db: &Connection, touched: Arc<Mutex<Touched>>) -> Result<()> {
    db.create_scalar_function(TOUCH, 1, FunctionFlags::SQLITE_UTF8, move |context| {
        let task = context.get::<Option<i64>>(0)?;
        if let Ok(mut touched) = touched.lock() {
            match task {
                Some(task) => {
                    touched.tasks.insert(task);
                }
                None => touched.shared = true,
            }
        }
        Ok(None::<i64>)
    })?;
    let tables = db
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut sql = String::new();
    for table in tables {
        let columns = db
            .prepare("SELECT name FROM pragma_table_info(?1)")?
            .query_map([&table], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let has = |column: &str| columns.iter().any(|c| c == column);
        let owner = |row: &str| {
            if SHARED_TABLES.contains(&table.as_str()) {
                "NULL".to_owned()
            } else if table == "tasks" {
                format!("{row}.id")
            } else if has("task_id") {
                format!("{row}.task_id")
            } else if has("attempt_id") {
                format!("(SELECT task_id FROM attempts WHERE id={row}.attempt_id)")
            } else if has("command_id") {
                format!("(SELECT task_id FROM commands WHERE id={row}.command_id)")
            } else {
                "NULL".to_owned()
            }
        };
        for (event, rows) in [
            ("INSERT", &["NEW"][..]),
            ("UPDATE", &["OLD", "NEW"]),
            ("DELETE", &["OLD"]),
        ] {
            let touches = rows
                .iter()
                .map(|row| format!("{TOUCH}({})", owner(row)))
                .collect::<Vec<_>>()
                .join(",");
            write!(
                sql,
                "CREATE TEMP TRIGGER IF NOT EXISTS \"touch_{table}_{event}\" AFTER {event} ON main.\"{table}\" BEGIN SELECT {touches}; END;"
            )?;
        }
    }
    db.execute_batch(&sql)?;
    Ok(())
}

pub(crate) fn install(db: &Connection, path: &Path) -> Result<Box<DatabaseNotifications>> {
    let notifications = Box::new(DatabaseNotifications {
        signal: Signal::for_path(path),
        overview_dirty: Cell::new(false),
        checkpoint_pages: db.pragma_query_value(None, "wal_autocheckpoint", |row| row.get(0))?,
        touched: Arc::default(),
    });
    install_touch_triggers(db, notifications.touched.clone())?;
    // The WAL hook runs after commit and release of the writer lock. A commit
    // hook runs too early and could leave a reader permanently one event behind.
    // Installing it replaces SQLite's default auto-checkpoint hook, so retain
    // its PASSIVE threshold behavior below.
    // SAFETY: the boxed context has a stable address and Store owns it until the
    // hooks are unregistered. SQLite invokes these callbacks on the connection's
    // writer thread; neither callback outlives the connection.
    unsafe {
        ffi::sqlite3_update_hook(
            db.handle(),
            Some(updated),
            (&*notifications as *const DatabaseNotifications)
                .cast_mut()
                .cast(),
        );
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

// These rowid tables supply Home's task status, account usage and crew data.
// update_hook runs before commit: only mark dirty here and publish from WAL.
// A rollback may leave a harmless extra overview hint at the next commit.
// Every WAL commit still emits a change, with the tasks the touch triggers saw.
unsafe extern "C" fn updated(
    context: *mut c_void,
    _operation: c_int,
    _database: *const c_char,
    table: *const c_char,
    _row: i64,
) {
    // SAFETY: SQLite supplies a NUL-terminated table name for this callback.
    let table = unsafe { CStr::from_ptr(table) }.to_bytes();
    if matches!(
        table,
        b"tasks"
            | b"task_teams"
            | b"git_workspaces"
            | b"orchestrations"
            | b"task_details"
            | b"leases"
            | b"command_leases"
            | b"task_limits"
            | b"task_trash"
            | b"provider_snapshots"
            | b"teams"
            | b"team_revisions"
            | b"team_default"
            | b"roles"
            | b"role_revisions"
            | b"team_roles"
    ) {
        // SAFETY: install registered this live, stable context with SQLite.
        unsafe { &*context.cast::<DatabaseNotifications>() }
            .overview_dirty
            .set(true);
    }
}

unsafe extern "C" fn committed(
    context: *mut c_void,
    db: *mut ffi::sqlite3,
    name: *const c_char,
    pages: c_int,
) -> c_int {
    // SAFETY: install registers a stable Box held until after db is closed.
    let notifications = unsafe { &*context.cast::<DatabaseNotifications>() };
    #[expect(
        clippy::disallowed_methods,
        reason = "An observer panic must not unwind a committed write or a SQLite callback."
    )]
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let kind = if notifications.overview_dirty.replace(false) {
            ChangeKind::Overview
        } else {
            ChangeKind::Task
        };
        // A poisoned set cannot say which tasks changed; every view reads again.
        let tasks = notifications
            .touched
            .lock()
            .ok()
            .and_then(|mut touched| touched.take());
        notifications.signal.notify(&Change { kind, tasks });
    }));
    if notifications.checkpoint_pages > 0 && pages >= notifications.checkpoint_pages {
        // Match SQLite's default hook: PASSIVE, no busy wait, ignore its result.
        // SAFETY: SQLite supplied this live connection and database name to its
        // WAL callback, where a passive checkpoint is permitted.
        unsafe { ffi::sqlite3_wal_checkpoint(db, name) };
    }
    ffi::SQLITE_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn overview_hints_follow_committed_home_changes_and_mixed_transactions() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let task = store.create_task("Original request", &workspace)?;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorded = seen.clone();
        let _subscription =
            store.observe_changes(move |change| recorded.lock().unwrap().push(change.kind));

        let tx = store.db.transaction()?;
        tx.execute(
            "UPDATE tasks SET request='Rolled back' WHERE id=?1",
            [task.id],
        )?;
        assert!(seen.lock().unwrap().is_empty());
        tx.rollback()?;
        assert!(seen.lock().unwrap().is_empty());
        assert_eq!(store.task(task.id)?.request, "Original request");

        store.db.execute(
            "UPDATE tasks SET request='Committed' WHERE id=?1",
            [task.id],
        )?;
        assert_eq!(*seen.lock().unwrap(), [ChangeKind::Overview]);
        seen.lock().unwrap().clear();

        // Timeline updates may precede or follow a Home mutation in one commit.
        // Neither order can downgrade the commit to a task-only hint.
        for home_first in [false, true] {
            let tx = store.db.transaction()?;
            let statements = [
                "UPDATE tasks SET request=request||'!' WHERE id=?1",
                "UPDATE timeline_entries SET at_ms=at_ms+1 WHERE task_id=?1",
            ];
            for index in if home_first { [0, 1] } else { [1, 0] } {
                assert!(tx.execute(statements[index], [task.id])? > 0);
            }
            assert!(seen.lock().unwrap().is_empty());
            tx.commit()?;
            assert_eq!(*seen.lock().unwrap(), [ChangeKind::Overview]);
            seen.lock().unwrap().clear();
        }
        store.db.execute(
            "INSERT INTO provider_snapshots(provider,account,data) VALUES('fixture','local','{}')",
            [],
        )?;
        assert_eq!(*seen.lock().unwrap(), [ChangeKind::Overview]);
        Ok(())
    }

    #[test]
    fn streamed_timeline_and_provider_state_commits_only_invalidate_their_task() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let task = store.create_task("Streaming task", &workspace)?;
        store.db.execute(
            "INSERT INTO attempts(task_id,data) VALUES(?1,'{}')",
            [task.id],
        )?;
        let attempt = store.db.last_insert_rowid();
        store.db.execute(
            "INSERT INTO provider_states(attempt_id,data) VALUES(?1,'{}')",
            [attempt],
        )?;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorded = seen.clone();
        let _subscription =
            store.observe_changes(move |change| recorded.lock().unwrap().push(change.clone()));
        let only_task = [Change {
            kind: ChangeKind::Task,
            tasks: Some(vec![task.id]),
        }];

        // This is a WITHOUT ROWID table: update_hook cannot observe its writes,
        // so the change comes from the post-commit WAL hook and its task from
        // the touch trigger.
        let schema: String = store.db.query_row(
            "SELECT sql FROM sqlite_master WHERE name='timeline_entries'",
            [],
            |row| row.get(0),
        )?;
        assert!(schema.contains("WITHOUT ROWID"));
        assert!(
            store.db.execute(
                "UPDATE timeline_entries SET at_ms=at_ms+1 WHERE task_id=?1",
                [task.id]
            )? > 0
        );
        assert_eq!(*seen.lock().unwrap(), only_task);
        seen.lock().unwrap().clear();

        // Rows of an attempt belong to the attempt's task.
        store.db.execute(
            "UPDATE provider_states SET data='{\"plan\":[]}' WHERE attempt_id=?1",
            [attempt],
        )?;
        assert_eq!(*seen.lock().unwrap(), only_task);
        Ok(())
    }

    #[test]
    fn changes_name_their_tasks_unless_any_task_may_show_them() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let first = store.create_task("First", &workspace)?.id;
        let second = store.create_task("Second", &workspace)?.id;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorded = seen.clone();
        let _subscription = store
            .observe_changes(move |change| recorded.lock().unwrap().push(change.tasks.clone()));
        let mut changed = |sql: &str| -> Result<Option<Vec<i64>>> {
            store.db.execute_batch(sql)?;
            let mut seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 1, "{sql}");
            Ok(seen.pop().unwrap())
        };

        let both = format!(
            "BEGIN; UPDATE timeline_entries SET at_ms=at_ms+1 WHERE task_id={second}; UPDATE tasks SET request='x' WHERE id={first}; COMMIT;"
        );
        assert_eq!(changed(&both)?, Some(vec![first, second]));
        // A rollback's tasks may join the next commit, never drop it.
        store.db.execute_batch(&format!(
            "BEGIN; UPDATE tasks SET request='y' WHERE id={second}; ROLLBACK;"
        ))?;
        assert_eq!(
            changed(&format!("UPDATE tasks SET request='z' WHERE id={first}"))?,
            Some(vec![first, second])
        );
        for shared in [
            "INSERT INTO provider_snapshots(provider,account,data) VALUES('fixture','local','{}')",
            "INSERT INTO account_labels(provider,account,product,label) VALUES('p','a','x','Work')",
            "UPDATE task_sequence SET value=value+1",
        ] {
            assert_eq!(changed(shared)?, None, "{shared}");
        }
        // Who holds a workspace shows in every task that wants it.
        let lease = format!(
            "BEGIN; INSERT INTO attempts(id,task_id,data) VALUES(900,{first},'{{}}'); INSERT INTO leases(workspace,task_id,attempt_id) VALUES('w',{first},900); COMMIT;"
        );
        assert_eq!(changed(&lease)?, None);
        Ok(())
    }

    #[test]
    fn every_table_reports_inserts_updates_and_deletes() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::open(&root.path().join("tasks.sqlite"))?;
        let untouched: Vec<String> = store
            .db
            .prepare(
                "SELECT t.name FROM sqlite_master t WHERE t.type='table' AND t.name NOT LIKE 'sqlite_%'
                 AND (SELECT count(*) FROM sqlite_temp_master g WHERE g.type='trigger' AND g.tbl_name=t.name
                      AND g.sql LIKE '%' || ?1 || '(%') != 3",
            )?
            .query_map([TOUCH], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        assert!(untouched.is_empty(), "{untouched:?}");
        Ok(())
    }

    #[test]
    fn changes_are_committed_visible_and_survive_connection_reopen() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("tasks.sqlite");
        let mut store = Store::open(&path)?;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let recorded = seen.clone();
        let source = path.clone();
        let subscription = store.observe_changes(move |_| {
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
        let _subscription = store.observe_changes(move |_| {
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
        store.notifications = super::install(&store.db, &store.path)?;
        let before = std::fs::metadata(&store.path)?.len();
        let _subscription = store.observe_changes(|_| panic!("observer failure"));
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
