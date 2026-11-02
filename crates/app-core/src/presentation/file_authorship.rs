use super::{FileChange, FileChangeRole, Store};
use crate::workspace;
use std::collections::{HashMap, HashSet};
use std::path::Path;

impl Store {
    // The diff engines reject overlapping writers while scanning. Their read
    // transactions end before this projection, so also reject an execution or
    // tool arriving between the diff and its authors. Both lookups use existing
    // task indexes; this does not inspect the filesystem again.
    pub(super) fn file_authorship_version(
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

    pub(super) fn attach_file_authors(
        &self,
        task_id: i64,
        root: &Path,
        files: &mut [FileChange],
    ) -> anyhow::Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        let paths: HashMap<_, _> = files
            .iter()
            .enumerate()
            .map(|(index, file)| (file.path.clone(), index))
            .collect();
        // Select only saved modification paths and pinned role metadata. Do not
        // load command output, paginated timeline text, or current role settings.
        // Attempts own the workspace serially; tool IDs order their observations.
        let mut query = self.db.prepare(
            "SELECT t.attempt_id,json_extract(t.data,'$.tool.FileChange.paths'),
                    json_extract(a.data,'$.assignment.role'),
                    coalesce(json_extract(r.value,'$.name'),json_extract(d.data,'$.definition.name')),
                    coalesce(json_extract(r.value,'$.symbol'),json_extract(d.data,'$.definition.symbol')),
                    json_extract(t.data,'$.observed_files')
             FROM agent_tools t
             JOIN attempts a ON a.id=t.attempt_id AND a.task_id=t.task_id
             LEFT JOIN team_revisions v
               ON v.team_id=json_extract(a.data,'$.assignment.team.team.id')
              AND v.revision=json_extract(a.data,'$.assignment.team.team.revision')
             LEFT JOIN json_each(coalesce(json_extract(v.data,'$.roles'),json_extract(v.data,'$.role_bindings'))) r
               ON json_extract(r.value,'$.id')=json_extract(a.data,'$.assignment.role')
             LEFT JOIN role_revisions d ON d.role_id=json_extract(r.value,'$.role.id')
               AND d.revision=json_extract(r.value,'$.role.revision')
             WHERE t.task_id=?1 AND json_extract(t.data,'$.status')='Completed'
               AND json_type(t.data,'$.tool.FileChange.paths')='array'
             ORDER BY t.id",
        )?;
        let rows = query.query_map([task_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })?;
        let mut seen = HashSet::new();
        for row in rows {
            let (attempt_id, raw_paths, role_id, name, symbol, observed) = row?;
            let observed: Vec<crate::agent_tools::ObservedFile> = observed
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_default();
            let observed: HashMap<_, _> = observed
                .into_iter()
                .map(|file| (file.path, file.state))
                .collect();
            let role = role_id
                .filter(|id| !id.is_empty())
                .map(|id| FileChangeRole {
                    id,
                    name,
                    symbol: symbol
                        .and_then(|s| serde_json::from_value(serde_json::Value::String(s)).ok()),
                });
            for path in serde_json::from_str::<Vec<String>>(&raw_paths)? {
                let Some(index) =
                    workspace::relative_path(root, &path).and_then(|p| paths.get(&p).copied())
                else {
                    continue;
                };
                let file = &mut files[index];
                // Absence cannot distinguish the tool's deletion from a later
                // external recreate/delete cycle. Keep its history, not an author.
                let matches = file.current_state.as_ref().is_some_and(|current| {
                    current.is_some() && observed.get(&file.path) == Some(current)
                });
                file.last_attempt_id = matches.then_some(attempt_id);
                file.last_role = if matches { role.clone() } else { None };
                if seen.insert((index, attempt_id)) {
                    file.modifying_attempt_ids.push(attempt_id);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
thread_local! {
    static BEFORE_AUTHORS: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
}
#[cfg(test)]
pub(super) fn before_authors() {
    if let Some(hook) = BEFORE_AUTHORS.with_borrow_mut(Option::take) {
        hook();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace;
    use crate::AgentTool;
    use crate::AgentToolRun;
    use crate::AgentToolStatus;
    use crate::Attempt;
    use crate::CrewRef;
    use crate::RoleSymbol;
    use rusqlite::params;
    use serde_json::json;

    fn save_attempt(store: &Store, task: i64, id: i64, crew: CrewRef, role: &str) {
        let attempt: Attempt = serde_json::from_value(json!({
            "id":id,"task_id":task,"assignment":{
                "model":{"provider":"openai","account":"local","product":"codex","model":"fixture"},
                "team":{"team":crew,"function":null},
                "role":role,"billing":"Subscription","writes_workspace":true
            },"reason":"fixture","started_ms":0,"ended_ms":1,"last_seq":0,
            "stop_requested":null,"outcome":"Succeeded","stop":null,
            "previous_attempt":null,"previous_seq":null,"input_checkpoint":null
        }))
        .unwrap();
        store
            .db
            .execute(
                "INSERT INTO attempts(id,task_id,data) VALUES(?1,?2,?3)",
                params![id, task, crate::store::encode(&attempt).unwrap()],
            )
            .unwrap();
    }

    fn save_tool(store: &Store, task: i64, attempt: i64, status: AgentToolStatus, tool: AgentTool) {
        let id: i64 = store
            .db
            .query_row("SELECT coalesce(max(id),0)+1 FROM agent_tools", [], |r| {
                r.get(0)
            })
            .unwrap();
        let run = AgentToolRun {
            started_ms: None,
            display: None,
            id,
            attempt_id: attempt,
            turn_id: "turn".into(),
            item_id: id.to_string(),
            status,
            tool,
        };
        let mut data = serde_json::to_value(&run).unwrap();
        if let (AgentToolStatus::Completed, AgentTool::FileChange { paths }) =
            (&run.status, &run.tool)
        {
            data["observed_files"] = serde_json::to_value(crate::agent_tools::observe_files(
                &store.task(task).unwrap().workspace,
                paths,
            ))
            .unwrap();
        }
        store.db.execute("INSERT INTO agent_tools(task_id,attempt_id,turn_id,item_id,data) VALUES(?1,?2,?3,?4,?5)",
            params![task,attempt,run.turn_id,run.item_id,crate::store::encode(&data).unwrap()]).unwrap();
    }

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
    fn workspace_authors_use_saved_tools_and_pinned_roles_not_timeline_or_prose(
    ) -> anyhow::Result<()> {
        use std::fs;
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace)?;
        fs::write(workspace.join("deleted"), "before")?;
        let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
        let task = store.create_task("Authors", &workspace)?;
        let crew = store.default_crew()?;
        let first = &crew.config.roles[0];
        let last = &crew.config.roles[1];
        save_attempt(&store, task.id, 10, crew.reference, &first.id);
        save_attempt(&store, task.id, 20, crew.reference, &last.id);
        fs::create_dir(workspace.join("src"))?;
        for path in ["src/shared", "manual", "command-only", "failed-only"] {
            fs::write(workspace.join(path), "changed\n")?;
        }
        fs::remove_file(workspace.join("deleted"))?;
        let change = |paths: Vec<String>| AgentTool::FileChange { paths };
        save_tool(
            &store,
            task.id,
            10,
            AgentToolStatus::Completed,
            change(vec![
                "./src//shared".into(),
                "src/shared".into(),
                "deleted".into(),
            ]),
        );
        save_tool(
            &store,
            task.id,
            20,
            AgentToolStatus::Completed,
            change(vec![
                format!("{}/src/./shared", task.workspace.display()),
                "/outside/manual".into(),
                "odd�".into(),
            ]),
        );
        save_tool(
            &store,
            task.id,
            20,
            AgentToolStatus::Completed,
            change(vec!["src/shared".into()]),
        );
        for status in [
            AgentToolStatus::Running,
            AgentToolStatus::Failed,
            AgentToolStatus::Declined,
        ] {
            save_tool(
                &store,
                task.id,
                10,
                status,
                change(vec!["src/shared".into(), "failed-only".into()]),
            );
        }
        save_tool(
            &store,
            task.id,
            10,
            AgentToolStatus::Completed,
            AgentTool::Command {
                command: "echo changed > command-only".into(),
                directory: task.workspace.to_string_lossy().into(),
                exit_code: Some(0),
                output: Some("modified manual".into()),
                output_truncated: false,
            },
        );
        // The same path in another task is not evidence for this task.
        let other_dir = root.path().join("other");
        fs::create_dir(&other_dir)?;
        let other = store.create_task("Other", &other_dir)?;
        save_attempt(&store, other.id, 30, crew.reference, &first.id);
        save_tool(
            &store,
            other.id,
            30,
            AgentToolStatus::Completed,
            change(vec!["manual".into()]),
        );
        // Updating current role metadata must not rewrite the attempt's name/symbol.
        let role = store.role_revision(last.definition.unwrap())?;
        let mut renamed = role.definition;
        renamed.name = "Renamed".into();
        renamed.symbol = RoleSymbol::Bug;
        store.update_role(role.reference, renamed, &[])?;
        let diff = store.workspace_changes(task.id)?;
        let shared = diff.files.iter().find(|f| f.path == b"src/shared").unwrap();
        assert_eq!(shared.last_attempt_id, Some(20));
        assert_eq!(shared.modifying_attempt_ids, vec![10, 20]);
        let author = shared.last_role.as_ref().unwrap();
        assert_eq!(author.id, last.id);
        assert_eq!(author.name.as_deref(), Some(last.name.as_str()));
        assert_eq!(author.symbol, Some(last.symbol));
        // macOS may reject non-UTF-8 filenames, but the wire preserves their
        // bytes. A lossy display name must never match an observed UTF-8 path.
        let mut raw = shared.clone();
        raw.path = b"odd\xff".to_vec();
        raw.display_path = "odd�".into();
        raw.last_attempt_id = None;
        raw.last_role = None;
        raw.modifying_attempt_ids.clear();
        store.attach_file_authors(task.id, &task.workspace, std::slice::from_mut(&mut raw))?;
        assert!(raw.last_attempt_id.is_none() && raw.last_role.is_none());
        let deleted = diff.files.iter().find(|f| f.path == b"deleted").unwrap();
        assert!(deleted.last_attempt_id.is_none() && deleted.last_role.is_none());
        assert_eq!(deleted.modifying_attempt_ids, vec![10]);
        let changed_files = diff
            .files
            .iter()
            .filter(|f| f.path != b"src/shared" && f.path != b"deleted");
        for file in changed_files {
            assert!(file.last_attempt_id.is_none(), "{}", file.display_path);
            assert!(file.last_role.is_none());
            assert!(file.modifying_attempt_ids.is_empty());
            let value = serde_json::to_value(file)?;
            assert!(value.get("last_role").unwrap().is_null());
            assert!(value.get("last_attempt_id").unwrap().is_null());
        }
        // Historical assignments retain their role ID but cannot invent metadata.
        store.db.execute(
            "UPDATE attempts SET data=json_remove(data,'$.assignment.team') WHERE id=20",
            [],
        )?;
        let diff = store.workspace_changes(task.id)?;
        let author = diff
            .files
            .iter()
            .find(|f| f.path == b"src/shared")
            .unwrap()
            .last_role
            .as_ref()
            .unwrap();
        assert_eq!(author.id, last.id);
        assert!(author.name.is_none() && author.symbol.is_none());
        // Old serialized diffs remain readable without any attribution fields.
        let old = json!({"path":[120],"display_path":"x","status":"added","additions":1,"deletions":0,"patch":null,"patch_omitted":true});
        let old: FileChange = serde_json::from_value(old)?;
        assert!(
            old.last_attempt_id.is_none()
                && old.last_role.is_none()
                && old.modifying_attempt_ids.is_empty()
        );
        let database = store.path.clone();
        BEFORE_AUTHORS.with_borrow_mut(|hook| {
            *hook = Some(Box::new(move || {
                let other = Store::open(&database).unwrap();
                save_tool(
                    &other,
                    task.id,
                    20,
                    AgentToolStatus::Completed,
                    AgentTool::FileChange {
                        paths: vec!["src/shared".into()],
                    },
                );
            }))
        });
        assert!(store
            .workspace_changes(task.id)
            .unwrap_err()
            .to_string()
            .contains("workspace activity changed"));
        Ok(())
    }

    #[test]
    fn file_authors_require_unchanged_completion_state_in_both_workspace_modes(
    ) -> anyhow::Result<()> {
        use std::fs;
        use std::os::unix::fs::{symlink, PermissionsExt};
        use std::process::Command;
        for managed in [false, true] {
            let root = tempfile::tempdir()?;
            let source = root.path().join("source");
            fs::create_dir(&source)?;
            fs::write(source.join("deleted"), "baseline")?;
            fs::write(source.join("unchanged"), "same bytes")?;
            if managed {
                for args in [
                    vec!["init", "-q"],
                    vec!["add", "."],
                    vec![
                        "-c",
                        "user.name=Fixture",
                        "-c",
                        "user.email=fixture@example.test",
                        "-c",
                        "commit.gpgSign=false",
                        "commit",
                        "-qm",
                        "baseline",
                    ],
                ] {
                    assert!(Command::new("/usr/bin/git")
                        .arg("-C")
                        .arg(&source)
                        .args(args)
                        .status()?
                        .success());
                }
            }
            let mut store = Store::open(&root.path().join("store.sqlite"))?;
            let task = if managed {
                store.create_git_task("Authors", &source)?
            } else {
                store.create_task("Authors", &source)?
            };
            let crew = store.default_crew()?;
            save_attempt(
                &store,
                task.id,
                10,
                crew.reference,
                &crew.config.roles[0].id,
            );
            store.db.execute("UPDATE attempts SET data=json_set(data,'$.ended_ms',null,'$.outcome',null) WHERE id=10", [])?;
            store.db.execute(
                "INSERT INTO leases(workspace,task_id,attempt_id) VALUES(?1,?2,10)",
                params![task.workspace.to_str(), task.id],
            )?;
            let run = AgentToolRun {
                started_ms: None,
                display: None,
                id: 0,
                attempt_id: 10,
                turn_id: "turn".into(),
                item_id: "edit".into(),
                status: AgentToolStatus::Running,
                tool: AgentTool::FileChange {
                    paths: vec![
                        "./file".into(),
                        "mode".into(),
                        "deleted".into(),
                        "link".into(),
                    ],
                },
            };
            let mut run = store.record_agent_tool(run)?;
            fs::write(task.workspace.join("file"), "tool edit")?;
            fs::write(task.workspace.join("mode"), "mode")?;
            fs::set_permissions(
                task.workspace.join("mode"),
                fs::Permissions::from_mode(0o644),
            )?;
            fs::remove_file(task.workspace.join("deleted"))?;
            symlink("file", task.workspace.join("link"))?;
            run.status = AgentToolStatus::Completed;
            let run = store.record_agent_tool(run)?;
            let saved: String =
                store
                    .db
                    .query_row("SELECT data FROM agent_tools WHERE id=?1", [run.id], |r| {
                        r.get(0)
                    })?;
            // Repeated provider terminal delivery must keep the original proof.
            fs::write(task.workspace.join("file"), "user edit")?;
            store.record_agent_tool(run.clone())?;
            let repeated: String =
                store
                    .db
                    .query_row("SELECT data FROM agent_tools WHERE id=?1", [run.id], |r| {
                        r.get(0)
                    })?;
            assert_eq!(saved, repeated);
            store
                .db
                .execute("DELETE FROM leases WHERE attempt_id=10", [])?;
            store.db.execute("UPDATE attempts SET data=json_set(data,'$.ended_ms',1,'$.outcome','Succeeded') WHERE id=10", [])?;
            fs::write(task.workspace.join("unchanged"), "same bytes")?;
            let diff = store.workspace_changes(task.id)?;
            assert!(!diff.files.iter().any(|f| f.path == b"unchanged"));
            let file = diff.files.iter().find(|f| f.path == b"file").unwrap();
            assert!(file.last_attempt_id.is_none() && file.last_role.is_none());
            assert_eq!(file.modifying_attempt_ids, vec![10]);
            let deleted = diff.files.iter().find(|f| f.path == b"deleted").unwrap();
            assert!(deleted.last_attempt_id.is_none() && deleted.last_role.is_none());
            assert_eq!(deleted.modifying_attempt_ids, vec![10]);
            for name in [b"mode".as_slice(), b"link"] {
                let file = diff.files.iter().find(|f| f.path == name).unwrap();
                assert_eq!(
                    file.last_attempt_id,
                    Some(10),
                    "managed={managed}, {name:?}"
                );
                assert_eq!(file.last_role.as_ref().unwrap().id, crew.config.roles[0].id);
            }
            fs::set_permissions(
                task.workspace.join("mode"),
                fs::Permissions::from_mode(0o755),
            )?;
            fs::write(task.workspace.join("deleted"), "external recreation")?;
            fs::remove_file(task.workspace.join("link"))?;
            symlink("mode", task.workspace.join("link"))?;
            let diff = store.workspace_changes(task.id)?;
            for file in &diff.files {
                assert!(
                    file.last_attempt_id.is_none() && file.last_role.is_none(),
                    "{}",
                    file.display_path
                );
                assert_eq!(file.modifying_attempt_ids, vec![10]);
            }
            fs::remove_file(task.workspace.join("deleted"))?;
            let diff = store.workspace_changes(task.id)?;
            let deleted = diff.files.iter().find(|f| f.path == b"deleted").unwrap();
            assert!(deleted.last_attempt_id.is_none() && deleted.last_role.is_none());
            assert_eq!(deleted.modifying_attempt_ids, vec![10]);
            // Restoring the same bytes does not restore the previous writer.
            fs::write(task.workspace.join("file"), "tool edit")?;
            let diff = store.workspace_changes(task.id)?;
            let file = diff.files.iter().find(|f| f.path == b"file").unwrap();
            assert!(file.last_attempt_id.is_none() && file.last_role.is_none());
            // Legacy path-only records cannot prove authorship either.
            store.db.execute(
                "UPDATE agent_tools SET data=json_remove(data,'$.observed_files') WHERE id=?1",
                [run.id],
            )?;
            let diff = store.workspace_changes(task.id)?;
            let file = diff.files.iter().find(|f| f.path == b"file").unwrap();
            assert!(file.last_attempt_id.is_none() && file.last_role.is_none());
            assert_eq!(file.modifying_attempt_ids, vec![10]);
        }
        Ok(())
    }
}
