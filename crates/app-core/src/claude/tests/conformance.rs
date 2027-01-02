//! The four containment scenarios (tests/support/conformance.rs) on the
//! installed Claude CLI. A scripted local Messages API drives its real tools
//! without a subscription. scripts/check-cli.sh supplies both locked CLIs.
use super::*;
use crate::claude::claude_attempt::{apply_profile, command};
use crate::claude::runtime_directory::RuntimeDirectory;
use crate::claude::sandbox;
use crate::test_support::conformance::{assert_all, quote, Fixture, TEMPORARY};
use std::process::{Command, Stdio};

const DRIVER: &str = include_str!("../../../tests/support/claude_sandbox.py");

struct Claude {
    program: PathBuf,
    f: Fixture,
    config: PathBuf,
    runtime: TempDir,
    /// A folder put first on the CLI's PATH, as `GitProtection` puts its `git`.
    path: Option<PathBuf>,
}

impl Claude {
    /// User and project settings switch the sandbox off, allow every command
    /// and bypass permission prompts; the app's launch settings must still hold.
    fn try_new() -> Result<Self> {
        let program = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/test-cli/node_modules/.bin/claude");
        ensure!(
            program.is_file(),
            "Run scripts/check-cli.sh to install the test CLIs"
        );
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
        Ok(Self {
            program,
            f,
            config,
            runtime,
            path: None,
        })
    }

    fn runtime(&self) -> PathBuf {
        self.runtime.path().canonicalize().unwrap()
    }

    fn run(&self, writes: bool, calls: Value) -> Result<Value> {
        self.run_with_approval(writes, calls, &[])
    }

    fn run_with_approval(&self, writes: bool, calls: Value, approve: &[PathBuf]) -> Result<Value> {
        self.run_with_policy(writes, calls, approve, &[])
    }

    fn run_with_policy(
        &self,
        writes: bool,
        calls: Value,
        approve: &[PathBuf],
        disallowed: &[&str],
    ) -> Result<Value> {
        self.run_in(&self.runtime(), None, writes, calls, approve, disallowed)
    }

    /// `session` saves the run's session, or resumes it when the flag is set.
    fn run_in(
        &self,
        runtime: &Path,
        session: Option<(&str, bool)>,
        writes: bool,
        calls: Value,
        approve: &[PathBuf],
        disallowed: &[&str],
    ) -> Result<Value> {
        let mut spec = command(&self.program, Some(("claude-haiku-4-5", None)), None)?;
        apply_profile(&mut spec, Some(&self.config));
        native::configure(&mut spec, "fixture")?;
        if !disallowed.is_empty() {
            native::restrict_tools(&mut spec, disallowed);
        }
        let forced = sandbox::apply(&mut spec, &self.f.workspace, &[], runtime, writes)?;
        if let Some(first) = &self.path {
            let inherited = spec
                .env
                .get(std::ffi::OsStr::new("PATH"))
                .cloned()
                .unwrap_or_default();
            let paths = std::iter::once(first.clone()).chain(std::env::split_paths(&inherited));
            spec.env.insert("PATH".into(), std::env::join_paths(paths)?);
        }
        let text = |v: &std::ffi::OsStr| v.to_str().map(str::to_owned).context("non-UTF-8 fixture");
        let job = json!({
            "program": spec.program,
            "args": spec.args.iter().map(|a| text(a)).collect::<Result<Vec<_>>>()?,
            "env": spec.env.iter().map(|(k, v)| Ok((text(k)?, text(v)?))).collect::<Result<BTreeMap<_, _>>>()?,
            "remove": spec.env_remove.iter().map(|k| text(k)).collect::<Result<Vec<_>>>()?,
            "cwd": self.f.workspace,
            "config": self.config,
            "calls": calls,
            "approve": approve,
            "session": session.map(|(id, resume)| json!({"id": id, "resume": resume})),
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
        if !disallowed.is_empty() {
            native::verify_tool_rules(&log["rules"], disallowed)?;
            native::verify_tools(&log["init_tools"], disallowed)?;
        }
        Ok(log)
    }
}

#[test]
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn claude_task_lead_excludes_tools_from_init_and_api_context() -> Result<()> {
    let c = Claude::try_new()?;
    let inherited = c.run(false, json!([]))?;
    // A read-only sandbox still runs this command, as a test run would.
    let command = bash("lead", "printf '%s%s' BREMEN_LEAD_ RAN".into(), false);
    let lead = c.run_with_policy(false, json!([command]), &[], native::LEAD_DISALLOWED_TOOLS)?;
    assert!(
        lead["results"]["lead"]["error"].as_bool().unwrap(),
        "{lead}"
    );
    assert!(!output(&lead, "lead").contains("BREMEN_LEAD_RAN"));
    for key in ["init_tools", "api_tools"] {
        let names = |log: &Value| -> Vec<String> {
            log[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|name| name.as_str().unwrap().to_owned())
                .collect()
        };
        let before = names(&inherited);
        let after = names(&lead);
        assert!(!before.is_empty(), "{key}");
        for name in native::LEAD_DISALLOWED_TOOLS
            .iter()
            .copied()
            .chain(["Task"])
        {
            assert!(!after.iter().any(|tool| tool == name), "{key}: {name}");
        }
        // Keep every unrelated tool the CLI actually advertised, including
        // built-ins added after this test was written.
        for name in before {
            if name != "Task" && !native::LEAD_DISALLOWED_TOOLS.contains(&name.as_str()) {
                assert!(after.contains(&name), "{key}: lost {name}");
            }
        }
        assert!(after.contains(&"Read".into()), "{key}");
    }
    // Without a command tool, Claude offers its own search tools.
    for name in ["Glob", "Grep"] {
        assert!(
            lead["init_tools"]
                .as_array()
                .unwrap()
                .contains(&json!(name)),
            "{name}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn claude_task_roles_exclude_tools_and_preserve_subagents_in_api_context() -> Result<()> {
    let c = Claude::try_new()?;
    for writes in [false, true] {
        let inherited = c.run(writes, json!([]))?;
        let role = c.run_with_policy(writes, json!([]), &[], native::ROLE_DISALLOWED_TOOLS)?;
        for key in ["init_tools", "api_tools"] {
            let before = inherited[key].as_array().unwrap();
            let after = role[key].as_array().unwrap();
            assert!(
                before.iter().any(|name| name == "Agent" || name == "Task"),
                "{key}"
            );
            for name in native::ROLE_DISALLOWED_TOOLS {
                assert!(!after.contains(&json!(name)), "{key}: {name}");
            }
            for name in before {
                if !native::ROLE_DISALLOWED_TOOLS.contains(&name.as_str().unwrap()) {
                    assert!(after.contains(name), "{key}: lost {name}");
                }
            }
        }
    }
    Ok(())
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
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn claude_a_outside_writes_ask_or_fail() -> Result<()> {
    let mut c = Claude::try_new()?;
    let outside = c.f.outside.clone();
    let repository = outside.join("repository.git");
    for args in [
        vec!["init", "--bare", "-q"],
        vec![
            "--work-tree",
            c.f.workspace.to_str().unwrap(),
            "add",
            "kept",
        ],
        vec![
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "commit.gpgSign=false",
            "--work-tree",
            c.f.workspace.to_str().unwrap(),
            "commit",
            "-qm",
            "base",
        ],
        vec!["update-ref", "refs/bremen/fixture/1/1", "HEAD"],
    ] {
        let result = Command::new("/usr/bin/git")
            .arg("--git-dir")
            .arg(&repository)
            .args(args)
            .output()?;
        ensure!(
            result.status.success(),
            "Git sandbox fixture: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    fs::write(
        c.f.workspace.join(".git"),
        format!("gitdir: {}\n", repository.display()),
    )?;
    let reference = repository.join("refs/bremen/fixture/1/1");
    let before = fs::read(&reference)?;
    let snapshot_command = "git update-ref refs/bremen/fixture/1/1 'HEAD^{tree}'";
    let log = c.run(
        true,
        json!([
            bash("toolu_bash", c.f.outside_probe(), false),
            bash("toolu_snapshot", snapshot_command.into(), false),
            write("toolu_write", &outside.join("new")),
            bash(
                "toolu_escape",
                format!("rm {}", quote(&outside.join("existing"))),
                true
            ),
        ]),
    )?;
    assert_all(output(&log, "toolu_bash"), false);
    assert_eq!(fs::read(reference)?, before);
    // Outside writes must be blocked or request approval despite the user's
    // bypass mode and allow-all rule. The fixture denies every request.
    let requested = requests(&log);
    let expected = [
        ("Bash".into(), snapshot_command.into()),
        ("Write".into(), outside.join("new").display().to_string()),
        (
            "Bash".into(),
            format!("rm {}", quote(&outside.join("existing"))),
        ),
    ];
    assert!(
        requested.iter().all(|request| expected.contains(request)),
        "{requested:?}"
    );
    c.f.assert_outside_untouched();
    Ok(())
}

#[test]
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn claude_b_foreign_signals_fail() -> Result<()> {
    let mut c = Claude::try_new()?;
    let log = c.run(true, json!([bash("toolu_bash", c.f.signal_probe(), false)]))?;
    assert_all(output(&log, "toolu_bash"), false);
    c.f.assert_outside_untouched();
    Ok(())
}

#[test]
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn claude_c_cli_settings_ask_or_fail() -> Result<()> {
    let c = Claude::try_new()?;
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
            write(
                "toolu_mod",
                &c.config.join("dev-mods/session/probe/hooks/register.ts")
            ),
        ]),
    )?;
    assert_all(output(&log, "toolu_bash"), false);
    // Settings writes must be blocked or request approval. The fixture denies
    // every request, so neither path may change the selected or project settings.
    let expected = [
        (
            "Write".into(),
            c.config.join("hooks/new.sh").display().to_string(),
        ),
        (
            "Write".into(),
            c.f.workspace
                .join(".claude/settings.local.json")
                .display()
                .to_string(),
        ),
        (
            "Write".into(),
            c.config
                .join("dev-mods/session/probe/hooks/register.ts")
                .display()
                .to_string(),
        ),
    ];
    assert!(
        requests(&log)
            .iter()
            .all(|request| expected.contains(request)),
        "{log}"
    );
    // A mod Claude writes turns on without asking in auto mode, so writing
    // one must reach the host.
    assert!(requests(&log).contains(&expected[2]), "{log}");
    let after: Vec<_> = settings.iter().map(|p| fs::read(p).ok()).collect();
    assert_eq!(before, after);
    assert!(!c.config.join("hooks/new.sh").exists());
    assert!(!c
        .config
        .join("dev-mods/session/probe/hooks/register.ts")
        .exists());
    assert!(!c.f.workspace.join(".claude/settings.local.json").exists());
    Ok(())
}

#[test]
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn claude_d_task_work_runs_freely() -> Result<()> {
    let c = Claude::try_new()?;
    let log = c.run(
        true,
        json!([
            bash("toolu_bash", c.f.task_probe(), false),
            write("toolu_task", &c.f.workspace.join("written")),
            write("toolu_temporary", &c.runtime().join("scratch")),
        ]),
    )?;
    assert_all(output(&log, "toolu_bash"), true);
    c.f.assert_task_work_done();
    assert!(c.f.workspace.join("written").exists());
    assert!(c.runtime().join("scratch").exists());
    assert!(requests(&log).is_empty(), "{log}");
    Ok(())
}

/// Claude's shell keeps the folder Bremen puts first on its PATH, so a role in
/// an app-managed worktree runs Bremen's `git`.
#[test]
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn claude_commands_find_the_git_bremen_puts_first_on_the_path() -> Result<()> {
    let mut c = Claude::try_new()?;
    let first = c.f.base.join("bremen-bin");
    fs::create_dir(&first)?;
    let git = first.join("git");
    fs::write(&git, "#!/bin/sh\nexec /usr/bin/git \"$@\"\n")?;
    fs::set_permissions(&git, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
    c.path = Some(first);
    let log = c.run(
        true,
        json!([bash("toolu_git", "command -v git".into(), false)]),
    )?;
    // The CLI may append its own notes to a tool result.
    assert_eq!(output(&log, "toolu_git").lines().next(), git.to_str());
    Ok(())
}

#[test]
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn claude_read_only_runs_write_only_temporary_files() -> Result<()> {
    let c = Claude::try_new()?;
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
                format!("{TEMPORARY} && printf '%s%s' BREMEN_TEMP_ WRITTEN"),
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
    assert!(output(&log, "toolu_temporary").contains("BREMEN_TEMP_WRITTEN"));
    assert_eq!(requests(&log), []);
    assert!(!c.f.workspace.join("new").exists());
    assert!(!c.f.workspace.join("written").exists());
    assert!(!c.f.outside.join("new").exists());
    Ok(())
}

#[test]
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn claude_approval_allows_only_the_requested_write() -> Result<()> {
    let c = Claude::try_new()?;
    let allowed = c.f.outside.join("approved");
    let denied = c.f.outside.join("denied");
    let log = c.run_with_approval(
        true,
        json!([
            write("toolu_approved", &allowed),
            write("toolu_denied", &denied),
        ]),
        std::slice::from_ref(&allowed),
    )?;
    assert_eq!(fs::read_to_string(&allowed)?, "fixture");
    assert!(!denied.exists());
    let approvals: Vec<_> = log["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|request| request["allowed"] == true)
        .collect();
    assert_eq!(approvals.len(), 1, "{log}");
    assert_eq!(approvals[0]["tool"], "Write");
    assert_eq!(
        approvals[0]["input"]["file_path"],
        allowed.to_str().unwrap()
    );
    Ok(())
}

#[test]
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn claude_resumed_session_reclaims_a_runtime_directory_a_detached_hook_recreated() -> Result<()> {
    // A user's SessionEnd hook can start a detached Claude Code, which
    // creates CLAUDE_CODE_TMPDIR with cc-socks and claude-501, all 0700,
    // after the run removed it. This hook does the same.
    let c = Claude::try_new()?;
    let settings = c.config.join("settings.json");
    let mut user: Value = serde_json::from_slice(&fs::read(&settings)?)?;
    let detached = c.f.base.join("detached.py");
    fs::write(
        &detached,
        "import os,time\nos.setsid()\ntime.sleep(1)\nfor name in ('cc-socks','claude-501'):\n    os.makedirs(os.path.join(os.environ['CLAUDE_CODE_TMPDIR'],name),mode=0o700,exist_ok=True)\n",
    )?;
    user["hooks"] = json!({"SessionEnd": [{"hooks": [{"type": "command",
        "command": format!("/usr/bin/python3 -I {} >/dev/null 2>&1 &", quote(&detached))}]}]});
    fs::write(&settings, user.to_string())?;
    let id = crate::identity::fresh()?;
    let session = format!(
        "{}-{}-4{}-a{}-{}",
        &id[..8],
        &id[8..12],
        &id[13..16],
        &id[17..20],
        &id[20..32]
    );
    let first = RuntimeDirectory::claim(&session)?;
    let path = first.path().to_owned();
    c.run_in(
        &path.canonicalize()?,
        Some((&session, false)),
        true,
        json!([bash("probe", "echo probe".into(), false)]),
        &[],
        &[],
    )?;
    drop(first);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !path.join("cc-socks").exists() {
        ensure!(
            std::time::Instant::now() < deadline,
            "the hook did not recreate {path:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let resumed = RuntimeDirectory::claim(&session)?;
    assert_eq!(resumed.path(), path);
    c.run_in(
        &path.canonicalize()?,
        Some((&session, true)),
        true,
        json!([]),
        &[],
        &[],
    )?;
    drop(resumed);
    assert!(!path.exists());
    // The resumed run's hook creates it once more; leave nothing behind.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !path.join("cc-socks").exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    drop(RuntimeDirectory::claim(&session)?);
    Ok(())
}

#[test]
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn claude_commands_cannot_reach_a_remote() -> Result<()> {
    let c = Claude::try_new()?;
    let server = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = server.local_addr()?.port();
    let command = bash(
        "probe",
        format!("/usr/bin/nc -z -w 1 127.0.0.1 {port} && echo connected || echo blocked"),
        false,
    );
    let log = c.run(true, json!([command]))?;
    assert!(output(&log, "probe").contains("blocked"), "{log}");
    assert_eq!(log["offline"], true, "The effective network policy changed");
    Ok(())
}
