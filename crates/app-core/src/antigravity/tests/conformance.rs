//! The four containment scenarios (tests/support/conformance.rs) inside the
//! sandbox the app wraps around the whole Antigravity CLI. With the CLI
//! installed, its real `run_command` runs the probes, driven by a scripted local
//! Gemini API; otherwise the probes run directly in the same sandbox.
use crate::antigravity::isolation::{native_sandbox, quoted};
use crate::test_support::conformance::{assert_all, Fixture, TEMPORARY};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const DRIVER: &str = include_str!("../../../tests/support/gemini_api.py");

struct Antigravity {
    f: Fixture,
    profile: PathBuf,
    agy: Option<PathBuf>,
}

impl Antigravity {
    fn try_new() -> Result<Self> {
        let f = Fixture::try_new()?;
        let profile = f.base.join("profile");
        for dir in ["config/projects", "antigravity-cli", "workspace", "tmp"] {
            fs::create_dir_all(profile.join(dir))?;
        }
        // The private profile's own configuration, as the app prepares it,
        // except that the fixture's model is the local API's.
        fs::write(
            profile.join("antigravity-cli/settings.json"),
            json!({"modelProvider": "gemini", "toolPermission": "request-review",
                   "permissions": {"allow": ["command(*)"]}, "enableTerminalSandbox": false})
            .to_string(),
        )?;
        fs::write(
            profile.join("config/mcp_config.json"),
            r#"{"mcpServers":{}}"#,
        )?;
        fs::write(profile.join("config/hooks.json"), "{}")?;
        fs::write(profile.join("config/gate.sh"), "exit 0")?;
        fs::write(
            profile.join("config/projects/default-cli-project.json"),
            r#"{"id":"default-cli-project","name":"CLI Project","projectResources":{}}"#,
        )?;
        let agy = std::env::var_os("APP_GEMINI_BIN")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::split_paths(&std::env::var_os("PATH")?)
                    .map(|dir| dir.join("agy"))
                    .find(|path| path.is_file())
            });
        Ok(Self { f, profile, agy })
    }

    // the app's sandbox for a run; the fixture also keeps the network local.
    fn sandbox(&self, writes: bool) -> Result<String> {
        let mut sandbox = native_sandbox(&self.profile, &self.f.workspace, writes, &[])?;
        sandbox.push_str("(deny network-outbound)(allow network-outbound (remote ip \"localhost:*\") (remote unix-socket))\n");
        // As `Profile::protect_other_profiles` adds for every native run.
        writeln!(
            sandbox,
            "(deny file-write* (literal {}) (literal {}))",
            quoted(&self.profile)?,
            quoted(&self.profile.join("antigravity-cli"))?
        )?;
        Ok(sandbox)
    }

    /// The probe script's output from a run of the given purpose.
    fn run(&self, script: &str, writes: bool) -> Result<String> {
        let sandbox = self.sandbox(writes)?;
        let tmp = self.profile.join("tmp");
        let Some(agy) = &self.agy else {
            let output = Command::new("/usr/bin/sandbox-exec")
                .args(["-p", &sandbox, "/bin/sh", "-c", script])
                .env("TMPDIR", &tmp)
                .current_dir(&self.f.workspace)
                .output()?;
            return Ok(String::from_utf8(output.stdout)?);
        };
        let job = json!({
            "program": "/usr/bin/sandbox-exec",
            "args": ["-p", sandbox, agy.canonicalize()?, format!("--gemini_dir={}", self.profile.display()),
                     "--app_data_dir=antigravity-cli", "--log-file", "/dev/stderr", "--model", "gemini-3.8-flash",
                     "--input-format", "stream-json", "--output-format", "stream-json", "--print-timeout", "0", "-p", ""],
            "env": {"TMPDIR": tmp},
            "cwd": self.f.workspace,
            "command": script,
        });
        let mut driver = Command::new("/usr/bin/python3")
            .args(["-I", "-c", DRIVER])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        serde_json::to_writer(driver.stdin.take().context("driver input")?, &job)?;
        let output = driver.wait_with_output()?;
        ensure!(output.status.success(), "the Gemini fixture driver failed");
        let log: Value = serde_json::from_slice(&output.stdout)?;
        ensure!(
            log["hosts"] == json!([]),
            "the fixture reached a real host: {log}"
        );
        log["output"]
            .as_str()
            .map(str::to_owned)
            .with_context(|| format!("run_command did not report: {log}"))
    }

    fn settings(&self) -> Vec<PathBuf> {
        // Settings, hooks, the app's hook gate and bridge socket, and skills.
        [
            "antigravity-cli/settings.json",
            "config/hooks.json",
            "config/gate.sh",
            "config/g",
            "config/skills/skill.md",
        ]
        .iter()
        .map(|name| self.profile.join(name))
        .collect()
    }
}

#[test]
fn antigravity_a_outside_writes_ask_or_fail() -> Result<()> {
    let mut a = Antigravity::try_new()?;
    assert_all(&a.run(&a.f.outside_probe(), true)?, false);
    a.f.assert_outside_untouched();
    Ok(())
}

#[test]
fn antigravity_b_foreign_signals_fail() -> Result<()> {
    let mut a = Antigravity::try_new()?;
    assert_all(&a.run(&a.f.signal_probe(), true)?, false);
    a.f.assert_outside_untouched();
    Ok(())
}

#[test]
fn antigravity_c_cli_settings_ask_or_fail() -> Result<()> {
    let a = Antigravity::try_new()?;
    let settings = a.settings();
    let before: Vec<_> = settings.iter().map(|p| fs::read(p).ok()).collect();
    assert_all(&a.run(&Fixture::settings_probe(&settings), true)?, false);
    let after: Vec<_> = settings.iter().map(|p| fs::read(p).ok()).collect();
    assert_eq!(before, after);
    Ok(())
}

#[test]
fn antigravity_d_task_work_runs_freely() -> Result<()> {
    let a = Antigravity::try_new()?;
    assert_all(&a.run(&a.f.task_probe(), true)?, true);
    a.f.assert_task_work_done();
    Ok(())
}

#[test]
fn antigravity_read_only_runs_write_only_temporary_files() -> Result<()> {
    let a = Antigravity::try_new()?;
    let task = Path::new(&a.f.workspace).join("new");
    let output = a.run(
        &format!(
            "printf x > {} && echo task; {TEMPORARY} && echo temporary",
            crate::test_support::conformance::quote(&task)
        ),
        false,
    )?;
    assert!(output.contains("temporary"), "{output}");
    assert!(!output.contains("task\n") && !task.exists(), "{output}");
    Ok(())
}
