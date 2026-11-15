//! The task activity version read before and after a Changes diff. If events or
//! provider tools changed meanwhile, the diff may be partial, so the screen shows
//! the panel as updating instead.
use crate::Store;

impl Store {
    // The diff engines reject overlapping writers while scanning. Their read
    // transactions end before publication, so also detect new task activity
    // after the comparison. Both lookups use existing task indexes.
    pub(super) fn workspace_read_version(
        &self,
        task_id: i64,
    ) -> anyhow::Result<(Option<i64>, Option<i64>)> {
        Ok(self.db.query_row(
            "SELECT (SELECT max(id) FROM events WHERE task_id=?1),
                    (SELECT max(id) FROM agent_tools WHERE task_id=?1)",
            [task_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }
}

#[cfg(test)]
thread_local! {
    static BEFORE_RETURN: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}
#[cfg(test)]
pub(super) fn before_return() {
    if let Some(hook) = BEFORE_RETURN.with_borrow_mut(Option::take) {
        hook();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace;
    use std::path::Path;

    #[test]
    fn paths_match_only_workspace_relative_bytes_without_guessing() {
        let root = Path::new("/work/project");
        for path in [
            "src/file",
            "./src/file",
            "src//./file",
            "/work/project/src/file",
            "/work//project/./src/file",
        ] {
            assert_eq!(
                workspace::relative_path(root, path),
                Some(b"src/file".to_vec()),
                "{path}"
            );
        }
        for path in [
            "",
            ".",
            "../src/file",
            "src/../file",
            "/other/src/file",
            "/work/project-other/src/file",
            "/work/project",
            "bad\0path",
        ] {
            assert_eq!(workspace::relative_path(root, path), None, "{path}");
        }
        for path in ["a/file", "b/file", " spaced \t\n한글", "a\\b", "a%20b"] {
            assert_eq!(
                workspace::relative_path(root, path),
                Some(path.as_bytes().to_vec())
            );
        }
    }

    #[test]
    fn task_activity_during_diff_returns_updating_without_publishing_stale_files(
    ) -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let folder = root.path().join("workspace");
        std::fs::create_dir(&folder)?;
        std::fs::write(folder.join("file"), "before")?;
        let database = root.path().join("tasks.sqlite");
        let mut store = Store::open(&database)?;
        let task = store.create_task("Compare", &folder)?;
        std::fs::write(folder.join("file"), "after")?;
        BEFORE_RETURN.with_borrow_mut(|hook| {
            *hook = Some(Box::new(move || {
                let other = Store::open(&database).unwrap();
                other
                    .db
                    .execute(
                        "INSERT INTO events(task_id,at_ms,kind,data) VALUES(?1,0,'fixture','{}')",
                        [task.id],
                    )
                    .unwrap();
            }));
        });
        let updating = store.workspace_changes(task.id)?;
        assert!(updating.updating && updating.files.is_empty());
        let stable = store.workspace_changes(task.id)?;
        assert!(!stable.updating);
        assert_eq!(stable.files.len(), 1);
        let wire = serde_json::to_value(&stable.files[0])?;
        for key in ["last_attempt_id", "last_role", "modifying_attempt_ids"] {
            assert!(wire.get(key).is_none(), "{key}");
        }
        Ok(())
    }
}
