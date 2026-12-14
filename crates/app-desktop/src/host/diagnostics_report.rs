//! Copy diagnostics: the versions Bremen runs, the settings that change how
//! it runs tasks, and the last hour of the diagnostics log, as text for a bug
//! report. Account names, emails, projects and tasks stay out, as they do in
//! the log itself.
use super::{AppHost, Result};
use app_core::providers::Provider;
use std::fmt::Write as _;
use std::time::{Duration, SystemTime};

// Product decision: the log's last hour, enough for what just went wrong.
const LOG_SPAN: Duration = Duration::from_secs(60 * 60);

impl AppHost {
    pub(super) fn diagnostics_report(&self) -> Result<String> {
        let mut out = String::new();
        writeln!(
            out,
            "Bremen {}",
            bundle_version().as_deref().unwrap_or("(source build)")
        )?;
        writeln!(
            out,
            "macOS {}",
            macos_version().as_deref().unwrap_or("(unknown)")
        )?;
        for provider in Provider::ALL {
            let copy = self.cli_copies.status(provider);
            let accounts = self
                .settings
                .runtime
                .clients
                .iter()
                .filter(|c| c.provider == provider)
                .count();
            writeln!(
                out,
                "{} {} · {accounts} account(s) connected",
                provider.properties().cli_name,
                copy.version.as_deref().unwrap_or("not installed"),
            )?;
        }
        writeln!(
            out,
            "Settings: CLI updates {}, Claude Code plugins {}",
            if self.settings.cli_auto_update {
                "automatic"
            } else {
                "manual"
            },
            if self.settings.task_execution.inherit_cli_extensions {
                "on"
            } else {
                "off"
            },
        )?;
        writeln!(out)?;
        let since = SystemTime::now()
            .checked_sub(LOG_SPAN)
            .unwrap_or(SystemTime::UNIX_EPOCH);
        out.push_str(&app_core::diagnostics::recent(&self.directory, since));
        Ok(out)
    }
}

/// The version in the running app's Info.plist; none outside an app bundle.
fn bundle_version() -> Option<String> {
    let executable = std::env::current_exe().ok()?;
    let plist = std::fs::read_to_string(executable.parent()?.parent()?.join("Info.plist")).ok()?;
    let after = plist
        .split("<key>CFBundleShortVersionString</key>")
        .nth(1)?;
    let value = after.split("<string>").nth(1)?.split("</string>").next()?;
    Some(value.trim().to_owned())
}

fn macos_version() -> Option<String> {
    let out = std::process::Command::new("/usr/bin/sw_vers")
        .arg("-productVersion")
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}
