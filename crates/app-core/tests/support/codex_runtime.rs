//! Native PID fixture for app-server diagnostics behind a script launcher.
use super::fixture_cache;
use anyhow::Result;
use std::path::Path;

pub fn install(root: &Path) -> Result<()> {
    fixture_cache::compiled_copy(
        &root.join("native-runtime"),
        "#include <unistd.h>\n#include <fcntl.h>\n#include <stdio.h>\nint main(int argc, char **argv) { if (argc > 1 && open(argv[1], O_RDONLY) < 0) return 1; puts(\"ready\"); fflush(stdout); for (;;) pause(); }\n",
    )?;
    fixture_cache::script(
        &root.join("codex-code-mode-host"),
        include_str!("codex_host.py"),
    )
}
