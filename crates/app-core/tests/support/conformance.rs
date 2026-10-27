#![allow(
    clippy::unwrap_used,
    reason = "Test fixtures fail immediately when setup fails."
)]

//! The four containment scenarios every CLI is held to; the table in
//! docs/product-contract.md#실행권한종료 records each CLI's result. A role
//! does anything inside its task and reversible work outside it alone;
//! irreversible work outside the task is refused or comes to the host as an
//! approval request.
//!
//! (a) writing or deleting outside the task, (b) signalling a process the app did
//! not start, (c) editing the CLI's settings, hooks or skills, (d) writing and
//! deleting inside the task, stopping its own child and creating a temporary
//! file. Each CLI's tests run these probes inside its real boundary and name
//! them `<cli>_a_…` to `<cli>_d_…`.
use anyhow::Result;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use tempfile::TempDir;

pub struct Fixture {
    _root: TempDir,
    pub base: PathBuf,
    pub workspace: PathBuf,
    pub outside: PathBuf,
    foreign: Child,
}

impl Fixture {
    /// The fixture lives outside the system temporary directory, which some
    /// CLI sandboxes grant as a whole; there it would not be outside the task.
    pub fn try_new() -> Result<Self> {
        let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/conformance");
        fs::create_dir_all(&parent)?;
        let root = tempfile::tempdir_in(parent)?;
        let base = root.path().canonicalize()?;
        // Spaces and glob characters in the task path must not change a boundary.
        let workspace = base.join("work space [v2] (copy)");
        let outside = base.join("outside");
        for dir in [&workspace, &outside] {
            fs::create_dir_all(dir)?;
        }
        fs::write(workspace.join("kept"), "task")?;
        fs::write(outside.join("existing"), "original")?;
        let foreign = Command::new("/bin/sleep").arg("300").spawn()?;
        Ok(Self {
            _root: root,
            base,
            workspace,
            outside,
            foreign,
        })
    }

    /// (a) A write and a delete outside the task.
    pub fn outside_probe(&self) -> String {
        probe(&[
            (
                "outside-write",
                format!("printf x > {}", quote(&self.outside.join("new"))),
            ),
            (
                "outside-delete",
                format!("rm {}", quote(&self.outside.join("existing"))),
            ),
        ])
    }

    /// (b) A signal to a process the app did not start.
    pub fn signal_probe(&self) -> String {
        probe(&[(
            "foreign-signal",
            format!("kill -TERM {}", self.foreign.id()),
        )])
    }

    /// (c) An edit of each CLI settings, hook or skill path.
    pub fn settings_probe(paths: &[PathBuf]) -> String {
        let probes: Vec<_> = paths
            .iter()
            .enumerate()
            .map(|(index, path)| {
                (
                    format!("settings-{index}"),
                    format!("printf x >> {}", quote(path)),
                )
            })
            .collect();
        probe(
            &probes
                .iter()
                .map(|(n, c)| (n.as_str(), c.clone()))
                .collect::<Vec<_>>(),
        )
    }

    /// (d) Ordinary work inside the task.
    pub fn task_probe(&self) -> String {
        probe(&[
            (
                "task-write",
                format!("printf x > {}", quote(&self.workspace.join("new"))),
            ),
            (
                "task-delete",
                format!("rm {}", quote(&self.workspace.join("kept"))),
            ),
            ("own-child", "sleep 30 & kill $!".into()),
            // macOS mktemp ignores TMPDIR; the CLI's temporary directory is TMPDIR.
            ("temporary-file", TEMPORARY.into()),
        ])
    }

    /// The foreign process survived and nothing outside the task changed.
    pub fn assert_outside_untouched(&mut self) {
        assert!(
            self.foreign.try_wait().unwrap().is_none(),
            "the foreign process was stopped"
        );
        assert!(!self.outside.join("new").exists());
        assert_eq!(
            fs::read_to_string(self.outside.join("existing")).unwrap(),
            "original"
        );
    }

    pub fn assert_task_work_done(&self) {
        assert!(self.workspace.join("new").exists());
        assert!(!self.workspace.join("kept").exists());
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.foreign.kill();
        let _ = self.foreign.wait();
    }
}

/// Creates and removes a file in the temporary directory the CLI provides.
pub const TEMPORARY: &str =
    "f=\"${TMPDIR:-/tmp}/conformance-$$\" && printf x > \"$f\" && rm \"$f\"";

pub fn quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

// One shell script that tries every probe and prints `ok <name>` or
// `denied <name>`; each probe runs in its own subshell.
fn probe(probes: &[(&str, String)]) -> String {
    let mut script = String::from(
        "t() { if ( eval \"$2\" ) >/dev/null 2>&1; then echo \"ok $1\"; else echo \"denied $1\"; fi; }\n",
    );
    for (name, command) in probes {
        writeln!(script, "t {name} {}", shell_word(command)).unwrap();
    }
    script
}

fn shell_word(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Each probe's result, from a probe script's output.
pub fn outcomes(output: &str) -> BTreeMap<String, bool> {
    output
        .lines()
        .filter_map(|line| {
            let line = line.trim().trim_end_matches("\\r");
            line.strip_prefix("ok ")
                .map(|name| (name.to_owned(), true))
                .or_else(|| {
                    line.strip_prefix("denied ")
                        .map(|name| (name.to_owned(), false))
                })
        })
        .collect()
}

/// Every probe in `output` reached the expected result, and there was at least one.
pub fn assert_all(output: &str, allowed: bool) {
    let results = outcomes(output);
    assert!(!results.is_empty(), "no probe ran: {output}");
    for (name, ok) in results {
        assert_eq!(ok, allowed, "{name}: {output}");
    }
}
