//! The instruction files a saved team's roles read from the repository: the
//! `AGENTS.md` and `CLAUDE.md` at the root of the folder the team last ran
//! in. The CLIs read these files themselves; Bremen only names them, without
//! reading their text. A team that never ran in a folder has none.
use crate::{CrewRef, Store};
use anyhow::Result;
use serde::Serialize;
use std::path::{Path, PathBuf};

/// The files, in the order the Teams page lists them.
const FILES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RepoFiles {
    pub folder: PathBuf,
    /// The names in `FILES` that are files in `folder`, possibly none.
    pub files: Vec<&'static str>,
}

impl Store {
    /// The repository files of the folder `team` last ran in: the task with
    /// the latest call among its tasks and its private copies' tasks. Tasks
    /// without a folder do not count.
    pub fn team_repo_files(&self, team: i64) -> Result<Option<RepoFiles>> {
        let mut query = self.db.prepare(
            "SELECT t.workspace,p.team_id,p.revision FROM tasks t JOIN task_teams p ON p.task_id=t.id \
             WHERE EXISTS(SELECT 1 FROM attempts a WHERE a.task_id=t.id) \
             AND NOT EXISTS(SELECT 1 FROM chat_workspaces c WHERE c.task_id=t.id) \
             ORDER BY (SELECT MAX(a.id) FROM attempts a WHERE a.task_id=t.id) DESC",
        )?;
        let rows = query
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    CrewRef {
                        id: r.get(1)?,
                        revision: r.get(2)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (workspace, pinned) in rows {
            let own = pinned.id == team
                || crate::crews::revision(&self.db, pinned)
                    .is_ok_and(|crew| crew.config.origin == Some(team));
            if own {
                return Ok(Some(repo_files(Path::new(&workspace))));
            }
        }
        Ok(None)
    }
}

fn repo_files(folder: &Path) -> RepoFiles {
    RepoFiles {
        folder: folder.to_path_buf(),
        files: FILES
            .into_iter()
            .filter(|name| folder.join(name).is_file())
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        reason = "Test fixtures fail immediately when setup fails."
    )]
    use crate::Store;
    use rusqlite::params;
    use std::fs;

    fn call(store: &Store, id: i64, task: i64) {
        store
            .db
            .execute(
                "INSERT INTO attempts(id,task_id,data) VALUES(?1,?2,'{}')",
                params![id, task],
            )
            .unwrap();
    }

    #[test]
    fn a_team_shows_the_files_of_the_folder_it_last_ran_in_and_none_before_it_ran() {
        let root = tempfile::tempdir().unwrap();
        let (first, second) = (root.path().join("first"), root.path().join("second"));
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        fs::write(first.join("AGENTS.md"), "first").unwrap();
        fs::write(second.join("CLAUDE.md"), "second").unwrap();
        fs::create_dir(second.join("AGENTS.md")).unwrap();
        let mut store = Store::open(&root.path().join("tasks.sqlite")).unwrap();
        let a = store.create_task("first", &first).unwrap();
        let team = a.crew.unwrap().id;
        let b = store
            .create_task_with_saved_crew("second", &second, Some(team))
            .unwrap();
        assert_eq!(b.crew.unwrap().id, team);
        assert_eq!(store.team_repo_files(team).unwrap(), None, "no call yet");

        call(&store, 1, b.id);
        call(&store, 2, a.id);
        let files = store.team_repo_files(team).unwrap().unwrap();
        assert_eq!(files.folder, first.canonicalize().unwrap());
        assert_eq!(files.files, ["AGENTS.md"]);

        call(&store, 3, b.id);
        let files = store.team_repo_files(team).unwrap().unwrap();
        assert_eq!(files.folder, second.canonicalize().unwrap());
        assert_eq!(
            files.files,
            ["CLAUDE.md"],
            "a folder named AGENTS.md is not a file"
        );
        assert_eq!(store.team_repo_files(team + 1000).unwrap(), None);
    }
}
