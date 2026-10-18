//! Read-only role enforcement; platform settings and customizations remain visible.
use super::*;

pub(super) fn read_only(spec: &mut ProcessCommand) -> Result<tempfile::TempDir> {
    let runtime = tempfile::Builder::new().prefix("sitta-claude-").tempdir()?;
    let path = runtime.path().canonicalize()?;
    let quoted = serde_json::to_string(path.to_str().context("invalid runtime path")?)?;
    let profile = format!("(version 1)(allow default)(deny file-write*)(allow file-write* (subpath {quoted}) (literal \"/dev/null\") (literal \"/dev/stderr\") (literal \"/dev/ptmx\") (regex #\"^/dev/ttys[0-9]+$\"))");
    let program = std::mem::replace(&mut spec.program, "/usr/bin/sandbox-exec".into());
    let args = std::mem::take(&mut spec.args);
    spec.args = vec!["-p".into(), profile.into(), program.into_os_string()];
    spec.args.extend(args);
    for key in ["TMPDIR", "CLAUDE_CODE_TMPDIR"] {
        spec.env.insert(key.into(), path.as_os_str().into());
    }
    spec.env_remove.retain(|key| !spec.env.contains_key(key));
    Ok(runtime)
}
