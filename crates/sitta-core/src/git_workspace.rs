//! Linked Git worktrees for tasks. Source files and index are read
//! without stashing or changing its branch, index or working files. Worktree
//! registration and baseline objects are stored in the shared repository.
//! Git metadata operations share an inherited OS lock, including after host death.
use crate::{store::*, *};
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};
use std::{
    cell::Cell,
    collections::BTreeSet,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::{
        fd::{AsRawFd, RawFd},
        unix::{
            fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
            process::CommandExt,
        },
    },
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::NamedTempFile;

const METADATA_LIMIT: usize = 16 * 1024 * 1024;
const DIFF_LIMIT: usize = 1024 * 1024;

struct Lock {
    file: File,
    child_running: Cell<bool>,
}
impl Drop for Lock {
    fn drop(&mut self) {
        // Unrelated children can inherit this descriptor before their exec.
        // Release it explicitly on normal completion, but retain it if an
        // owned Git child has not been confirmed stopped. Host death skips Drop.
        if !self.child_running.get() {
            unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
        }
    }
}
impl Lock {
    fn acquire(store: &Store) -> Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(store.path.with_extension("git-lock"))?;
        ensure!(
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0,
            "Git workspace operation is still owned by another process"
        );
        Ok(Self {
            file,
            child_running: Cell::new(false),
        })
    }
}

struct Capture {
    bytes: Vec<u8>,
    total: u64,
}
#[derive(Clone, Copy)]
struct GitFiles<'a> {
    index: &'a Path,
    objects: Option<(&'a Path, &'a Path)>,
}
fn alternate_path(path: &Path) -> Result<String> {
    let mut quoted = String::from("\"");
    for c in path
        .to_str()
        .context("Git storage path must be UTF-8")?
        .chars()
    {
        match c {
            '\\' | '"' => {
                quoted.push('\\');
                quoted.push(c);
            }
            c if c.is_ascii_control() => quoted.push_str(&format!("\\{:03o}", c as u8)),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    Ok(quoted)
}
fn capture(mut reader: impl Read, limit: usize) -> std::io::Result<Capture> {
    let mut result = Capture {
        bytes: Vec::new(),
        total: 0,
    };
    let mut buffer = [0; 16384];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            return Ok(result);
        }
        result.total += count as u64;
        let keep = count.min(limit.saturating_sub(result.bytes.len()));
        result.bytes.extend_from_slice(&buffer[..keep]);
    }
}
fn args(values: &[&str]) -> Vec<OsString> {
    values.iter().map(OsString::from).collect()
}

// These operations never execute a project hook, filter, pager or diff driver.
// Source queries and worktree registration retain standard ignore configuration.
// Managed operations override unsafe settings and discard Git environment overrides.
fn git(
    lock: &Lock,
    directory: &Path,
    own_repo: bool,
    values: &[OsString],
    input: Option<&[u8]>,
    files: Option<GitFiles<'_>>,
    limit: usize,
) -> Result<Capture> {
    let mut command = Command::new("/usr/bin/git");
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LC_ALL", "C")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "Sitta")
        .env("GIT_AUTHOR_EMAIL", "snapshot@sitta.local")
        .env("GIT_COMMITTER_NAME", "Sitta")
        .env("GIT_COMMITTER_EMAIL", "snapshot@sitta.local")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "core.splitIndex=false",
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.attributesFile=/dev/null",
            "-c",
            "gc.auto=0",
            "-c",
            "maintenance.auto=false",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.quotePath=true",
        ])
        .current_dir(directory)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Linked worktrees read repository-local includes such as ~/shared.config.
    // HOME enables path expansion without enabling global/system configuration.
    if let Some(home_directory) = std::env::var_os("HOME") {
        command.env("HOME", home_directory);
    }
    if own_repo {
        command
            .arg("--git-dir")
            .arg(directory.join(".git"))
            .arg("--work-tree")
            .arg(directory);
    } else {
        // Standard global/system ignore rules are part of the source file list.
        // These operations do not run filters; hooks/fsmonitor are disabled.
        command
            .env_remove("GIT_CONFIG_GLOBAL")
            .env_remove("GIT_CONFIG_NOSYSTEM");
        if let Some(config_directory) = std::env::var_os("XDG_CONFIG_HOME") {
            command.env("XDG_CONFIG_HOME", config_directory);
        }
    }
    if let Some(files) = files {
        command.env("GIT_INDEX_FILE", files.index);
        if let Some((objects, repository_objects)) = files.objects {
            command.env("GIT_OBJECT_DIRECTORY", objects).env(
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                alternate_path(repository_objects)?,
            );
        }
    }
    let mut stdin = tempfile::tempfile()?;
    if let Some(input) = input {
        stdin.write_all(input)?;
    }
    use std::io::{Seek, SeekFrom};
    stdin.seek(SeekFrom::Start(0))?;
    command.stdin(Stdio::from(stdin)).args(values);
    let held = lock.file.try_clone()?;
    let fd: RawFd = held.as_raw_fd();
    // Git retains the operation lock if this host is killed mid-command. Only
    // async-signal-safe syscalls run after fork, before exec.
    unsafe {
        command.pre_exec(move || {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags < 0 || libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = command.spawn().context("cannot launch system Git")?;
    lock.child_running.set(true);
    let stdout = child.stdout.take().context("missing Git stdout")?;
    let stderr = child.stderr.take().context("missing Git stderr")?;
    let (out, err, status) = std::thread::scope(|scope| {
        let out = scope.spawn(|| capture(stdout, limit));
        let err = scope.spawn(|| capture(stderr, 64 * 1024));
        let status = child.wait();
        (out.join(), err.join(), status)
    });
    if status.is_ok() {
        lock.child_running.set(false);
    }
    let out = out.map_err(|_| anyhow::anyhow!("Git output reader failed"))??;
    let err = err.map_err(|_| anyhow::anyhow!("Git diagnostic reader failed"))??;
    ensure!(
        status?.success(),
        "Git operation failed: {}",
        String::from_utf8_lossy(&err.bytes)
    );
    Ok(out)
}
fn metadata(lock: &Lock, root: &Path, own: bool, values: &[&str]) -> Result<Vec<u8>> {
    let out = git(lock, root, own, &args(values), None, None, METADATA_LIMIT)?;
    ensure!(
        out.total <= METADATA_LIMIT as u64,
        "Git metadata exceeds the supported size"
    );
    Ok(out.bytes)
}
fn output_path(root: &Path, bytes: &[u8]) -> Result<PathBuf> {
    let path = std::str::from_utf8(bytes)?
        .strip_suffix('\n')
        .context("invalid Git path response")?;
    Ok(root.join(path).canonicalize()?)
}
fn git_path(lock: &Lock, root: &Path, own: bool, name: &str) -> Result<PathBuf> {
    output_path(
        root,
        &metadata(lock, root, own, &["rev-parse", "--git-path", name])?,
    )
}
fn regular_identity(path: &Path) -> Result<FileIdentity> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(meta.is_file(), "Git connection is not a regular file");
    Ok(FileIdentity {
        device: meta.dev(),
        inode: meta.ino(),
    })
}
fn connection(path: &Path, base: &Path, prefix: &str) -> Result<PathBuf> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    ensure!(
        file.metadata()?.is_file() && file.metadata()?.len() <= 16384,
        "invalid Git worktree connection"
    );
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    let text = text.strip_suffix('\n').unwrap_or(&text);
    Ok(base
        .join(
            text.strip_prefix(prefix)
                .context("invalid Git worktree connection")?,
        )
        .canonicalize()?)
}
fn oid(bytes: &[u8]) -> Result<String> {
    let value = std::str::from_utf8(bytes)?.trim();
    ensure!(
        [40, 64].contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid Git object identity"
    );
    Ok(value.into())
}
fn identity(path: &Path) -> Result<FileIdentity> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_dir() && !meta.file_type().is_symlink(),
        "workspace identity is not a directory"
    );
    Ok(FileIdentity {
        device: meta.dev(),
        inode: meta.ino(),
    })
}
fn load(db: &Connection, id: i64) -> Result<Option<GitWorkspace>> {
    let raw: Option<String> = db
        .query_row(
            "SELECT data FROM git_workspaces WHERE task_id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    raw.map(decode).transpose()
}
fn save(db: &Connection, value: &GitWorkspace) -> Result<()> {
    db.execute(
        "UPDATE git_workspaces SET data=?2 WHERE task_id=?1",
        params![value.task_id, encode(value)?],
    )?;
    Ok(())
}
fn validate(value: &GitWorkspace) -> Result<()> {
    ensure!(
        identity(&value.directory)? == value.directory_identity,
        "managed workspace directory was replaced"
    );
    let worktree = value.worktree.as_ref().context(
        "legacy independent snapshot is retained for manual export; create a new Git task to continue"
    )?;
    let git_file = value.directory.join(".git");
    ensure!(
        regular_identity(&git_file)? == worktree.git_file_identity
            && Some(identity(&worktree.git_directory)?) == value.git_identity
            && identity(&worktree.common_directory)? == worktree.common_identity
            && connection(&git_file, &value.directory, "gitdir: ")? == worktree.git_directory
            && connection(
                &worktree.git_directory.join("gitdir"),
                &worktree.git_directory,
                ""
            )? == git_file
            && connection(
                &worktree.git_directory.join("commondir"),
                &worktree.git_directory,
                ""
            )? == worktree.common_directory,
        "managed Git worktree connection was replaced"
    );
    let mut marker = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(worktree.git_directory.join("sitta-owner"))?;
    ensure!(
        marker.metadata()?.is_file() && marker.metadata()?.len() <= 128,
        "invalid managed Git ownership marker"
    );
    let mut token = Vec::new();
    marker.read_to_end(&mut token)?;
    ensure!(
        token == value.owner_token.as_bytes(),
        "managed Git workspace ownership changed"
    );
    Ok(())
}
pub(crate) fn validate_managed(db: &Connection, workspace: &Path) -> Result<()> {
    let mut query = db.prepare(
        "SELECT g.data FROM git_workspaces g JOIN tasks t ON t.id=g.task_id WHERE t.workspace=?1 OR substr(t.workspace,1,length(?1)+1)=?1||'/' OR substr(?1,1,length(t.workspace)+1)=t.workspace||'/'",
    )?;
    let rows = query.query_map([workspace.to_str()], |r| r.get::<_, String>(0))?;
    for row in rows {
        let value: GitWorkspace = decode(row?)?;
        ensure!(
            value.phase == GitWorkspacePhase::Ready,
            "Git workspace preparation is not complete"
        );
        validate(&value)?;
    }
    Ok(())
}

fn relative(bytes: &[u8]) -> Result<PathBuf> {
    let path = PathBuf::from(std::str::from_utf8(bytes).context("Git file paths must be UTF-8")?);
    ensure!(
        !path.as_os_str().is_empty()
            && path
                .components()
                .all(|c| matches!(c, Component::Normal(s) if !s.eq_ignore_ascii_case(".git"))),
        "unsupported Git file path"
    );
    Ok(path)
}
// Include tracked files even when ignored, plus ordinary untracked files. Read
// actual file bytes so staged + unstaged edits become one task starting point.
fn paths(lock: &Lock, root: &Path, own: bool) -> Result<Vec<PathBuf>> {
    let entries = metadata(lock, root, own, &["ls-files", "--stage", "-z"])?;
    let mut paths = BTreeSet::new();
    for entry in entries.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        let split = entry
            .iter()
            .position(|b| *b == b'\t')
            .context("invalid Git index entry")?;
        let header = std::str::from_utf8(&entry[..split])?;
        let fields: Vec<_> = header.split(' ').collect();
        ensure!(
            fields.len() == 3 && fields[2] == "0",
            "resolve Git index conflicts before creating a task"
        );
        ensure!(
            fields[0] != "160000",
            "submodule workspaces are not supported yet"
        );
        paths.insert(relative(&entry[split + 1..])?);
    }
    let untracked = metadata(
        lock,
        root,
        own,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )?;
    for entry in untracked.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        ensure!(
            !entry.ends_with(b"/"),
            "nested Git repositories are not supported in task snapshots"
        );
        paths.insert(relative(entry)?);
    }
    ensure!(
        paths.len() <= 100_000,
        "workspace contains too many Git paths"
    );
    Ok(paths.into_iter().collect())
}
// Index/baseline paths may now name directories or have a file in place of an
// old parent directory. Those old files are deleted; current descendants or
// replacement files are selected separately. Never traverse a symlink parent.
fn entry(root: &Path, relative: &Path) -> Result<Option<(PathBuf, fs::Metadata)>> {
    let mut parent = root.to_path_buf();
    for part in relative.parent().unwrap_or(Path::new("")).components() {
        parent.push(part);
        match fs::symlink_metadata(&parent) {
            Ok(info) => {
                ensure!(!info.file_type().is_symlink(), "Git path crosses a symlink");
                if info.is_file() {
                    return Ok(None);
                }
                ensure!(info.is_dir(), "unsupported Git parent directory");
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
    }
    let path = root.join(relative);
    match fs::symlink_metadata(&path) {
        Ok(info) if info.is_dir() => Ok(None),
        Ok(info) => Ok(Some((path, info))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}
fn file_digest(path: &Path, hash: &mut Sha256) -> Result<()> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let mut buffer = [0; 65536];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Ok(())
}
fn captured_link(root: &Path, relative: &Path, path: &Path) -> Result<PathBuf> {
    let target = fs::read_link(path)?;
    resolve_link(
        root,
        relative.parent().unwrap_or(Path::new("")),
        &target,
        &mut 0,
    )?;
    Ok(target)
}
// Resolve existing links before processing subsequent `..` components. A
// missing suffix is allowed only after proving its existing prefix stays inside
// the project; lexical normalization alone cannot establish that containment.
fn resolve_link(root: &Path, base: &Path, target: &Path, links: &mut usize) -> Result<PathBuf> {
    ensure!(
        !target.is_absolute(),
        "absolute symlinks are not supported in task snapshots"
    );
    let mut normalized = base.to_path_buf();
    for component in target.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(name) => {
                ensure!(
                    !name.eq_ignore_ascii_case(".git"),
                    "snapshot symlink points into Git metadata"
                );
                normalized.push(name);
                match fs::symlink_metadata(root.join(&normalized)) {
                    Ok(info) if info.file_type().is_symlink() => {
                        *links += 1;
                        ensure!(*links <= 40, "too many snapshot symlink traversals");
                        normalized = resolve_link(
                            root,
                            normalized.parent().unwrap_or(Path::new("")),
                            &fs::read_link(root.join(&normalized))?,
                            links,
                        )?;
                    }
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            Component::ParentDir => {
                ensure!(normalized.pop(), "snapshot symlink escapes the project")
            }
            _ => bail!("unsupported snapshot symlink"),
        }
    }
    Ok(normalized)
}
fn field(hash: &mut Sha256, value: &[u8]) {
    hash.update((value.len() as u64).to_le_bytes());
    hash.update(value);
}
fn selected_revision(root: &Path, paths: &[PathBuf]) -> Result<String> {
    let mut hash = Sha256::new();
    for relative in paths {
        field(
            &mut hash,
            relative.to_str().context("invalid path")?.as_bytes(),
        );
        let Some((path, meta)) = entry(root, relative)? else {
            hash.update(b"deleted\0");
            continue;
        };
        hash.update((meta.permissions().mode() & 0o777).to_le_bytes());
        if meta.file_type().is_symlink() {
            hash.update(b"link\0");
            field(
                &mut hash,
                captured_link(root, relative, &path)?
                    .as_os_str()
                    .as_encoded_bytes(),
            );
        } else if meta.is_file() {
            hash.update(b"file\0");
            let mut file = Sha256::new();
            file_digest(&path, &mut file)?;
            hash.update(file.finalize());
        } else {
            bail!("unsupported Git workspace entry: {}", relative.display());
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}
fn copy_files(source: &Path, destination: &Path, paths: &[PathBuf]) -> Result<()> {
    for relative in paths {
        let Some((from, meta)) = entry(source, relative)? else {
            continue;
        };
        let to = destination.join(relative);
        fs::create_dir_all(to.parent().context("missing parent")?)?;
        if meta.file_type().is_symlink() {
            std::os::unix::fs::symlink(captured_link(source, relative, &from)?, to)?;
        } else if meta.is_file() {
            let mut from = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(from)?;
            let mut to = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(to)?;
            std::io::copy(&mut from, &mut to)?;
            to.set_permissions(fs::Permissions::from_mode(
                meta.permissions().mode() & 0o777,
            ))?;
            to.sync_all()?;
        } else {
            bail!("unsupported Git workspace entry: {}", relative.display());
        }
    }
    Ok(())
}

// Build an index using raw blob IDs. `git add` would run attribute filters and
// normalize line endings; those would change the user's captured starting files.
fn tree(
    lock: &Lock,
    root: &Path,
    paths: &[PathBuf],
    index: &Path,
    objects: Option<(&Path, &Path)>,
) -> Result<String> {
    let files = Some(GitFiles { index, objects });
    git(
        lock,
        root,
        true,
        &args(&["read-tree", "--empty"]),
        None,
        files,
        METADATA_LIMIT,
    )?;
    let mut records = Vec::new();
    for chunk in paths.chunks(128) {
        let mut values = args(&["hash-object", "-w", "--no-filters", "--"]);
        let mut regular = Vec::new();
        for relative in chunk {
            let Some((path, meta)) = entry(root, relative)? else {
                continue;
            };
            if meta.file_type().is_symlink() {
                let target = fs::read_link(&path)?;
                let out = git(
                    lock,
                    root,
                    true,
                    &args(&["hash-object", "-w", "--stdin"]),
                    Some(target.as_os_str().as_encoded_bytes()),
                    files,
                    1024,
                )?;
                records.extend_from_slice(
                    format!("120000 {}\t{}\0", oid(&out.bytes)?, relative.display()).as_bytes(),
                );
            } else if meta.is_file() {
                values.push(relative.as_os_str().to_owned());
                regular.push((relative, meta.permissions().mode() & 0o111 != 0));
            } else {
                bail!("unsupported Git workspace entry: {}", relative.display());
            }
        }
        if !regular.is_empty() {
            let out = git(lock, root, true, &values, None, files, METADATA_LIMIT)?;
            ensure!(
                out.total <= METADATA_LIMIT as u64,
                "Git object list exceeds the supported size"
            );
            let hashes: Vec<_> = out
                .bytes
                .split(|b| *b == b'\n')
                .filter(|b| !b.is_empty())
                .collect();
            ensure!(
                hashes.len() == regular.len(),
                "Git returned an incomplete object list"
            );
            for ((path, executable), hash) in regular.into_iter().zip(hashes) {
                records.extend_from_slice(
                    format!(
                        "{} {}\t{}\0",
                        if executable { "100755" } else { "100644" },
                        oid(hash)?,
                        path.display()
                    )
                    .as_bytes(),
                );
            }
        }
    }
    git(
        lock,
        root,
        true,
        &args(&["update-index", "-z", "--index-info"]),
        Some(&records),
        files,
        1024,
    )?;
    oid(&git(lock, root, true, &args(&["write-tree"]), None, files, 1024)?.bytes)
}

impl Store {
    pub fn git_workspace(&self, task_id: i64) -> Result<Option<GitWorkspace>> {
        self.task(task_id)?;
        load(&self.db, task_id)
    }

    /// Capture current tracked and non-ignored untracked files. Source index,
    /// branches, staged/unstaged changes and ignored files remain untouched.
    pub fn create_git_task(&mut self, request: &str, source: &Path) -> Result<Task> {
        ensure!(!request.trim().is_empty(), "request is required");
        let source = source.canonicalize()?;
        ensure!(
            source.is_dir() && !self.path.starts_with(&source),
            "task storage must be outside the source project"
        );
        let lock = Lock::acquire(self)?;
        let top = metadata(&lock, &source, false, &["rev-parse", "--show-toplevel"])?;
        ensure!(
            PathBuf::from(
                std::str::from_utf8(&top)?
                    .strip_suffix('\n')
                    .context("invalid Git root response")?
            )
            .canonicalize()?
                == source,
            "open the Git repository root to create a task"
        );
        let source_head = oid(&metadata(
            &lock,
            &source,
            false,
            &["rev-parse", "--verify", "HEAD"],
        )?)?;
        let sparse = metadata(&lock, &source, false, &["ls-files", "-v", "-z"])?;
        ensure!(
            !sparse
                .split(|b| *b == 0)
                .any(|r| r.first().is_some_and(|b| *b == b'S' || *b == b's')),
            "sparse or skip-worktree entries are not supported yet"
        );
        let selected = paths(&lock, &source, false)?;
        let source_revision = selected_revision(&source, &selected)?;
        let manager = self.path.with_extension("workspaces");
        fs::create_dir_all(&manager)?;
        let manager = manager.canonicalize()?;
        ensure!(
            !manager.starts_with(&source),
            "managed workspaces must be outside the source project"
        );
        let directory = tempfile::Builder::new()
            .prefix("task-")
            .tempdir_in(&manager)?
            .keep();
        let token = directory
            .file_name()
            .context("missing workspace name")?
            .to_str()
            .context("invalid workspace name")?
            .to_owned();
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO tasks(request,workspace,state) VALUES(?1,?2,?3)",
            params![request, directory.to_str(), encode(&TaskState::Blocked)?],
        )?;
        let id = tx.last_insert_rowid();
        let mut value = GitWorkspace {
            task_id: id,
            source,
            directory: directory.clone(),
            source_head,
            source_revision,
            baseline_commit: None,
            initial_revision: None,
            phase: GitWorkspacePhase::Preparing,
            directory_identity: identity(&directory)?,
            git_identity: None,
            worktree: None,
            owner_token: token,
        };
        tx.execute(
            "INSERT INTO git_workspaces(task_id,data) VALUES(?1,?2)",
            params![id, encode(&value)?],
        )?;
        audit(&tx, id, None, "git_workspace_preparing", &value)?;
        tx.commit()?;
        self.prepare_git(&lock, &mut value, &selected)
            .with_context(|| {
                format!("Git task {id} remains recorded; inspect its workspace before recovery")
            })?;
        self.task(id)
    }
    fn prepare_git(
        &mut self,
        lock: &Lock,
        value: &mut GitWorkspace,
        selected: &[PathBuf],
    ) -> Result<()> {
        let mut add = args(&[
            "worktree",
            "add",
            "--detach",
            "--no-checkout",
            "--lock",
            "--reason",
            "Sitta task",
        ]);
        add.push(value.directory.as_os_str().to_owned());
        add.push(value.source_head.clone().into());
        git(lock, &value.source, false, &add, None, None, 1024)?;
        let git_directory = output_path(
            &value.directory,
            &metadata(
                lock,
                &value.directory,
                true,
                &["rev-parse", "--absolute-git-dir"],
            )?,
        )?;
        let common_directory = output_path(
            &value.directory,
            &metadata(
                lock,
                &value.directory,
                true,
                &["rev-parse", "--git-common-dir"],
            )?,
        )?;
        value.git_identity = Some(identity(&git_directory)?);
        value.worktree = Some(GitWorktree {
            common_identity: identity(&common_directory)?,
            git_file_identity: regular_identity(&value.directory.join(".git"))?,
            // Worktree-local refs are not retained by every supported Git GC.
            // Git assigns a unique administrative name in the common repo.
            baseline_ref: format!(
                "refs/sitta/worktrees/{}/baseline",
                git_directory
                    .file_name()
                    .and_then(|n| n.to_str())
                    .context("invalid Git worktree name")?
            ),
            git_directory: git_directory.clone(),
            common_directory,
        });
        fs::write(git_directory.join("sitta-owner"), &value.owner_token)?;
        save(&self.db, value)?;
        copy_files(&value.source, &value.directory, selected)?;
        #[cfg(test)]
        tests::after_copy(value);
        ensure!(
            paths(lock, &value.source, false)? == selected
                && selected_revision(&value.source, selected)? == value.source_revision
                && selected_revision(&value.directory, selected)? == value.source_revision
                && oid(&metadata(
                    lock,
                    &value.source,
                    false,
                    &["rev-parse", "--verify", "HEAD"]
                )?)? == value.source_head,
            "source project changed during capture; partial workspace remains blocked"
        );
        let temporary =
            NamedTempFile::new_in(self.path.parent().context("missing store directory")?)?;
        let index = temporary.path().to_path_buf();
        fs::remove_file(&index)?;
        let baseline_tree = tree(lock, &value.directory, selected, &index, None)?;
        let commit = oid(&git(
            lock,
            &value.directory,
            true,
            &args(&["commit-tree", &baseline_tree, "-p", &value.source_head]),
            Some(b"Sitta task starting files\n"),
            None,
            1024,
        )?
        .bytes)?;
        git(
            lock,
            &value.directory,
            true,
            &args(&[
                "update-ref",
                &value
                    .worktree
                    .as_ref()
                    .context("missing Git worktree")?
                    .baseline_ref,
                &commit,
                "", // Do not overwrite a retained ref from a retired worktree.
            ]),
            None,
            None,
            1024,
        )?;
        git(
            lock,
            &value.directory,
            true,
            &args(&["update-ref", "HEAD", &commit]),
            None,
            None,
            1024,
        )?;
        fs::copy(&index, git_directory.join("index"))?;
        value.baseline_commit = Some(commit);
        value.initial_revision = Some(workspace_revision(&value.directory)?);
        value.phase = GitWorkspacePhase::Prepared;
        save(&self.db, value)?;
        self.finalize_git(value)
    }
    fn finalize_git(&mut self, value: &mut GitWorkspace) -> Result<()> {
        validate(value)?;
        ensure!(
            value.initial_revision.as_ref() == Some(&workspace_revision(&value.directory)?),
            "prepared workspace changed before activation"
        );
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure!(
            task(&tx, value.task_id)?.state == TaskState::Blocked,
            "prepared task state changed"
        );
        value.phase = GitWorkspacePhase::Ready;
        save(&tx, value)?;
        workspace_free(&tx, &value.directory)?;
        state(&tx, value.task_id, TaskState::Ready)?;
        checkpoint(&tx, &task(&tx, value.task_id)?, None, Progress::default())?;
        audit(&tx, value.task_id, None, "git_workspace_ready", value)?;
        tx.commit()?;
        Ok(())
    }
    /// Reattach a validated workspace, or finish an already sealed preparation.
    /// Incomplete capture stays blocked; it is never copied or replayed on reopen.
    pub fn recover_git_workspace(&mut self, task_id: i64) -> Result<GitWorkspace> {
        let lock = Lock::acquire(self)?;
        let mut value = load(&self.db, task_id)?.context("task has no managed Git workspace")?;
        ensure!(
            value.phase != GitWorkspacePhase::Preparing,
            "workspace capture was interrupted before sealing; partial files remain blocked"
        );
        validate(&value)?;
        let commit = value
            .baseline_commit
            .as_ref()
            .context("missing workspace baseline")?;
        metadata(
            &lock,
            &value.directory,
            true,
            &["cat-file", "-e", &format!("{commit}^{{commit}}")],
        )?;
        if value.phase == GitWorkspacePhase::Prepared {
            self.finalize_git(&mut value)?;
        }
        Ok(value)
    }
    /// Compare task changes to the captured starting files. Never stages the
    /// task's index or applies changes to the original project.
    pub fn git_diff(&mut self, task_id: i64) -> Result<GitDiff> {
        let lock = Lock::acquire(self)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let value = load(&tx, task_id)?.context("task has no managed Git workspace")?;
        workspace_free(&tx, &value.directory)?;
        let revision = workspace_revision(&value.directory)?;
        let baseline = value
            .baseline_commit
            .as_ref()
            .context("missing workspace baseline")?;
        let mut selected: BTreeSet<_> = paths(&lock, &value.directory, true)?.into_iter().collect();
        // A command may unstage a baseline file or change ignore rules. Its
        // actual contents still belong to the task's comparison boundary.
        for path in metadata(
            &lock,
            &value.directory,
            true,
            &["ls-tree", "-r", "--name-only", "-z", baseline],
        )?
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        {
            selected.insert(relative(path)?);
        }
        let selected: Vec<_> = selected.into_iter().collect();
        let temporary =
            NamedTempFile::new_in(self.path.parent().context("missing store directory")?)?;
        let index = temporary.path().to_path_buf();
        fs::remove_file(&index)?;
        let objects = tempfile::tempdir_in(self.path.parent().context("missing store directory")?)?;
        let repository_objects = git_path(&lock, &value.directory, true, "objects")?;
        let current = tree(
            &lock,
            &value.directory,
            &selected,
            &index,
            Some((objects.path(), &repository_objects)),
        )?;
        let baseline = value
            .baseline_commit
            .context("missing workspace baseline")?;
        let out = git(
            &lock,
            &value.directory,
            true,
            &args(&[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--binary",
                &baseline,
                &current,
                "--",
            ]),
            None,
            Some(GitFiles {
                index: &index,
                objects: Some((objects.path(), &repository_objects)),
            }),
            DIFF_LIMIT,
        )?;
        ensure!(
            workspace_revision(&value.directory)? == revision,
            "workspace changed while reading its diff"
        );
        tx.commit()?;
        Ok(GitDiff {
            baseline_commit: baseline,
            workspace_revision: revision,
            truncated: out.total > out.bytes.len() as u64,
            total_bytes: out.total,
            patch: out.bytes,
        })
    }
}

#[cfg(test)]
mod tests;
