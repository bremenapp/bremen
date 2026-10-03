//! Native PID fixture for app-server diagnostics behind a script launcher.
use anyhow::{ensure, Result};
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

pub fn install(root: &Path) -> Result<()> {
    let source = root.join("native-runtime.c");
    fs::write(
        &source,
        "#include <unistd.h>\nint main(void) { for (;;) pause(); }\n",
    )?;
    let compiled = Command::new("/usr/bin/clang")
        .args(["-Wall", "-Wextra", "-Werror", "-o"])
        .arg(root.join("native-runtime"))
        .arg(source)
        .output()?;
    ensure!(
        compiled.status.success(),
        "compile Codex runtime fixture: {}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    let host = root.join("codex-code-mode-host");
    fs::write(&host, include_str!("codex_host.py"))?;
    fs::set_permissions(host, fs::Permissions::from_mode(0o700))?;
    Ok(())
}
