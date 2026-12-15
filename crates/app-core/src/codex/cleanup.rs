//! Retire only conversations recorded for a permanently deleted App task.
//! No model turn, thread resume, credential copy or provider-store editing.
use super::codex_attempt::{self, MetadataProcess};
use super::protocol::{self, CodexState};
use super::runtime;
use super::wire::{self, Wire};
use crate::providers::{Client, Provider};
use crate::supervisor::ProcessCommand;
use crate::Store;
use anyhow::{ensure, Context, Result};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Pin the original storage independently of later account/settings changes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Storage {
    executable: PathBuf,
    home: PathBuf,
    resolved_home: PathBuf,
    sqlite_home: Option<PathBuf>,
}

pub(super) fn use_index(spec: &mut ProcessCommand, database: &Path) -> Result<()> {
    spec.args.extend([
        "-c".into(),
        format!("sqlite_home={}", serde_json::to_string(database)?).into(),
    ]);
    Ok(())
}

impl Storage {
    pub(super) fn verify_index(&self, expected: &Path) -> Result<()> {
        ensure!(
            self.sqlite_home.as_deref() == Some(expected),
            "Codex opened a different database location"
        );
        Ok(())
    }

    pub(super) fn capture(executable: &Path, initialized: &Value, pid: i32) -> Result<Self> {
        let home = runtime::home(initialized)?.logical;
        Ok(Self {
            executable: executable.to_owned(),
            resolved_home: home.canonicalize()?,
            home,
            // config/read omits environment-derived SQLite locations. Observe
            // only this server's open file paths, including launcher overrides.
            // Missing evidence must not block normal execution or become a
            // guessed default location for a later deletion.
            sqlite_home: database_home(pid).ok().flatten(),
        })
    }
}

// Darwin exposes vnode paths without reading the files or process environment.
// libc has the nested vnode structure but not these two proc_info.h wrappers.
#[repr(C)]
struct FileInfo {
    open_flags: u32,
    status: u32,
    offset: i64,
    file_type: i32,
    guard_flags: u32,
}

#[repr(C)]
struct VnodeFdPath {
    file: FileInfo,
    vnode: libc::vnode_info_path,
}

fn database_home(pid: i32) -> Result<Option<PathBuf>> {
    let mut fds = vec![
        libc::proc_fdinfo {
            proc_fd: 0,
            proc_fdtype: 0
        };
        8192
    ];
    let bytes = std::mem::size_of_val(fds.as_slice());
    // SAFETY: fds is a live, initialized allocation of exactly bytes bytes.
    // proc_pidinfo writes complete proc_fdinfo entries and retains no pointer.
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDLISTFDS,
            0,
            fds.as_mut_ptr().cast(),
            bytes as i32,
        )
    };
    ensure!(
        read > 0 && (read as usize) < bytes,
        "Codex open file paths are unavailable"
    );
    let mut homes = BTreeSet::new();
    for fd in fds
        .iter()
        .take(read as usize / std::mem::size_of::<libc::proc_fdinfo>())
    {
        if fd.proc_fdtype != libc::PROX_FDTYPE_VNODE as u32 {
            continue;
        }
        let mut info = MaybeUninit::<VnodeFdPath>::uninit();
        // SAFETY: the buffer matches Darwin's vnode_fdinfowithpath layout.
        // A closed descriptor is skipped; only a full initialized result is read.
        let n = unsafe {
            libc::proc_pidfdinfo(
                pid,
                fd.proc_fd,
                2,
                info.as_mut_ptr().cast(),
                std::mem::size_of::<VnodeFdPath>() as i32,
            )
        };
        if n as usize != std::mem::size_of::<VnodeFdPath>() {
            continue;
        }
        // SAFETY: proc_pidfdinfo reported a complete vnode_fdinfowithpath.
        let info = unsafe { info.assume_init() };
        let path = info
            .vnode
            .vip_path
            .iter()
            .flatten()
            .take_while(|b| **b != 0)
            .map(|b| *b as u8)
            .collect();
        let path = PathBuf::from(OsString::from_vec(path));
        let is_state = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_prefix("state_"))
            .and_then(|s| s.strip_suffix(".sqlite"))
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
        if is_state {
            if let Some(parent) = path.parent().filter(|p| p.is_absolute()) {
                homes.insert(parent.to_owned());
            }
        }
    }
    Ok((homes.len() == 1).then(|| {
        homes
            .into_iter()
            .next()
            .expect("One database directory was observed")
    }))
}

struct Connection {
    wire: Wire,
    process: MetadataProcess,
    storage: Storage,
}

impl Connection {
    fn try_new(
        executable: &Path,
        profile: Option<&Path>,
        saved: Option<&Storage>,
        workspace: &Path,
    ) -> Result<Self> {
        let mut spec = codex_attempt::command(executable, true)?;
        if let Some(saved) = saved {
            ensure!(
                saved.home.canonicalize()? == saved.resolved_home,
                "The original Codex storage path changed; cleanup is pending"
            );
            spec.env
                .insert("CODEX_HOME".into(), saved.home.as_os_str().into());
            if let Some(database) = &saved.sqlite_home {
                ensure!(
                    database.canonicalize()? == *database,
                    "The original Codex database path changed; cleanup is pending"
                );
                use_index(&mut spec, database)?;
            }
        } else {
            codex_attempt::apply_profile(&mut spec, profile);
        }
        let mut command = Command::new(&spec.program);
        command
            .args(&spec.args)
            .envs(&spec.env)
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Prefer the original project's settings for legacy records, but a
        // deleted project must not prevent querying a conversation in the home.
        let fallback = std::env::temp_dir();
        let cwd = saved.map(|s| s.home.as_path()).unwrap_or_else(|| {
            if workspace.is_dir() {
                workspace
            } else {
                &fallback
            }
        });
        command.current_dir(cwd);
        for name in &spec.env_remove {
            command.env_remove(name);
        }
        let child = command
            .spawn()
            .context("Could not start Codex to remove this task's conversations")?;
        let (process, stream) = codex_attempt::metadata_wire(child);
        let mut wire = stream?;
        let initialized = codex_attempt::initialize(&mut wire)?;
        if let Some(saved) = saved {
            ensure!(
                runtime::home(&initialized)?.logical.canonicalize()? == saved.resolved_home,
                "Codex opened a different storage location; cleanup is pending"
            );
        }
        let pid = runtime::process_id(&mut wire)?;
        let storage = Storage::capture(executable, &initialized, pid)?;
        if let Some(expected) = saved.and_then(|s| s.sqlite_home.as_deref()) {
            storage
                .verify_index(expected)
                .context("Codex cleanup is pending")?;
        }
        Ok(Self {
            wire,
            process,
            storage,
        })
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.wire
            .call(method, params, codex_attempt::metadata_event)
    }
}

struct Conversation {
    id: String,
    state: CodexState,
    attempts: Vec<i64>,
}

fn conversations(store: &Store, task_id: i64) -> Result<Vec<Conversation>> {
    let mut states = {
        let mut q = store.db.prepare("SELECT p.attempt_id,p.data FROM provider_states p JOIN attempts a ON a.id=p.attempt_id WHERE a.task_id=?1 AND json_extract(a.data,'$.assignment.model.provider')='openai' AND json_extract(a.data,'$.assignment.model.product')='codex' ORDER BY a.id DESC")?;
        let states = q
            .query_map([task_id], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?
            .map(|r| {
                let (attempt, data) = r?;
                Ok((attempt, crate::store::decode::<CodexState>(data)?))
            })
            .collect::<Result<Vec<_>>>()?;
        states
    };
    // Known bindings come first so older, incomplete snapshots can share their
    // evidence. Distinct databases must each be retired, even for the same ID.
    states.sort_by_key(|(_, s)| {
        std::cmp::Reverse(
            s.storage
                .as_ref()
                .map_or(0, |s| 1 + usize::from(s.sqlite_home.is_some())),
        )
    });
    let mut threads: BTreeMap<String, Vec<Conversation>> = BTreeMap::new();
    for (attempt, state) in states {
        let Some(id) = state.thread_id.clone() else {
            continue;
        };
        let bindings = threads.entry(id.clone()).or_default();
        ensure!(
            bindings.iter().all(|c| c.state.account == state.account),
            "The Codex conversation has conflicting account records; cleanup is pending"
        );
        let previous = bindings
            .iter_mut()
            .find(|c| match (&c.state.storage, &state.storage) {
                (Some(a), Some(b)) => {
                    a.resolved_home == b.resolved_home
                        && (b.sqlite_home.is_none() || a.sqlite_home == b.sqlite_home)
                }
                (_, None) => true,
                (None, Some(_)) => false,
            });
        if let Some(previous) = previous {
            ensure!(
                previous.state.workspace.is_none()
                    || state.workspace.is_none()
                    || previous.state.workspace == state.workspace,
                "The Codex conversation has conflicting working directories; cleanup is pending"
            );
            if previous.state.workspace.is_none() {
                previous.state.workspace = state.workspace;
            }
            previous.attempts.push(attempt);
            previous.state.conversation_deleted &= state.conversation_deleted;
        } else {
            bindings.push(Conversation {
                id,
                state,
                attempts: vec![attempt],
            });
        }
    }
    Ok(threads.into_values().flatten().collect())
}

pub(crate) fn purge(
    store: &mut Store,
    task_id: i64,
    workspace: &Path,
    clients: &[Client],
) -> Result<()> {
    let purging: bool = store.db.query_row(
        "SELECT purging FROM task_trash WHERE task_id=?1",
        [task_id],
        |r| r.get(0),
    )?;
    ensure!(purging, "The task is not marked for permanent deletion");
    for conversation in conversations(store, task_id)? {
        let Conversation { id, state, .. } = &conversation;
        if state.conversation_deleted {
            continue;
        }
        let shared: bool = store.db.query_row("SELECT EXISTS(SELECT 1 FROM provider_states p JOIN attempts a ON a.id=p.attempt_id WHERE a.task_id<>?1 AND json_extract(a.data,'$.assignment.model.provider')='openai' AND json_extract(p.data,'$.thread_id')=?2)", params![task_id,id], |r| r.get(0))?;
        ensure!(
            !shared,
            "A Codex conversation is still referenced by another app task; cleanup is pending"
        );
        let matching: Vec<_> = clients
            .iter()
            .filter(|c| {
                c.provider == Provider::Codex && c.account.as_deref() == Some(&state.account)
            })
            .collect();
        let client = (matching.len() == 1).then(|| matching[0]);
        delete(store, workspace, &conversation, client, false)?;
    }
    Ok(())
}

impl Store {
    /// Called under the host's account-removal lock, before deleting a verified
    /// app-owned profile. History survives; deletion receipts prevent a later
    /// task purge or resume from depending on the retired profile.
    pub fn remove_codex_profile_conversations(&mut self, client: &Client) -> Result<()> {
        if client.provider != Provider::Codex {
            return Ok(());
        }
        let Some(profile) = client.profile.as_deref() else {
            return Ok(());
        };
        let Some(account) = client.account.as_deref() else {
            return Ok(());
        };
        let resolved_profile = match profile.canonicalize() {
            Ok(path) => path,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => profile.to_owned(),
            Err(error) => return Err(error.into()),
        };
        let tasks = {
            let mut query = self.db.prepare("SELECT DISTINCT t.id,t.workspace FROM tasks t JOIN attempts a ON a.task_id=t.id JOIN provider_states p ON p.attempt_id=a.id WHERE json_extract(a.data,'$.assignment.model.provider')='openai' AND json_extract(a.data,'$.assignment.model.product')='codex' AND json_extract(p.data,'$.account')=?1")?;
            let tasks = query
                .query_map([account], |r| {
                    Ok((r.get::<_, i64>(0)?, PathBuf::from(r.get::<_, String>(1)?)))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            tasks
        };
        for (task_id, workspace) in tasks {
            for conversation in conversations(self, task_id)? {
                let state = &conversation.state;
                if state.account != account
                    || state.conversation_deleted
                    || state
                        .storage
                        .as_ref()
                        .is_some_and(|s| s.resolved_home != resolved_profile)
                {
                    continue;
                }
                // An old removal intent may already have removed its profile.
                // Unbound history could also belong to an earlier personal home;
                // do not invent a receipt for either case.
                if state.storage.is_none() && !profile.try_exists()? {
                    continue;
                }
                delete(self, &workspace, &conversation, Some(client), true)?;
            }
        }
        Ok(())
    }
}

#[cfg(feature = "test-support")]
pub(crate) fn retire_fixture(store: &mut Store, task: i64, workspace: &Path) -> Result<()> {
    for conversation in conversations(store, task)? {
        if conversation.state.conversation_deleted {
            continue;
        }
        ensure!(
            conversation.state.workspace.as_deref() == Some(workspace),
            "test thread workspace changed"
        );
        delete(store, workspace, &conversation, None, false)?;
    }
    Ok(())
}

fn delete(
    store: &mut Store,
    workspace: &Path,
    conversation: &Conversation,
    client: Option<&Client>,
    retiring_profile: bool,
) -> Result<()> {
    let Conversation {
        id,
        state,
        attempts,
    } = conversation;
    let workspace = state.workspace.as_deref().unwrap_or(workspace);
    let executable = client
        .map(|c| c.executable.as_path())
        .or_else(|| state.storage.as_ref().map(|s| s.executable.as_path()))
        .context(
            "The Codex account that ran this task is not connected, so its conversations stay",
        )?;
    let mut connection = Connection::try_new(
        executable,
        client.and_then(|c| c.profile.as_deref()),
        state.storage.as_ref(),
        workspace,
    )?;
    let pinned = state
        .storage
        .as_ref()
        .is_some_and(|s| s.sqlite_home.is_some());
    let read = connection.call("thread/read", json!({"threadId":id,"includeTurns":false}));
    match read {
        Ok(value) => {
            let thread = &value["thread"];
            ensure!(
                protocol::text(thread, "id")? == id.as_str()
                    && Path::new(protocol::text(thread, "cwd")?) == workspace,
                "The Codex conversation belongs to a different workspace; cleanup is pending"
            );
            ensure!(
                matches!(
                    thread.pointer("/status/type").and_then(Value::as_str),
                    Some("idle" | "notLoaded")
                ),
                "The Codex conversation is still active; cleanup is pending"
            );
            // The recorded ID came from this task's native thread response.
            // originator is inherited display metadata and can be overridden.
        }
        Err(error) if pinned && error.is::<wire::MissingThread>() => {}
        Err(error)
            if retiring_profile && state.storage.is_none() && error.is::<wire::MissingThread>() =>
        {
            // This legacy record may be from an earlier personal home. Removing
            // the current account profile does not authorize deleting that home.
            connection.process.stop()?;
            return Ok(());
        }
        Err(error) => {
            return Err(error).context("Could not verify the Codex conversation before deletion")
        }
    }
    if !pinned {
        // Save verified storage before deletion so a lost reply can retry there.
        let storage = serde_json::to_string(&connection.storage)?;
        let tx = store.db.transaction()?;
        for attempt in attempts {
            tx.execute("UPDATE provider_states SET data=json_set(data,'$.storage',json(?2)) WHERE attempt_id=?1", params![attempt, storage])?;
        }
        tx.commit()?;
    }
    match connection.call("thread/delete", json!({"threadId":id})) {
        Ok(_) => {}
        Err(error)
            if connection.storage.sqlite_home.is_some() && error.is::<wire::MissingThread>() => {}
        Err(error) => {
            let retry = if retiring_profile {
                "Then try removing this account again."
            } else {
                "The app will retry."
            };
            return Err(error).context(format!("Codex could not delete a conversation. This Codex may not support thread/delete. {retry}"));
        }
    }
    let tx = store.db.transaction()?;
    for attempt in attempts {
        tx.execute("UPDATE provider_states SET data=json_set(data,'$.conversation_deleted',json('true')) WHERE attempt_id=?1", [attempt])?;
    }
    tx.commit()?;
    connection.process.stop()
}
