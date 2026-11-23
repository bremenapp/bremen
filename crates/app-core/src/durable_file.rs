//! Replaces a small file so a reader sees the old or the new content, never
//! an empty or partial one, after a failed write or a power loss. The new
//! bytes go to a temporary file in the same folder, reach the disk, and then
//! take the file's name in one rename.
use anyhow::{Context, Result};
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

pub fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
    replace_with(path, |file| file.write_all(bytes))
}

fn replace_with(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> Result<()> {
    let directory = path.parent().context("The file has no folder")?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    write(file.as_file_mut())?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    File::open(directory)?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{replace, replace_with};
    use std::io::{self, Write};

    #[test]
    fn a_failed_write_keeps_the_previous_content_and_no_temporary_file() {
        let directory = tempfile::tempdir().expect("a test directory");
        let path = directory.path().join("state.json");
        replace(&path, br#"{"branch":"refs/heads/one"}"#).expect("a first write");

        let failed = replace_with(&path, |file| {
            file.write_all(br#"{"bra"#)?;
            Err(io::Error::from_raw_os_error(libc::ENOSPC))
        });

        assert!(failed.is_err());
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).expect("the file")).expect("valid JSON");
        assert_eq!(saved["branch"], "refs/heads/one");
        let names: Vec<_> = std::fs::read_dir(directory.path())
            .expect("the directory")
            .map(|entry| entry.expect("an entry").file_name())
            .collect();
        assert_eq!(names, ["state.json"]);
    }
}
