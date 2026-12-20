//! Read Git's file summary and match bounded patches to the same paths.
use super::workspace::{args, git, Capture, GitFiles, Lock, DIFF_LIMIT, METADATA_LIMIT};
use crate::{FileChange, FileChangeStatus};
use anyhow::{ensure, Context, Result};
use std::ffi::OsString;
use std::path::Path;
// --raw --numstat -z gives byte-exact paths and counts without parsing patch
// headers (which quote tabs, newlines and non-UTF-8 names).
fn diff_files(bytes: &[u8]) -> Result<Vec<FileChange>> {
    let mut fields = bytes.split(|b| *b == 0).filter(|b| !b.is_empty());
    let mut files = Vec::new();
    let mut counts = std::collections::BTreeMap::new();
    while let Some(field) = fields.next() {
        if field.first() == Some(&b':') {
            let metadata = std::str::from_utf8(field)?
                .split_ascii_whitespace()
                .collect::<Vec<_>>();
            ensure!(metadata.len() == 5, "invalid Git raw change metadata");
            let status = metadata[4];
            let mode_only =
                metadata[0].strip_prefix(':') != Some(metadata[1]) && metadata[2] == metadata[3];
            let path = fields.next().context("missing Git change path")?.to_vec();
            let status = match status {
                "A" => FileChangeStatus::Added,
                "D" => FileChangeStatus::Deleted,
                "T" => FileChangeStatus::TypeChanged,
                "M" if mode_only => FileChangeStatus::ModeChanged,
                "M" => FileChangeStatus::Modified,
                _ => anyhow::bail!("unsupported Git change status"),
            };
            files.push(FileChange {
                display_path: String::from_utf8_lossy(&path).into_owned(),
                path,
                status,
                additions: None,
                deletions: None,
                patch: None,
                patch_omitted: true,
                versions: Some(metadata[..4].join(":")),
            });
        } else {
            let mut parts = field.splitn(3, |b| *b == b'\t');
            let parse = |v: &[u8]| -> Result<Option<u64>> {
                if v == b"-" {
                    Ok(None)
                } else {
                    Ok(Some(std::str::from_utf8(v)?.parse()?))
                }
            };
            let added = parse(parts.next().context("missing Git added count")?)?;
            let deleted = parse(parts.next().context("missing Git deleted count")?)?;
            let path = parts.next().context("missing Git numstat path")?.to_vec();
            ensure!(
                counts.insert(path, (added, deleted)).is_none(),
                "duplicate Git numstat path"
            );
        }
    }
    for file in &mut files {
        let (added, deleted) = counts
            .remove(&file.path)
            .context("missing Git numstat entry")?;
        file.additions = added;
        file.deletions = deleted;
    }
    ensure!(counts.is_empty(), "unexpected Git numstat entry");
    Ok(files)
}

pub(super) fn attach_patches(files: &mut [FileChange], bytes: &[u8], truncated: bool) {
    let mut starts = Vec::new();
    let mut offset = 0;
    for line in bytes.split_inclusive(|b| *b == b'\n') {
        if line.starts_with(b"diff --git ") {
            starts.push(offset);
        }
        offset += line.len();
    }
    // Both invocations use the same immutable trees and ordering. A type
    // change is rendered by Git as deletion and addition in two patch blocks.
    let expected: usize = files
        .iter()
        .map(|f| {
            if f.status == FileChangeStatus::TypeChanged {
                2
            } else {
                1
            }
        })
        .sum();
    if starts.len() > expected || (!truncated && starts.len() != expected) {
        return;
    }
    let mut block = 0;
    for file in files {
        let count = if file.status == FileChangeStatus::TypeChanged {
            2
        } else {
            1
        };
        let end = block + count;
        if end > starts.len() || (end == starts.len() && truncated) {
            break;
        }
        if file.additions.is_some() {
            if let Ok(patch) = std::str::from_utf8(
                &bytes[starts[block]..starts.get(end).copied().unwrap_or(bytes.len())],
            ) {
                file.patch = Some(patch.into());
                file.patch_omitted = false;
            }
        }
        block = end;
    }
}

/// Global options for comparing trees from the Git directory. No checkout
/// supplies `.gitattributes` there, so Git reads the newer tree's and marks
/// the same files binary as the live diff does.
pub(super) fn outside_checkout(git_directory: &str, newer: &str) -> Vec<OsString> {
    args(&[
        "--git-dir",
        git_directory,
        &format!("--attr-source={newer}"),
    ])
}

fn diff_flags(overrides: &[OsString]) -> Vec<OsString> {
    let mut flags = overrides.to_vec();
    flags.extend(args(&[
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
    ]));
    flags
}

/// Both task previews and saved call comparisons use these exact flags and
/// limits. The optional index/object storage belongs only to live previews.
pub(super) fn changed_files(
    lock: &Lock,
    root: &Path,
    own: bool,
    commits: (&str, &str),
    storage: Option<GitFiles<'_>>,
    overrides: &[OsString],
) -> Result<Vec<FileChange>> {
    let mut summary = diff_flags(overrides);
    summary.extend(args(&[
        "--raw",
        "--no-abbrev",
        "--numstat",
        "-z",
        commits.0,
        commits.1,
        "--",
    ]));
    let summary = git(lock, root, own, &summary, None, storage, METADATA_LIMIT)?;
    ensure!(
        summary.total == summary.bytes.len() as u64,
        "The change list exceeds the display limit"
    );
    diff_files(&summary.bytes)
}

pub(super) fn diff_trees(
    lock: &Lock,
    root: &Path,
    own: bool,
    commits: (&str, &str),
    storage: Option<GitFiles<'_>>,
    overrides: &[OsString],
) -> Result<(Vec<FileChange>, Capture)> {
    let mut files = changed_files(lock, root, own, commits, storage, overrides)?;
    let mut flags = diff_flags(overrides);
    flags.extend(args(&["--binary", commits.0, commits.1, "--"]));
    let patch = git(lock, root, own, &flags, None, storage, DIFF_LIMIT)?;
    attach_patches(
        &mut files,
        &patch.bytes,
        patch.total > patch.bytes.len() as u64,
    );
    for file in &mut files {
        if !file.patch_omitted {
            file.versions = None;
        }
    }
    Ok((files, patch))
}
