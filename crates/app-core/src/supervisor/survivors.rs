//! Processes still using a workspace after the app stopped a run's own group.
//!
//! A run can start a process that leaves its group (`setsid`, `nohup`, a daemon)
//! and keeps writing. After the group stop, every process started since the run
//! began whose working directory or an open file lies under the workspace is
//! such a candidate. Processes started earlier, such as the user's own shell or
//! editor in a current-folder task, are not, and neither is the app itself.
//! A process that writes only outside the workspace is not seen here.
use super::{list_pids, observe};
use anyhow::{Context, Result};
use std::ffi::OsString;
use std::mem::{self, MaybeUninit};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

/// A process found using the workspace after the run's group stopped.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Survivor {
    pub pid: i32,
    /// The executable's path, or its PID when macOS does not report one.
    pub command: String,
    /// The working directory or open file that lies under the workspace.
    pub path: PathBuf,
    pub started_ms: i64,
}

// PROC_ALL_PIDS from Apple's public proc_info.h.
const ALL_PIDS: u32 = 1;
// PROC_PIDFDVNODEPATHINFO from Apple's public proc_info.h.
const FD_VNODE_PATH: i32 = 2;

/// What a scan right after a run's group stop shows.
pub enum Scan {
    /// Nothing the run started still uses the workspace; the receipt says what
    /// the scan covered.
    Clear(String),
    Found(Vec<Survivor>),
}

/// Scans for what a run started at `since_ms` left using `workspace`.
///
/// # Errors
///
/// Fails when the process table cannot be read.
pub fn scan(workspace: &Path, since_ms: i64) -> Result<Scan> {
    let found = survivors(workspace, since_ms)?;
    Ok(if found.is_empty() {
        Scan::Clear(format!(
            "After the process group stopped, no process started since {since_ms} had its working directory or an open file under {}. Work outside the workspace and remote provider work are not covered.",
            workspace.display()
        ))
    } else {
        Scan::Found(found)
    })
}

/// Processes started at or after `since_ms` that use `workspace`.
///
/// # Errors
///
/// Fails when the process table cannot be read. A process that exits or
/// cannot be inspected during the scan is skipped: it is either gone or not
/// the user's.
pub fn survivors(workspace: &Path, since_ms: i64) -> Result<Vec<Survivor>> {
    let workspace = workspace
        .canonicalize()
        .with_context(|| format!("cannot resolve the workspace {}", workspace.display()))?;
    let own = std::process::id() as i32;
    let mut found = Vec::new();
    for pid in list_pids(ALL_PIDS, 0)? {
        if pid <= 1 || pid == own {
            continue;
        }
        let Ok(Some(seen)) = observe(pid) else {
            continue;
        };
        let started_ms = seen.identity.started_seconds as i64 * 1000
            + seen.identity.started_microseconds as i64 / 1000;
        if seen.zombie || started_ms < since_ms {
            continue;
        }
        let Some(path) = used_path(pid, &workspace) else {
            continue;
        };
        found.push(Survivor {
            pid,
            command: executable(pid)
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("PID {pid}")),
            path,
            started_ms,
        });
    }
    Ok(found)
}

/// The process's working directory, else its first open file, under `root`.
fn used_path(pid: i32, root: &Path) -> Option<PathBuf> {
    cwd(pid).filter(|cwd| cwd.starts_with(root)).or_else(|| {
        open_paths(pid)
            .into_iter()
            .find(|path| path.starts_with(root))
    })
}

fn cwd(pid: i32) -> Option<PathBuf> {
    let mut info = MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
    let size = mem::size_of::<libc::proc_vnodepathinfo>();
    // SAFETY: info has exactly the size requested for PROC_PIDVNODEPATHINFO and
    // stays writable for the call; libproc keeps no pointer to it.
    let read = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            info.as_mut_ptr().cast(),
            size as i32,
        )
    };
    if read as usize != size {
        return None;
    }
    // SAFETY: proc_pidinfo reported that it wrote the full structure.
    let info = unsafe { info.assume_init() };
    vnode_path(&info.pvi_cdir)
}

fn open_paths(pid: i32) -> Vec<PathBuf> {
    let mut fds = vec![
        libc::proc_fdinfo {
            proc_fd: 0,
            proc_fdtype: 0
        };
        4096
    ];
    let bytes = mem::size_of_val(fds.as_slice());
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
    if read <= 0 {
        return Vec::new();
    }
    fds.iter()
        .take(read as usize / mem::size_of::<libc::proc_fdinfo>())
        .filter(|fd| fd.proc_fdtype == libc::PROX_FDTYPE_VNODE as u32)
        .filter_map(|fd| fd_path(pid, fd.proc_fd))
        .collect()
}

#[repr(C)]
struct FileInfo {
    open_flags: u32,
    status: u32,
    offset: i64,
    file_type: i32,
    guard_flags: u32,
}

/// Darwin's `vnode_fdinfowithpath`.
#[repr(C)]
struct VnodeFdPath {
    file: FileInfo,
    vnode: libc::vnode_info_path,
}

fn fd_path(pid: i32, fd: i32) -> Option<PathBuf> {
    let mut info = MaybeUninit::<VnodeFdPath>::uninit();
    let size = mem::size_of::<VnodeFdPath>();
    // SAFETY: the buffer matches Darwin's vnode_fdinfowithpath layout. A
    // descriptor closed meanwhile returns a short read and is skipped.
    let read = unsafe {
        libc::proc_pidfdinfo(
            pid,
            fd,
            FD_VNODE_PATH,
            info.as_mut_ptr().cast(),
            size as i32,
        )
    };
    if read as usize != size {
        return None;
    }
    // SAFETY: proc_pidfdinfo reported a complete vnode_fdinfowithpath.
    let info = unsafe { info.assume_init() };
    vnode_path(&info.vnode)
}

fn vnode_path(info: &libc::vnode_info_path) -> Option<PathBuf> {
    let bytes: Vec<u8> = info
        .vip_path
        .iter()
        .flatten()
        .take_while(|b| **b != 0)
        .map(|b| *b as u8)
        .collect();
    (!bytes.is_empty()).then(|| PathBuf::from(OsString::from_vec(bytes)))
}

pub(super) fn executable(pid: i32) -> Option<PathBuf> {
    let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: buffer is a live writable allocation of the size passed in.
    let read = unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    if read <= 0 {
        return None;
    }
    buffer.truncate(read as usize);
    Some(PathBuf::from(OsString::from_vec(buffer)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn a_process_started_in_the_workspace_after_the_run_is_found_and_an_older_one_is_not(
    ) -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let before = Command::new("/bin/sleep")
            .arg("30")
            .current_dir(workspace.path())
            .stdout(Stdio::null())
            .spawn()?;
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis() as i64;
        let mut after = Command::new("/bin/sleep")
            .arg("30")
            .current_dir(workspace.path())
            .stdout(Stdio::null())
            .spawn()?;
        let found = survivors(workspace.path(), since)?;
        let pids: Vec<_> = found.iter().map(|s| s.pid).collect();
        assert!(pids.contains(&(after.id() as i32)), "{found:?}");
        assert!(!pids.contains(&(before.id() as i32)), "{found:?}");
        let survivor = found.iter().find(|s| s.pid == after.id() as i32).unwrap();
        assert!(survivor.command.ends_with("sleep"), "{survivor:?}");
        assert!(survivor.path.starts_with(workspace.path().canonicalize()?));
        after.kill()?;
        after.wait()?;
        let mut before = before;
        before.kill()?;
        before.wait()?;
        assert!(survivors(workspace.path(), since)?.is_empty());
        Ok(())
    }
}
