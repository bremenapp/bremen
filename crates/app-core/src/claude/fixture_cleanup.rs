//! Retire only Claude sessions recorded by an isolated live test.
use crate::Store;
use anyhow::{ensure, Result};
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) fn retire_fixture(store: &Store, task_id: i64, workspace: &Path) -> Result<()> {
    let mut errors = Vec::new();
    let mut q = store.db.prepare("SELECT DISTINCT json_extract(p.data,'$.session_id') FROM provider_states p JOIN attempts a ON a.id=p.attempt_id WHERE a.task_id=?1 AND json_extract(a.data,'$.assignment.model.provider')='anthropic'")?;
    for id in q.query_map([task_id], |r| r.get::<_, String>(0))? {
        if let Err(error) = remove_session(&claude_home()?, workspace, &id?) {
            errors.push(error.to_string());
        }
    }
    ensure!(errors.is_empty(), "{}", errors.join("\n"));
    Ok(())
}

fn claude_home() -> Result<PathBuf> {
    let home = match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(path) => PathBuf::from(path),
        None => std::env::home_dir()
            .ok_or_else(|| anyhow::anyhow!("missing home"))?
            .join(".claude"),
    };
    Ok(home.canonicalize()?)
}

fn remove_session(home: &Path, workspace: &Path, id: &str) -> Result<()> {
    ensure!(
        id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'),
        "invalid test session id"
    );
    let name = workspace
        .to_string_lossy()
        .replace(|c: char| !c.is_ascii_alphanumeric(), "-");
    let project = home.join("projects").join(name);
    let transcript = project.join(format!("{id}.jsonl"));
    if !transcript.try_exists()? {
        return Ok(());
    }
    ensure!(
        transcript.is_file() && transcript.canonicalize()? == transcript,
        "test transcript path changed"
    );
    for path in [
        project.join(id),
        home.join("file-history").join(id),
        home.join("session-env").join(id),
    ] {
        if !path.try_exists()? {
            continue;
        }
        ensure!(path.canonicalize()? == path, "test session path changed");
        if path.is_dir() {
            fs::remove_dir_all(path)?;
        } else {
            fs::remove_file(path)?;
        }
    }
    fs::remove_file(transcript)?;
    // Only remove empty directories. Other sessions are never ours.
    let _ = fs::remove_dir(project.join("memory"));
    let _ = fs::remove_dir(project);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn removes_only_the_recorded_session_in_the_expected_workspace() -> Result<()> {
        let home = tempfile::tempdir()?;
        let home = home.path().canonicalize()?;
        let project = home.join("projects/-tmp-live");
        let id = "12345678-1234-1234-1234-123456789abc";
        let transcript = project.join(format!("{id}.jsonl"));
        let history = home.join("file-history").join(id);
        fs::create_dir_all(&history)?;
        fs::create_dir_all(&project)?;
        fs::write(&transcript, "")?;
        fs::write(project.join("other.jsonl"), "")?;
        remove_session(&home, Path::new("/tmp/other"), id)?;
        assert!(transcript.exists() && history.exists());
        remove_session(&home, Path::new("/tmp/live"), id)?;
        assert!(!transcript.exists() && !history.exists());
        assert!(project.join("other.jsonl").exists());
        Ok(())
    }
}
