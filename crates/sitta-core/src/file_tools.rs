//! Bounded, synchronous UTF-8 tools. No shell, background worker or remote writer.
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    ffi::CString,
    fs::File,
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    },
    path::{Component, Path},
    sync::atomic::{AtomicU64, Ordering},
};

const MAX_BYTES: usize = 256 * 1024;
static TEMP_ID: AtomicU64 = AtomicU64::new(0);

pub(crate) fn specs() -> Value {
    json!([
        {"type":"function", "name":"sitta_read_file", "description":"Read a UTF-8 file inside the task workspace and return its SHA-256. Paths are relative, parent traversal and symlinks are forbidden. Maximum 256 KiB.",
         "inputSchema":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"],"additionalProperties":false}},
        {"type":"function", "name":"sitta_write_file", "description":"Create or replace a UTF-8 workspace file, up to 256 KiB. Set expected_sha256 to the hash returned by sitta_read_file for an existing file, or null to create a new file. Parent directories must already exist. Does not run code.",
         "inputSchema":{"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"},"expected_sha256":{"type":["string","null"]}},"required":["path","content","expected_sha256"],"additionalProperties":false}}
    ])
}

pub(crate) fn known(name: &str) -> bool {
    matches!(name, "sitta_read_file" | "sitta_write_file")
}

fn open_at(parent: i32, name: &CString, flags: i32, mode: u32) -> std::io::Result<File> {
    let fd = unsafe {
        libc::openat(
            parent,
            name.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            mode,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn parent(workspace: &Path, path: &str) -> Result<(File, CString)> {
    ensure!(!path.is_empty() && path.len() <= 4096, "invalid file path");
    let components: Vec<_> = Path::new(path).components().collect();
    ensure!(
        components.iter().all(
            |c| matches!(c, Component::Normal(s) if !s.as_bytes().eq_ignore_ascii_case(b".git"))
        ),
        "file path must remain inside the workspace and outside .git"
    );
    let root = CString::new(workspace.as_os_str().as_bytes())?;
    let mut dir = open_at(libc::AT_FDCWD, &root, libc::O_RDONLY | libc::O_DIRECTORY, 0)?;
    for component in &components[..components.len() - 1] {
        let name = CString::new(component.as_os_str().as_bytes())?;
        dir = open_at(
            dir.as_raw_fd(),
            &name,
            libc::O_RDONLY | libc::O_DIRECTORY,
            0,
        )
        .context("parent directory is missing or is a symlink")?;
    }
    Ok((
        dir,
        CString::new(components.last().unwrap().as_os_str().as_bytes())?,
    ))
}

fn read(dir: &File, name: &CString) -> Result<Option<(String, u32, u64)>> {
    let file = match open_at(dir.as_raw_fd(), name, libc::O_RDONLY | libc::O_NONBLOCK, 0) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).context("file cannot be opened without following symlinks"),
    };
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() <= MAX_BYTES as u64,
        "expected a regular file of at most 256 KiB"
    );
    let mut content = String::new();
    file.take(MAX_BYTES as u64 + 1)
        .read_to_string(&mut content)?;
    ensure!(content.len() <= MAX_BYTES, "file exceeds 256 KiB");
    Ok(Some((content, metadata.mode() & 0o777, metadata.nlink())))
}

fn hash(content: &str) -> String {
    format!("{:x}", Sha256::digest(content.as_bytes()))
}

pub(crate) fn run(workspace: &Path, name: &str, args: &Value) -> Result<Value> {
    ensure!(known(name), "unknown file tool");
    let path = args
        .get("path")
        .and_then(Value::as_str)
        .context("missing file path")?;
    let (dir, file_name) = parent(workspace, path)?;
    let old = read(&dir, &file_name)?;
    if name == "sitta_read_file" {
        let (content, _, _) = old.context("file does not exist")?;
        return Ok(json!({"content":content,"sha256":hash(&content)}));
    }
    let content = args
        .get("content")
        .and_then(Value::as_str)
        .context("missing file content")?;
    ensure!(content.len() <= MAX_BYTES, "file exceeds 256 KiB");
    let expected = args
        .get("expected_sha256")
        .context("missing expected_sha256")?;
    match &old {
        Some((text, _, links)) => {
            ensure!(*links == 1, "refusing to replace a multiply linked file");
            ensure!(
                expected.as_str() == Some(hash(text).as_str()),
                "file changed; read it again before writing"
            );
        }
        None => ensure!(
            expected.is_null(),
            "file disappeared; expected_sha256 must be null to create"
        ),
    }
    let temp = CString::new(format!(
        ".sitta-write-{}-{}",
        std::process::id(),
        TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ))?;
    let mut file = open_at(
        dir.as_raw_fd(),
        &temp,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        // The kernel applies the inherited umask to new files. Replacements
        // remain private until their original permissions are restored.
        if old.is_some() { 0o600 } else { 0o666 },
    )?;
    let result = (|| -> Result<()> {
        file.write_all(content.as_bytes())?;
        if let Some((_, mode, _)) = &old {
            ensure!(
                unsafe { libc::fchmod(file.as_raw_fd(), *mode as libc::mode_t) } == 0,
                "cannot preserve file permissions"
            );
        }
        file.sync_all()?;
        ensure!(
            unsafe {
                libc::renameatx_np(
                    dir.as_raw_fd(),
                    temp.as_ptr(),
                    dir.as_raw_fd(),
                    file_name.as_ptr(),
                    if old.is_none() { libc::RENAME_EXCL } else { 0 },
                )
            } == 0,
            "cannot publish file replacement"
        );
        Ok(())
    })();
    if result.is_err() {
        unsafe {
            libc::unlinkat(dir.as_raw_fd(), temp.as_ptr(), 0);
        }
    }
    result?;
    Ok(json!({"sha256":hash(content),"bytes":content.len()}))
}
