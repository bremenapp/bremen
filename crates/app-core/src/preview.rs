//! Workspace files the page can draw as themselves: a role's draft picture,
//! page, Markdown or patch. A role names one as a question choice's preview,
//! and the shell opens it in a Mac app only after checking it again here, as
//! the role may have replaced the file with a link or an executable since.
use anyhow::{ensure, Context, Result};
use std::path::{Component, Path, PathBuf};

/// The extensions the page's preview draws (`previewKind` in
/// apps/web/src/app/preview.ts; a test keeps the two equal). Anything else,
/// such as a `.command` or `.app`, would run rather than show when opened.
pub const EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "heic", "tiff", "tif", "bmp", "html", "htm", "svg", "md",
    "markdown", "patch", "diff",
];

/// The kinds among `EXTENSIONS` that are pages: their scripts run when a
/// browser opens them.
pub const PAGES: &[&str] = &["html", "htm", "svg"];

/// The real file behind `relative`, after following links: a regular file
/// inside `workspace` with a drawable extension.
pub fn resolve(workspace: &Path, relative: &str) -> Result<PathBuf> {
    let named = Path::new(relative);
    ensure!(
        named
            .components()
            .all(|c| matches!(c, Component::Normal(_))),
        "A preview must be a path inside the workspace: {relative}"
    );
    let file = inside(workspace, named)
        .with_context(|| format!("The preview file does not exist in the workspace: {relative}"))?;
    ensure!(
        has_extension(&file, EXTENSIONS),
        "A preview must be an image, HTML, SVG, Markdown or patch file: {relative}"
    );
    Ok(file)
}

/// The regular file `relative` names under `root` once links are followed,
/// if it is still inside `root`.
#[must_use]
pub fn inside(root: &Path, relative: &Path) -> Option<PathBuf> {
    let root = root.canonicalize().ok()?;
    let file = root.join(relative).canonicalize().ok()?;
    (file.starts_with(&root) && file.is_file()).then_some(file)
}

/// Whether the file's extension is one of `extensions`, ignoring case.
#[must_use]
pub fn has_extension(file: &Path, extensions: &[&str]) -> bool {
    file.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| extensions.iter().any(|known| e.eq_ignore_ascii_case(known)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_drawable_files_inside_the_workspace_resolve() {
        let temp = tempfile::tempdir().expect("temp dir");
        let work = temp.path().join("work");
        std::fs::create_dir_all(work.join("site")).expect("folders");
        for name in [
            "site/index.html",
            "shot.PNG",
            "notes.md",
            "fix.patch",
            "run.command",
        ] {
            std::fs::write(work.join(name), "x").expect("file");
        }
        std::fs::write(temp.path().join("outside.md"), "x").expect("file");
        std::os::unix::fs::symlink(temp.path().join("outside.md"), work.join("away.md"))
            .expect("link");
        std::os::unix::fs::symlink(work.join("run.command"), work.join("disguised.md"))
            .expect("link");
        let root = work.canonicalize().expect("real path");

        for name in ["site/index.html", "shot.PNG", "notes.md", "fix.patch"] {
            assert_eq!(resolve(&work, name).expect(name), root.join(name));
        }
        // An executable kind, a link out of the workspace or to another kind,
        // a path that climbs out, a folder or a missing file: refused.
        for name in [
            "run.command",
            "away.md",
            "disguised.md",
            "../outside.md",
            "/etc/hosts.md",
            "site",
            "gone.md",
        ] {
            assert!(resolve(&work, name).is_err(), "{name}");
        }
    }

    // The page draws exactly the kinds a role may name.
    #[test]
    fn the_page_draws_the_same_extensions() {
        let source = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps/web/src/app/preview.ts"),
        )
        .expect("the page's preview source");
        let start = source
            .find("export function previewKind")
            .expect("previewKind");
        let end = start + source[start..].find("default:").expect("its default case");
        let mut page: Vec<&str> = source[start..end]
            .split("case \"")
            .skip(1)
            .filter_map(|case| case.split('"').next())
            .collect();
        let mut core = EXTENSIONS.to_vec();
        page.sort_unstable();
        core.sort_unstable();
        assert_eq!(page, core);
    }
}
