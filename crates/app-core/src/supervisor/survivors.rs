//! Processes still using a workspace after the app stopped a run's own group.
//!
//! A run can start a process that leaves its group (`setsid`, `nohup`, a daemon)
//! and keeps writing. After the group stop, every process started since the run
//! began whose working directory or an open file lies under the workspace is
//! such a candidate. Processes started earlier, such as the user's own shell or
//! editor in a current-folder task, are not, and neither is the app itself.
//! A process that writes only outside the workspace is not seen here.
//!
//! What still descends from this app is not a candidate either: the task's
//! other running executions, the user's terminal and their children. A
//! process the stopped run started cannot be among them. Its ancestors were
//! that run's own processes, and when one of those exits the kernel hands its
//! children to launchd, so the path from such a process up to this app ended
//! with the run's leader. Scan only after the run's group has stopped.
use super::{list_pids, observe, Observed};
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
            "After the process group stopped, no process started since {since_ms}, other than this app's own running executions and terminals, had its working directory or an open file under {}. Work outside the workspace and remote provider work are not covered.",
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
        let started_ms = started_micros(&seen) / 1000;
        if seen.zombie || started_ms < since_ms || descends_from(seen, own) {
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

fn started_micros(seen: &Observed) -> i64 {
    seen.identity.started_seconds as i64 * 1_000_000 + seen.identity.started_microseconds as i64
}

/// Whether a chain of live parents leads from this process up to `ancestor`.
fn descends_from(mut seen: Observed, ancestor: i32) -> bool {
    // A parent started before its child. A PID reused during the walk fails
    // that, and the walk then answers no, which keeps the candidate.
    for _ in 0..64 {
        if seen.parent == ancestor {
            return true;
        }
        if seen.parent <= 1 {
            return false;
        }
        let Ok(Some(parent)) = observe(seen.parent) else {
            return false;
        };
        if started_micros(&parent) > started_micros(&seen) {
            return false;
        }
        seen = parent;
    }
    false
}

/// The process's working directory, else its first open file, under `root`.
fn used_path(pid: i32, root: &Path) -> Option<PathBuf> {
    cwd(pid)
        .filter(|cwd| cwd.starts_with(root))
        .or_else(|| open_path_under(pid, root))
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

// A full descriptor buffer can hide an open workspace file. Grow until
// macOS returns a partial buffer, then stop at the first matching path.
fn open_path_under(pid: i32, root: &Path) -> Option<PathBuf> {
    let empty = libc::proc_fdinfo {
        proc_fd: 0,
        proc_fdtype: 0,
    };
    let mut fds = vec![empty; 64];
    loop {
        let bytes = i32::try_from(mem::size_of_val(fds.as_slice())).ok()?;
        // SAFETY: the byte count covers exactly the writable entries in fds.
        let read = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDLISTFDS,
                0,
                fds.as_mut_ptr().cast(),
                bytes,
            )
        };
        if read <= 0 {
            return None;
        }
        if read == bytes {
            fds.resize(fds.len() * 2, empty);
            continue;
        }
        return fds
            .iter()
            .take(read as usize / mem::size_of::<libc::proc_fdinfo>())
            .filter(|fd| fd.proc_fdtype == libc::PROX_FDTYPE_VNODE as u32)
            .filter_map(|fd| fd_path(pid, fd.proc_fd))
            .find(|path| path.starts_with(root));
    }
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
    use super::super::tests::until;
    use super::*;
    use crate::store::now;
    use std::process::{Command, Stdio};

    #[test]
    fn finds_an_open_file_beyond_the_initial_descriptor_buffer() -> Result<()> {
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        let _earlier = (0..70)
            .map(|_| std::fs::File::open("/dev/null"))
            .collect::<std::io::Result<Vec<_>>>()?;
        let path = root.join("output");
        let _writer = std::fs::File::create(&path)?;
        assert_eq!(
            open_path_under(std::process::id() as i32, &root),
            Some(path)
        );
        Ok(())
    }

    /// A `sleep` in `workspace` whose parent has exited, as a process that
    /// left a stopped run's group. Killed when dropped.
    struct Detached(i32);
    impl Detached {
        fn start(workspace: &Path) -> Result<Self> {
            let shell = Command::new("/bin/sh")
                .args(["-c", "/bin/sleep 30 >/dev/null 2>&1 & echo $!"])
                .current_dir(workspace)
                .output()?;
            let detached = Self(String::from_utf8(shell.stdout)?.trim().parse()?);
            // The shell forks first; wait until that child has become the sleep.
            until(|| executable(detached.0).is_some_and(|path| path.ends_with("sleep")));
            Ok(detached)
        }
    }
    impl Drop for Detached {
        fn drop(&mut self) {
            // SAFETY: kill takes no pointers; the PID is the sleep this test started.
            unsafe { libc::kill(self.0, libc::SIGKILL) };
        }
    }

    #[test]
    fn a_detached_process_started_in_the_workspace_after_the_run_is_found_and_an_older_one_is_not(
    ) -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let before = Detached::start(workspace.path())?;
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let since = now()?;
        let after = Detached::start(workspace.path())?;
        let found = survivors(workspace.path(), since)?;
        let pids: Vec<_> = found.iter().map(|s| s.pid).collect();
        assert!(pids.contains(&after.0), "{found:?}");
        assert!(!pids.contains(&before.0), "{found:?}");
        let survivor = found.iter().find(|s| s.pid == after.0).unwrap();
        assert!(survivor.command.ends_with("sleep"), "{survivor:?}");
        assert!(survivor.path.starts_with(workspace.path().canonicalize()?));
        let pid = after.0;
        drop(after);
        until(|| observe(pid).is_ok_and(|seen| seen.is_none_or(|seen| seen.zombie)));
        assert!(survivors(workspace.path(), since)?.is_empty());
        Ok(())
    }

    #[test]
    fn what_this_app_still_runs_in_the_workspace_is_not_left_by_a_stopped_run() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let since = now()?;
        // Another execution or the user's terminal: a child of this process
        // that leads its own session, and a job that child started.
        let mut sibling = Command::new("/usr/bin/python3")
            .args([
                "-c",
                "import os, subprocess, sys, time\nos.setsid()\nsubprocess.Popen(['/bin/sleep', '30'])\nprint('ready', flush=True)\ntime.sleep(30)",
            ])
            .current_dir(workspace.path())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut ready = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(sibling.stdout.take().unwrap()),
            &mut ready,
        )?;
        let detached = Detached::start(workspace.path())?;
        let found = survivors(workspace.path(), since);
        // SAFETY: kill takes no pointers; the child leads the group this test started.
        unsafe { libc::kill(-(sibling.id() as i32), libc::SIGKILL) };
        sibling.wait()?;
        let found = found?;
        assert_eq!(
            found.iter().map(|s| s.pid).collect::<Vec<_>>(),
            [detached.0],
            "{found:?}"
        );
        Ok(())
    }
}
