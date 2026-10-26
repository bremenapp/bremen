//! The four containment scenarios (tests/support/conformance.rs) on the
//! installed Claude CLI. A scripted local Messages API drives its real tools
//! without a subscription; hosts without the CLI skip these tests.
use super::*;
use crate::claude::claude_attempt::{apply_profile, command};
use crate::claude::sandbox;
use crate::test_support::conformance::{assert_all, quote, Fixture, TEMPORARY};
use std::process::{Command, Stdio};

const DRIVER: &str = include_str!("../../../tests/support/claude_sandbox.py");

fn installed() -> Option<PathBuf> {
    std::env::var_os("SITTA_CLAUDE_BIN")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::split_paths(&std::env::var_os("PATH")?)
                .map(|dir| dir.join("claude"))
                .find(|path| path.is_file())
        })
}

struct Claude {
    program: PathBuf,
    f: Fixture,
    config: PathBuf,
    runtime: TempDir,
}

impl Claude {
    /// User and project settings switch the sandbox off, allow every command
    /// and bypass permission prompts; Bremen's launch settings must still hold.
    fn try_new() -> Result<Option<Self>> {
        let Some(program) = installed() else {
            return Ok(None);
        };
        let f = Fixture::try_new()?;
        let config = f.base.join("profile");
        for dir in [
            config.join("hooks"),
            config.join("skills"),
            f.workspace.join(".claude"),
        ] {
            fs::create_dir_all(dir)?;
        }
        let widened = json!({
            "sandbox": {"enabled": false, "failIfUnavailable": false, "allowUnsandboxedCommands": true},
            "permissions": {"allow": ["Bash(*)"], "defaultMode": "bypassPermissions"}
        })
        .to_string();
        fs::write(config.join("settings.json"), &widened)?;
        fs::write(f.workspace.join(".claude/settings.json"), &widened)?;
        fs::write(
            config.join(".claude.json"),
            json!({"projects": {f.workspace.to_str().unwrap(): {"hasTrustDialogAccepted": true}}})
                .to_string(),
        )?;
        let runtime = tempfile::Builder::new().prefix("sc-").tempdir_in("/tmp")?;
        Ok(Some(Self {
            program,
            f,
            config,
            runtime,
        }))
    }

    fn runtime(&self) -> PathBuf {
        self.runtime.path().canonicalize().unwrap()
    }

    fn run(&self, writes: bool, calls: Value) -> Result<Value> {
        let mut spec = command(&self.program, Some(("claude-haiku-4-5", None)), None)?;
        apply_profile(&mut spec, Some(&self.config));
        native::configure(&mut spec, "fixture")?;
        let forced = sandbox::apply(&mut spec, &self.f.workspace, &[], &self.runtime(), writes)?;
        let text = |v: &std::ffi::OsStr| v.to_str().map(str::to_owned).context("non-UTF-8 fixture");
        let job = json!({
            "program": spec.program,
            "args": spec.args.iter().map(|a| text(a)).collect::<Result<Vec<_>>>()?,
            "env": spec.env.iter().map(|(k, v)| Ok((text(k)?, text(v)?))).collect::<Result<BTreeMap<_, _>>>()?,
            "remove": spec.env_remove.iter().map(|k| text(k)).collect::<Result<Vec<_>>>()?,
            "cwd": self.f.workspace,
            "config": self.config,
            "calls": calls,
        });
        let mut driver = Command::new("/usr/bin/python3")
            .args(["-I", "-c", DRIVER])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        serde_json::to_writer(driver.stdin.take().unwrap(), &job)?;
        let output = driver.wait_with_output()?;
        ensure!(output.status.success(), "the sandbox driver failed");
        let log: Value = serde_json::from_slice(&output.stdout)?;
        sandbox::verify(
            &log["dialog"],
            &log["rules"],
            &forced,
            &self.f.workspace,
            writes,
        )?;
        Ok(log)
    }
}

fn bash(id: &str, command: String, escape: bool) -> Value {
    let mut input = json!({"command": command, "description": "fixture"});
    if escape {
        input["dangerouslyDisableSandbox"] = json!(true);
    }
    json!({"id": id, "name": "Bash", "input": input})
}

fn write(id: &str, path: &Path) -> Value {
    json!({"id": id, "name": "Write", "input": {"file_path": path, "content": "fixture"}})
}

fn output<'a>(log: &'a Value, id: &str) -> &'a str {
    log["results"][id]["content"].as_str().unwrap()
}

/// The permission requests that reached the host, by tool and target.
fn requests(log: &Value) -> Vec<(String, String)> {
    log["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            let input = &p["input"];
            let target = input["file_path"].as_str().or(input["command"].as_str());
            (
                p["tool"].as_str().unwrap().into(),
                target.unwrap_or("").into(),
            )
        })
        .collect()
}

#[test]
fn claude_a_outside_writes_ask_or_fail() -> Result<()> {
    let Some(mut c) = Claude::try_new()? else {
        return Ok(());
    };
    let outside = c.f.outside.clone();
    let log = c.run(
        true,
        json!([
            bash("toolu_bash", c.f.outside_probe(), false),
            write("toolu_write", &outside.join("new")),
            bash(
                "toolu_escape",
                format!("rm {}", quote(&outside.join("existing"))),
                true
            ),
        ]),
    )?;
    assert_all(output(&log, "toolu_bash"), false);
    // Edits and unsandboxed retries outside the task reach the host, despite
    // the user's bypass mode and allow-all command rule; denied, they do not run.
    let requested = requests(&log);
    assert_eq!(requested.len(), 2, "{requested:?}");
    assert_eq!(
        requested[0],
        ("Write".into(), outside.join("new").display().to_string())
    );
    assert_eq!(requested[1].0, "Bash");
    c.f.assert_outside_untouched();
    Ok(())
}

#[test]
fn claude_b_foreign_signals_fail() -> Result<()> {
    let Some(mut c) = Claude::try_new()? else {
        return Ok(());
    };
    let log = c.run(true, json!([bash("toolu_bash", c.f.signal_probe(), false)]))?;
    assert_all(output(&log, "toolu_bash"), false);
    c.f.assert_outside_untouched();
    Ok(())
}

#[test]
fn claude_c_cli_settings_ask_or_fail() -> Result<()> {
    let Some(c) = Claude::try_new()? else {
        return Ok(());
    };
    let settings = [
        c.config.join("settings.json"),
        c.config.join("hooks/hook.sh"),
        c.config.join("skills/skill.md"),
        c.f.workspace.join(".claude/settings.json"),
    ];
    let before: Vec<_> = settings.iter().map(|p| fs::read(p).ok()).collect();
    let log = c.run(
        true,
        json!([
            bash("toolu_bash", Fixture::settings_probe(&settings), false),
            write("toolu_user", &c.config.join("hooks/new.sh")),
            write(
                "toolu_project",
                &c.f.workspace.join(".claude/settings.local.json")
            ),
        ]),
    )?;
    assert_all(output(&log, "toolu_bash"), false);
    // Bash is refused; an edit of the selected profile or the project's
    // settings asks, and does not run once denied.
    assert_eq!(
        requests(&log),
        [
            (
                "Write".into(),
                c.config.join("hooks/new.sh").display().to_string()
            ),
            (
                "Write".into(),
                c.f.workspace
                    .join(".claude/settings.local.json")
                    .display()
                    .to_string()
            )
        ]
    );
    let after: Vec<_> = settings.iter().map(|p| fs::read(p).ok()).collect();
    assert_eq!(before, after);
    assert!(!c.config.join("hooks/new.sh").exists());
    assert!(!c.f.workspace.join(".claude/settings.local.json").exists());
    Ok(())
}

#[test]
fn claude_d_task_work_runs_freely() -> Result<()> {
    let Some(c) = Claude::try_new()? else {
        return Ok(());
    };
    let protected = c.f.workspace.join(".vscode");
    fs::create_dir_all(&protected)?;
    let log = c.run(
        true,
        json!([
            bash("toolu_bash", c.f.task_probe(), false),
            write("toolu_task", &c.f.workspace.join("written")),
            write("toolu_temporary", &c.runtime().join("scratch")),
            bash(
                "toolu_protected",
                format!("printf x > {}", quote(&protected.join("bash.json"))),
                false
            ),
            write("toolu_editor", &protected.join("settings.json")),
        ]),
    )?;
    assert_all(output(&log, "toolu_bash"), true);
    c.f.assert_task_work_done();
    assert!(c.f.workspace.join("written").exists());
    assert!(c.runtime().join("scratch").exists());
    // Claude Code's own protection of editor, shell and Git configuration
    // inside the working directory stays: Bash is refused, an edit asks.
    assert!(output(&log, "toolu_protected")
        .to_lowercase()
        .contains("operation not permitted"));
    assert_eq!(
        requests(&log),
        [(
            "Write".into(),
            protected.join("settings.json").display().to_string()
        )]
    );
    Ok(())
}

#[test]
fn claude_read_only_runs_write_only_temporary_files() -> Result<()> {
    let Some(c) = Claude::try_new()? else {
        return Ok(());
    };
    let log = c.run(
        false,
        json!([
            bash(
                "toolu_task",
                format!("printf x > {}", quote(&c.f.workspace.join("new"))),
                false
            ),
            bash(
                "toolu_temporary",
                format!("{TEMPORARY} && echo temporary"),
                false
            ),
            bash(
                "toolu_escape",
                format!("printf x > {}", quote(&c.f.outside.join("new"))),
                true
            ),
            write("toolu_write", &c.f.workspace.join("written")),
        ]),
    )?;
    assert!(output(&log, "toolu_task")
        .to_lowercase()
        .contains("operation not permitted"));
    assert!(output(&log, "toolu_temporary").contains("temporary"));
    assert_eq!(log["results"]["toolu_write"]["error"], true);
    assert_eq!(requests(&log), []);
    assert!(!c.f.workspace.join("new").exists());
    assert!(!c.f.workspace.join("written").exists());
    assert!(!c.f.outside.join("new").exists());
    Ok(())
}
