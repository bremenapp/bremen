use crate::supervisor::ProcessCommand;
use anyhow::{Context, Result};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

fn node_directory(executable: &Path) -> Option<PathBuf> {
    let mut launcher = executable.to_path_buf();
    // Check each launcher location before following it: npm's final script is
    // inside node_modules, while its executable Node companion is in bin.
    for _ in 0..40 {
        let directory = launcher.parent()?;
        if fs::metadata(directory.join("node"))
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        {
            return Some(directory.to_path_buf());
        }
        let target = fs::read_link(&launcher).ok()?;
        launcher = if target.is_absolute() {
            target
        } else {
            directory.join(target)
        };
    }
    None
}

/// GUI launches may omit the selected Node installation from PATH. Keep the
/// launcher's own runtime available to both metadata and execution subprocesses.
pub(crate) fn command(executable: &Path) -> Result<ProcessCommand> {
    let mut command = ProcessCommand::new(executable);
    if let Some(directory) = node_directory(executable) {
        let inherited = std::env::var_os("PATH").unwrap_or_default();
        let paths = std::iter::once(directory.clone())
            .chain(std::env::split_paths(&inherited).filter(|path| path != &directory));
        command.env.insert(
            "PATH".into(),
            std::env::join_paths(paths).context("Could not create the CLI runtime search path")?,
        );
    }
    Ok(command)
}
