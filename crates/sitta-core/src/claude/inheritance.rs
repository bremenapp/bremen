//! Process containment for every Claude run; platform settings and
//! customizations remain visible.
use super::*;

use crate::supervisor::SIGNALS;

// Codex applies the same signal rule in its own sandbox; sandboxes cannot
// nest, so Claude's whole run is wrapped instead.

fn contain(spec: &mut ProcessCommand, profile: String) {
    let program = std::mem::replace(&mut spec.program, "/usr/bin/sandbox-exec".into());
    let args = std::mem::take(&mut spec.args);
    spec.args = vec!["-p".into(), profile.into(), program.into_os_string()];
    spec.args.extend(args);
}

pub(super) fn writer(spec: &mut ProcessCommand) {
    contain(spec, format!("(version 1)(allow default){SIGNALS}"));
}

pub(super) fn read_only(spec: &mut ProcessCommand) -> Result<tempfile::TempDir> {
    let runtime = tempfile::Builder::new().prefix("sitta-claude-").tempdir()?;
    let path = runtime.path().canonicalize()?;
    let quoted = serde_json::to_string(path.to_str().context("invalid runtime path")?)?;
    contain(spec, format!("(version 1)(allow default){SIGNALS}(deny file-write*)(allow file-write* (subpath {quoted}) (literal \"/dev/null\") (literal \"/dev/stderr\") (literal \"/dev/ptmx\") (regex #\"^/dev/ttys[0-9]+$\"))"));
    for key in ["TMPDIR", "CLAUDE_CODE_TMPDIR"] {
        spec.env.insert(key.into(), path.as_os_str().into());
    }
    spec.env_remove.retain(|key| !spec.env.contains_key(key));
    Ok(runtime)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Run `script` the way a contained Claude run would start it.
    fn run(wrap: impl Fn(&mut ProcessCommand), script: &str) -> std::process::Output {
        let mut spec = ProcessCommand::new("/bin/sh");
        spec.args = vec!["-c".into(), script.into()];
        wrap(&mut spec);
        std::process::Command::new(&spec.program)
            .args(&spec.args)
            .output()
            .unwrap()
    }

    #[test]
    fn runs_signal_only_their_own_processes() {
        for read_only_run in [false, true] {
            let mut outside = std::process::Command::new("/bin/sleep")
                .arg("30")
                .spawn()
                .unwrap();
            let script = format!(
                "kill {} 2>/dev/null && echo outside; sleep 30 & kill $! && echo own",
                outside.id()
            );
            let output = if read_only_run {
                run(|spec| drop(read_only(spec).unwrap()), &script)
            } else {
                run(writer, &script)
            };
            assert_eq!(
                String::from_utf8_lossy(&output.stdout),
                "own\n",
                "read_only={read_only_run}"
            );
            assert!(
                outside.try_wait().unwrap().is_none(),
                "the outside process keeps running"
            );
            outside.kill().unwrap();
            outside.wait().unwrap();
        }
    }
}
