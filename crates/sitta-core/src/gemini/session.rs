//! Only a closed conversation database crosses the disposable CLI boundary.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
};

pub(super) fn directory(store: &Store) -> PathBuf {
    let mut path = store.path.as_os_str().to_owned();
    path.push(".gemini");
    path.into()
}

fn private_directory(path: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            ensure!(
                fs::symlink_metadata(path)?.file_type().is_dir(),
                "The Gemini storage path is not a directory"
            );
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

pub(super) struct Workspace {
    pub path: PathBuf,
}
impl Drop for Workspace {
    fn drop(&mut self) {
        // Never remove unexpected content. Release this empty directory before
        // the attempt releases its workspace lease after physical cleanup.
        let _ = fs::remove_dir(&self.path);
    }
}

pub(super) fn workspace(store: &Store, task: i64) -> Result<Workspace> {
    let directory = directory(store);
    private_directory(&directory)?;
    // A database may live under a project whose ancestor hooks the CLI loads.
    // Use the disposable profiles' temporary parent and a stable per-task name.
    let mut hash = Sha256::new();
    hash.update(store.path.as_os_str().as_encoded_bytes());
    hash.update(task.to_le_bytes());
    let cwd = std::env::temp_dir()
        .canonicalize()?
        .join(format!("sitta-gemini-cwd-{:x}", hash.finalize()));
    private_directory(&cwd)?;
    ensure!(
        fs::read_dir(&cwd)?.next().is_none(),
        "The dedicated Gemini execution directory is not empty"
    );
    Ok(Workspace { path: cwd })
}

fn filename(session: &str) -> Result<String> {
    ensure!(
        !session.is_empty()
            && session.len() <= 128
            && session
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
        "Invalid Gemini conversation ID"
    );
    Ok(format!("{session}.db"))
}

// Stream into an owner-only temporary file, then atomically replace the snapshot.
// Neither credentials, configuration, hooks nor provider artifacts are copied.
fn copy(source: &Path, destination: &Path, expected: Option<&str>) -> Result<String> {
    ensure!(
        source.canonicalize()? == source
            && destination.parent().unwrap().canonicalize()? == destination.parent().unwrap(),
        "The Gemini conversation path contains a symbolic link"
    );
    let mut input = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(source)?;
    ensure!(
        input.metadata()?.is_file(),
        "The Gemini conversation file is not a regular file"
    );
    let mut output = tempfile::NamedTempFile::new_in(destination.parent().unwrap())?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let size = input.read(&mut buffer)?;
        if size == 0 {
            break;
        }
        hash.update(&buffer[..size]);
        output.write_all(&buffer[..size])?;
    }
    let digest = format!("{:x}", hash.finalize());
    ensure!(
        expected.is_none_or(|v| v == digest),
        "The Gemini conversation file changed"
    );
    output.as_file().sync_all()?;
    output.persist(destination)?;
    Ok(digest)
}

pub(super) fn restore(store: &Store, profile: &Profile, state: &GeminiState) -> Result<()> {
    let name = filename(&state.session_id)?;
    let target = profile.root.join("antigravity-cli/conversations");
    fs::create_dir(&target)?;
    copy(
        &directory(store).join(&name),
        &target.join(name),
        state.session_digest.as_deref(),
    )?;
    Ok(())
}

pub(super) fn save(store: &Store, profile: &Profile, state: &GeminiState) -> Result<String> {
    let name = filename(&state.session_id)?;
    let source = profile
        .root
        .join("antigravity-cli/conversations")
        .join(&name);
    let wal = source.with_file_name(format!("{name}-wal"));
    ensure!(
        !wal.try_exists()? || fs::symlink_metadata(&wal)?.len() == 0,
        "Gemini conversation data is not yet final"
    );
    copy(&source, &directory(store).join(name), None)
}

pub(super) fn previous(store: &Store, owner: &Attempt) -> Result<Option<GeminiState>> {
    if !owner.assignment.writes_workspace {
        return Ok(None);
    }
    let mut query = store
        .db
        .prepare("SELECT data FROM attempts WHERE task_id=?1 AND id<?2 ORDER BY id DESC")?;
    let rows = query.query_map(rusqlite::params![owner.task_id, owner.id], |r| {
        r.get::<_, String>(0)
    })?;
    for raw in rows {
        let previous: Attempt = crate::store::decode(raw?)?;
        if !owner.assignment.same_execution(&previous.assignment) {
            continue;
        }
        if previous.outcome != Some(Outcome::Succeeded)
            || !previous.stop.as_ref().is_some_and(StopEvidence::confirmed)
        {
            return Ok(None);
        }
        let state: Option<GeminiState> = store.provider_state(previous.id)?;
        return Ok(state.filter(|s| {
            s.native_tools
                && s.session_digest.is_some()
                && s.cli_version == CLI_VERSION
                && s.account == owner.assignment.model.account
                && s.isolation_verified
                && !s.protocol_failed
                && s.turn_status == Some(TurnStatus::Completed)
                && s.turn_id.is_some()
                && s.settled_turn == s.turn_id
                && s.fully_idle
                && s.usage_current
                && s.conversation_usage.is_some()
        }));
    }
    Ok(None)
}

pub(super) fn usage_since(total: &Usage, before: Option<&Usage>) -> Result<Usage> {
    let Some(before) = before else {
        return Ok(total.clone());
    };
    ensure!(
        total.model == before.model && total.meter == before.meter,
        "The resumed Gemini usage belongs to a different conversation or model"
    );
    let delta = |value: Option<i64>, old: Option<i64>| -> Result<Option<i64>> {
        match (value, old) {
            (Some(value), Some(old)) => {
                ensure!(
                    value >= old,
                    "Resumed Gemini usage is lower than the saved cumulative usage"
                );
                Ok(Some(value - old))
            }
            _ => Ok(None),
        }
    };
    let mut usage = total.clone();
    usage.input_tokens = delta(total.input_tokens, before.input_tokens)?;
    usage.output_tokens = delta(total.output_tokens, before.output_tokens)?;
    usage.cached_input_tokens = delta(total.cached_input_tokens, before.cached_input_tokens)?;
    usage.reasoning_output_tokens = delta(
        total.reasoning_output_tokens,
        before.reasoning_output_tokens,
    )?;
    Ok(usage)
}

impl Store {
    pub(crate) fn remove_trashed_gemini_sessions(&mut self, task_id: i64) -> Result<()> {
        let directory = directory(self);
        if !directory.try_exists()? {
            return Ok(());
        }
        ensure!(
            directory.canonicalize()? == directory,
            "The Gemini conversation storage path changed"
        );
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let purging: bool = tx.query_row(
            "SELECT purging FROM task_trash WHERE task_id=?1",
            [task_id],
            |r| r.get(0),
        )?;
        ensure!(purging, "The task is not marked for permanent deletion");
        let mut q = tx.prepare("SELECT DISTINCT json_extract(p.data,'$.session_id') FROM provider_states p JOIN attempts a ON a.id=p.attempt_id WHERE a.task_id=?1 AND json_extract(a.data,'$.assignment.model.provider')='google' AND json_extract(p.data,'$.session_id') IS NOT NULL")?;
        let sessions = q
            .query_map([task_id], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(q);
        for session in sessions {
            let shared: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM provider_states p JOIN attempts a ON a.id=p.attempt_id WHERE a.task_id<>?1 AND json_extract(p.data,'$.session_id')=?2)", rusqlite::params![task_id,session], |r| r.get(0))?;
            if shared {
                continue;
            }
            let path = directory.join(filename(&session)?);
            match fs::symlink_metadata(&path) {
                Ok(metadata) => {
                    ensure!(
                        metadata.is_file() && !metadata.file_type().is_symlink(),
                        "The Gemini conversation file changed"
                    );
                    fs::remove_file(path)?;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resumed_usage_charges_only_new_tokens_and_rejects_regressions() {
        let before = Usage {
            meter: "gemini:conversation".into(),
            model: "model".into(),
            input_tokens: Some(200),
            output_tokens: Some(30),
            cached_input_tokens: Some(100),
            cache_creation_input_tokens: None,
            reasoning_output_tokens: Some(20),
            cost: None,
            is_final: false,
        };
        let total = Usage {
            input_tokens: Some(350),
            output_tokens: Some(45),
            cached_input_tokens: Some(150),
            reasoning_output_tokens: Some(25),
            ..before.clone()
        };
        let delta = usage_since(&total, Some(&before)).unwrap();
        assert_eq!(
            (
                delta.input_tokens,
                delta.output_tokens,
                delta.cached_input_tokens,
                delta.reasoning_output_tokens
            ),
            (Some(150), Some(15), Some(50), Some(5))
        );
        for invalid in [
            Usage {
                input_tokens: Some(199),
                ..total.clone()
            },
            Usage {
                output_tokens: Some(29),
                ..total.clone()
            },
            Usage {
                cached_input_tokens: Some(99),
                ..total.clone()
            },
            Usage {
                reasoning_output_tokens: Some(19),
                ..total.clone()
            },
            Usage {
                meter: "gemini:another".into(),
                ..total.clone()
            },
            Usage {
                model: "another".into(),
                ..total.clone()
            },
        ] {
            assert!(usage_since(&invalid, Some(&before)).is_err());
        }
        let unknown = Usage {
            reasoning_output_tokens: None,
            ..before
        };
        assert_eq!(
            usage_since(&total, Some(&unknown))
                .unwrap()
                .reasoning_output_tokens,
            None
        );
    }
}
