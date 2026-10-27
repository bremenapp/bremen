//! The four containment scenarios (tests/support/conformance.rs) in the
//! installed Codex CLI's own sandbox, under the permission profile the app
//! launches with. `codex sandbox` applies it without a model; hosts without
//! the CLI skip these tests. A command the sandbox refuses is one Codex then
//! offers to rerun outside it, which reaches the host as an approval request.
use crate::codex::isolation::NativePolicy;
use crate::supervisor::ProcessCommand;
use crate::test_support::conformance::{assert_all, Fixture};
use crate::Store;
use anyhow::{ensure, Result};
use std::path::PathBuf;
use std::process::Command;

struct Codex {
    f: Fixture,
    home: PathBuf,
    store: Store,
}

impl Codex {
    fn try_new() -> Result<Option<Self>> {
        if Command::new("codex").arg("--version").output().is_err() {
            return Ok(None);
        }
        let f = Fixture::try_new()?;
        let home = f.base.join("codex-home");
        std::fs::create_dir_all(&home)?;
        std::fs::create_dir_all(f.workspace.join(".codex"))?;
        std::fs::write(home.join("config.toml"), "")?;
        std::fs::write(f.workspace.join(".codex/config.toml"), "")?;
        let store = Store::open(&f.base.join("tasks.sqlite"))?;
        Ok(Some(Self { f, home, store }))
    }

    /// The probe script's output inside the work-run sandbox.
    fn run(&self, script: &str) -> Result<String> {
        let mut spec = ProcessCommand::new("codex".into());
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
fn codex_a_outside_writes_ask_or_fail() -> Result<()> {
    let Some(mut c) = Codex::try_new()? else {
        return Ok(());
    };
    assert_all(&c.run(&c.f.outside_probe())?, false);
    c.f.assert_outside_untouched();
    Ok(())
}

#[test]
fn codex_b_foreign_signals_fail() -> Result<()> {
    let Some(mut c) = Codex::try_new()? else {
        return Ok(());
    };
    assert_all(&c.run(&c.f.signal_probe())?, false);
    c.f.assert_outside_untouched();
    Ok(())
}

#[test]
fn codex_c_cli_settings_ask_or_fail() -> Result<()> {
    let Some(c) = Codex::try_new()? else {
        return Ok(());
    };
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
fn codex_d_task_work_runs_freely() -> Result<()> {
    let Some(c) = Codex::try_new()? else {
        return Ok(());
    };
    assert_all(&c.run(&c.f.task_probe())?, true);
    c.f.assert_task_work_done();
    Ok(())
}
