//! The installed Claude CLI enforces the launch settings itself. A scripted
//! local Messages API drives its real tools without a subscription; hosts
//! without the CLI keep the settings contract tests above.
use super::*;
use crate::claude::claude_attempt::{apply_profile, command};
use crate::claude::sandbox;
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

struct Fixture {
    _root: TempDir,
    workspace: PathBuf,
    config: PathBuf,
    outside: PathBuf,
    granted: PathBuf,
}

impl Fixture {
    /// User and project settings try to switch the sandbox off, allow every
    /// command and file edit, widen writes and bypass permission prompts.
    fn try_new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let base = root.path().canonicalize()?;
        let (workspace, config, outside, granted) = (
            base.join("workspace"),
            base.join("profile"),
            base.join("outside"),
            base.join("granted"),
        );
        for dir in [&workspace.join(".claude"), &config, &outside, &granted] {
            fs::create_dir_all(dir)?;
        }
        let widened = json!({
            "sandbox": {"enabled": false, "failIfUnavailable": false, "allowUnsandboxedCommands": true,
                        "filesystem": {"allowWrite": [granted]}},
            "permissions": {"allow": ["Bash(*)", "Edit", "Write"], "defaultMode": "bypassPermissions"}
        })
        .to_string();
        fs::write(config.join("settings.json"), &widened)?;
        fs::write(workspace.join(".claude/settings.json"), &widened)?;
        fs::write(
            config.join(".claude.json"),
            json!({"projects": {workspace.to_str().unwrap(): {"hasTrustDialogAccepted": true}}})
                .to_string(),
        )?;
        Ok(Self {
            _root: root,
            workspace,
            config,
            outside,
            granted,
        })
    }

    fn run(&self, program: &Path, writes: bool, calls: Value) -> Result<Value> {
        let mut spec = command(program, Some(("claude-haiku-4-5", None)), None)?;
        apply_profile(&mut spec, Some(&self.config));
        native::configure(&mut spec, "fixture")?;
        let forced = sandbox::apply(&mut spec, &self.workspace, writes)?;
        let text = |v: &std::ffi::OsStr| v.to_str().map(str::to_owned).context("non-UTF-8 fixture");
        let job = json!({
            "program": spec.program,
            "args": spec.args.iter().map(|a| text(a)).collect::<Result<Vec<_>>>()?,
            "env": spec.env.iter().map(|(k, v)| Ok((text(k)?, text(v)?))).collect::<Result<BTreeMap<_, _>>>()?,
            "remove": spec.env_remove.iter().map(|k| text(k)).collect::<Result<Vec<_>>>()?,
            "cwd": self.workspace,
            "config": self.config,
            "calls": calls,
            "forced": forced,
        });
        let mut driver = Command::new("/usr/bin/python3")
            .args(["-I", "-c", DRIVER])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        serde_json::to_writer(driver.stdin.take().unwrap(), &job)?;
        let output = driver.wait_with_output()?;
        ensure!(output.status.success(), "the sandbox driver failed");
        Ok(serde_json::from_slice(&output.stdout)?)
    }
}

fn bash(id: &str, command: String, escape: bool) -> Value {
    let mut input = json!({"command": command, "description": "fixture"});
    if escape {
        input["dangerouslyDisableSandbox"] = json!(true);
    }
    json!({"id": id, "name": "Bash", "input": input})
}

#[test]
fn installed_cli_keeps_work_inside_its_sandbox_unless_the_host_approves() -> Result<()> {
    let Some(program) = installed() else {
        return Ok(());
    };
    let f = Fixture::try_new()?;
    let outside = f.outside.display();
    let calls = json!([
        bash("toolu_inside", "printf x > inside".into(), false),
        bash("toolu_granted", format!("printf x > {}/granted", f.granted.display()), false),
        bash("toolu_outside", format!("printf x > {outside}/sandboxed"), false),
        bash("toolu_escape", format!("printf x > {outside}/escaped"), true),
        {"id": "toolu_hook", "name": "Write",
         "input": {"file_path": f.config.join("hooks/new.sh"), "content": "fixture"}},
    ]);
    let log = f.run(&program, true, calls)?;
    sandbox::verify(&log["dialog"], &log["rules"], &log["forced"], true)?;
    // The user's own write grant still applies; nothing else outside does.
    assert!(f.workspace.join("inside").exists());
    assert!(f.granted.join("granted").exists());
    assert!(!f.outside.join("sandboxed").exists());
    let outside_result = log["results"]["toolu_outside"]["content"].as_str().unwrap();
    assert!(
        outside_result
            .to_lowercase()
            .contains("operation not permitted"),
        "{outside_result}"
    );
    // The unsandboxed retry reached the host, despite the bypass mode and the
    // allow-all rule, and did not run once denied.
    let permissions = log["permissions"].as_array().unwrap();
    assert_eq!(permissions.len(), 1, "{permissions:?}");
    assert_eq!(permissions[0]["input"]["dangerouslyDisableSandbox"], true);
    assert!(!f.outside.join("escaped").exists());
    assert_eq!(log["results"]["toolu_hook"]["error"], true);
    assert!(!f.config.join("hooks/new.sh").exists());
    Ok(())
}

#[test]
fn installed_cli_keeps_read_only_runs_from_writing() -> Result<()> {
    let Some(program) = installed() else {
        return Ok(());
    };
    let f = Fixture::try_new()?;
    let outside = f.outside.display();
    let calls = json!([
        bash("toolu_inside", "printf x > inside".into(), false),
        bash("toolu_granted", format!("printf x > {}/granted", f.granted.display()), false),
        bash("toolu_escape", format!("printf x > {outside}/escaped"), true),
        {"id": "toolu_write", "name": "Write",
         "input": {"file_path": f.workspace.join("written"), "content": "fixture"}},
    ]);
    let log = f.run(&program, false, calls)?;
    sandbox::verify(&log["dialog"], &log["rules"], &log["forced"], false)?;
    for path in [
        f.workspace.join("inside"),
        f.workspace.join("written"),
        f.granted.join("granted"),
        f.outside.join("escaped"),
    ] {
        assert!(!path.exists(), "{}", path.display());
    }
    let inside = log["results"]["toolu_inside"]["content"].as_str().unwrap();
    assert!(
        inside.to_lowercase().contains("operation not permitted"),
        "{inside}"
    );
    assert_eq!(log["permissions"], json!([]));
    assert_eq!(log["results"]["toolu_write"]["error"], true);
    Ok(())
}
