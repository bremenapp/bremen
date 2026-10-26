//! Fixture executables shared by every test process through hard links.
//!
//! macOS scans each new executable on its first run, which took 1–3 s per file
//! on a loaded Mac, so writing or compiling a fresh copy for every test made
//! setup dominate the suite. Each distinct fixture is built once into a
//! read-only cache under the temp directory and hard-linked into the test's
//! root. The link keeps the test's own path, which fixtures use to find their
//! state files; the read-only mode makes an in-place write fail instead of
//! changing the fixture for other tests.
use anyhow::{Context, Result};
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Links a script with these contents to `dest`.
pub fn script(dest: &Path, contents: &str) -> Result<()> {
    link(dest, contents, |out| Ok(fs::write(out, contents)?))
}

/// Replaces the fixture at `dest` with a script with these contents, leaving
/// the cached file that other tests link unchanged.
#[allow(
    dead_code,
    reason = "Each test target uses only part of the shared fixtures."
)] // Only unit tests replace a fixture.
pub fn replace(dest: &Path, contents: &str) -> Result<()> {
    fs::remove_file(dest)?;
    script(dest, contents)
}

/// Links the program clang builds from this C source to `dest`.
pub fn compiled(dest: &Path, source: &str) -> Result<()> {
    link(dest, source, |out| build(out, source))
}

/// Copies the compiled program instead, for a process whose executable path
/// is checked: `proc_pidpath` may report any name of a hard-linked file.
pub fn compiled_copy(dest: &Path, source: &str) -> Result<()> {
    let cached = cache(source, |out| build(out, source))?;
    fs::copy(&cached, dest)
        .map(drop)
        .with_context(|| format!("copy fixture {}", dest.display()))
}

fn build(out: &Path, source: &str) -> Result<()> {
    let file = out.with_extension("c");
    fs::write(&file, source)?;
    let compiled = Command::new("/usr/bin/clang")
        .args(["-Wall", "-Wextra", "-Werror", "-o"])
        .arg(out)
        .arg(&file)
        .output()?;
    anyhow::ensure!(
        compiled.status.success(),
        "compile fixture: {}",
        String::from_utf8_lossy(&compiled.stderr)
    );
    Ok(())
}

fn link(dest: &Path, key: &str, build: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let cached = cache(key, build)?;
    fs::hard_link(&cached, dest)
        .or_else(|_| fs::copy(&cached, dest).map(drop))
        .with_context(|| format!("link fixture {}", dest.display()))
}

fn cache(key: &str, build: impl FnOnce(&Path) -> Result<()>) -> Result<PathBuf> {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    let dir = std::env::temp_dir().join("sitta-fixtures");
    let cached = dir.join(format!("{:016x}", hasher.finish()));
    if !cached.exists() {
        fs::create_dir_all(&dir)?;
        // Concurrent tests may build the same fixture; each renames a complete file.
        let staging = tempfile::tempdir_in(&dir)?;
        let out = staging.path().join("fixture");
        build(&out)?;
        fs::set_permissions(&out, fs::Permissions::from_mode(0o500))?;
        fs::rename(&out, &cached)?;
    }
    Ok(cached)
}
