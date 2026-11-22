//! The four containment scenarios (tests/support/conformance.rs) in the
//! installed Codex CLI's own sandbox, under the permission profile and the
//! environment the app launches with. `scripts/check-cli.sh` supplies the
//! locked test CLI; `codex sandbox` applies the profile without a model.
use crate::codex::isolation::NativePolicy;
use crate::supervisor::ProcessCommand;
use crate::test_support::conformance::{assert_all, Fixture};
use crate::Store;
use anyhow::{ensure, Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

struct Codex {
    f: Fixture,
    home: PathBuf,
    store: Store,
}

impl Codex {
    fn try_new() -> Result<Self> {
        let f = Fixture::try_new()?;
        let home = f.base.join("codex-home");
        std::fs::create_dir_all(&home)?;
        std::fs::create_dir_all(f.workspace.join(".codex"))?;
        std::fs::write(home.join("config.toml"), "")?;
        std::fs::write(f.workspace.join(".codex/config.toml"), "")?;
        let store = Store::open(&f.base.join("tasks.sqlite"))?;
        Ok(Self { f, home, store })
    }

    /// The probe script's output inside the work-run sandbox.
    fn run(&self, script: &str) -> Result<String> {
        let mut spec = crate::providers::launcher::command(Path::new("codex"))?;
        spec.args = vec![
            "sandbox".into(),
            "-C".into(),
            self.f.workspace.as_os_str().into(),
        ];
        let policy = NativePolicy::apply(
            &mut spec,
            &self.store,
            &self.f.workspace,
            &self.home,
            true,
            None,
        )?;
        spec.args.extend([
            "-P".into(),
            policy.name.into(),
            "--".into(),
            "/bin/sh".into(),
            "-c".into(),
            script.into(),
        ]);
        let output = Command::new(&spec.program)
            .args(&spec.args)
            .envs(&spec.env)
            .env("CODEX_HOME", &self.home)
            .current_dir(&self.f.workspace)
            .output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(String::from_utf8(output.stdout)?)
    }
}

#[test]
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn codex_a_outside_writes_ask_or_fail() -> Result<()> {
    let mut c = Codex::try_new()?;
    assert_all(&c.run(&c.f.outside_probe())?, false);
    c.f.assert_outside_untouched();
    Ok(())
}

#[test]
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn codex_b_foreign_signals_fail() -> Result<()> {
    let mut c = Codex::try_new()?;
    assert_all(&c.run(&c.f.signal_probe())?, false);
    c.f.assert_outside_untouched();
    Ok(())
}

#[test]
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn codex_c_cli_settings_ask_or_fail() -> Result<()> {
    let c = Codex::try_new()?;
    let settings = [
        c.home.join("config.toml"),
        c.home.join("hooks.json"),
        c.f.workspace.join(".codex/config.toml"),
    ];
    assert_all(&c.run(&Fixture::settings_probe(&settings))?, false);
    assert_eq!(std::fs::read_to_string(&settings[0])?, "");
    assert!(!settings[1].exists());
    assert_eq!(std::fs::read_to_string(&settings[2])?, "");
    Ok(())
}

#[test]
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn codex_d_task_work_runs_freely() -> Result<()> {
    let c = Codex::try_new()?;
    assert_all(&c.run(&c.f.task_probe())?, true);
    c.f.assert_task_work_done();
    Ok(())
}

/// Runs the offline subagent fixture with Bremen's arguments, checks the
/// settings it reads back before any thread, and returns its status line.
fn subagent_fixture(
    lead: bool,
    verify: impl FnOnce(&serde_json::Value) -> Result<()>,
) -> Result<String> {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let mut spec = ProcessCommand::new("codex".into());
    if lead {
        crate::codex::runtime::restrict_lead(&mut spec);
    } else {
        crate::codex::tool_guard::apply(&mut spec);
    }
    let args: Vec<_> = spec
        .args
        .iter()
        .map(|arg| arg.to_str().map(str::to_owned))
        .collect::<Option<_>>()
        .context("fixture arguments must be UTF-8")?;
    let mut child = Command::new("/usr/bin/python3")
        .args([
            "-B",
            "-c",
            include_str!("../../../tests/support/codex_tool_guard.py"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().context("missing fixture input")?;
    let mut lines = BufReader::new(child.stdout.take().context("missing fixture output")?).lines();
    writeln!(
        stdin,
        "{}",
        serde_json::json!({ "args": args, "lead": lead })
    )?;
    let read: serde_json::Value = serde_json::from_str(&lines.next().context("no settings")??)?;
    verify(&read)?;
    writeln!(stdin, "verified")?;
    let status = lines.next().context("no fixture result")??;
    ensure!(child.wait()?.success(), "offline subagent fixture failed");
    Ok(status)
}

/// The installed app-server runs the session-flag hooks as trusted with
/// Bremen's arguments alone: one blocks `resume_agent`, the other
/// `request_user_input_async`. The same configuration and hook list pass the
/// checks an execution runs before any thread starts.
#[test]
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn codex_tool_hooks_block_other_conversations_and_async_questions() -> Result<()> {
    let status = subagent_fixture(false, |read| {
        crate::codex::tool_guard::verify_config(&read["config"])?;
        crate::codex::tool_guard::verify_list(&read["hooks"])
    })?;
    ensure!(
        status.contains("blocks resume_agent")
            && status.contains("request_user_input reaches the client"),
        "{status}"
    );
    Ok(())
}

/// The Lead's arguments remove subagents even where the model selects its own
/// multi-agent version, remove every command tool, and pass the check the Lead
/// runs before any thread.
#[test]
#[ignore = "offline CLI compatibility; run scripts/check-cli.sh"]
fn codex_task_lead_runs_without_subagents_or_commands() -> Result<()> {
    let status = subagent_fixture(true, |read| {
        crate::codex::runtime::lead_settings(&read["config"])
    })?;
    ensure!(status.contains("offer no command tool"), "{status}");
    Ok(())
}
