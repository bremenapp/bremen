//! Native PID fixture for app-server diagnostics behind a script launcher.
use super::fixture_cache;
use anyhow::Result;
use std::path::Path;

pub fn install(root: &Path) -> Result<()> {
    fixture_cache::compiled_copy(
        &root.join("native-runtime"),
        "#include <unistd.h>\nint main(void) { for (;;) pause(); }\n",
    )?;
    fixture_cache::script(
        &root.join("codex-code-mode-host"),
        include_str!("codex_host.py"),
    )
}
