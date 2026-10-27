//! Read-only screen data. None of these projections grants execution authority.
use crate::Store;
#[cfg(target_os = "macos")]
mod file_authorship;
#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::presentation::screen::BoundedPatch;
    use crate::ModelId;
    use crate::ModelPolicy;
    use crate::Policy;
    use crate::QuotaLimit;
    #[test]
    fn policy_windows_include_known_durations_and_preserve_unknowns() {
        let mut policy = Policy {
            account_credits: Default::default(),
            revision: "test".into(),
            models: vec![ModelPolicy {
                model: ModelId {
                    provider: "p".into(),
                    account: "a".into(),
                    product: "s".into(),
                    model: "m".into(),
                },
                allow_workspace_write: true,
                limits: [
                    "300m",
                    "10080m",
                    "gemini-weekly",
                    "3p-weekly",
                    "unknown",
                    "0m",
                ]
                .into_iter()
                .map(|window| QuotaLimit {
                    continue_until_reset: None,
                    window: window.into(),
                    max_percent: 90.0,
                    max_age_ms: 60000,
                })
                .collect(),
            }],
        };
        policy.models.push(policy.models[0].clone());
        let windows = policy.windows();
        assert_eq!(windows.len(), 6);
        assert_eq!(
            windows
                .iter()
                .map(|w| w.duration_minutes)
                .collect::<Vec<_>>(),
            vec![Some(300), Some(10080), Some(10080), Some(10080), None, None]
        );
        assert!(windows.iter().all(|w| w.percent == 90.0));
        let wire = serde_json::to_value(windows).unwrap();
        assert_eq!(wire[0]["duration_minutes"], 300);
        assert!(wire[4].get("duration_minutes").unwrap().is_null());
    }
    #[test]
    fn screen_current_folder_uses_creation_content_and_keeps_binary_and_budget_gaps(
    ) -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        std::fs::write(workspace.join("text"), "before\nkept\n")?;
        let mut store = Store::open(&root.path().join("tasks.sqlite"))?;
        let task = store.create_task("Compare", &workspace)?;
        std::fs::write(workspace.join("text"), "after\nkept\nnew\n")?;
        std::fs::write(workspace.join("binary"), b"\0data")?;
        std::fs::create_dir_all(workspace.join("docs/empty"))?;
        std::fs::write(workspace.join("docs/note.md"), "note\n")?;
        let diff = store.workspace_changes(task.id)?;
        assert_eq!(diff.location.mode, WorkspaceKind::Current);
        // New folders are not rows; the file inside one is.
        let paths: Vec<_> = diff.files.iter().map(|f| f.display_path.as_str()).collect();
        assert!(paths.contains(&"docs/note.md"));
        assert!(!paths.contains(&"docs") && !paths.contains(&"docs/empty"));
        assert_eq!(diff.location.path, workspace.canonicalize()?);
        let text = diff
            .files
            .iter()
            .find(|f| f.display_path == "text")
            .unwrap();
        assert_eq!((text.additions, text.deletions), (Some(2), Some(1)));
        assert!(text.patch.as_ref().unwrap().contains("+after"));
        let binary = diff
            .files
            .iter()
            .find(|f| f.display_path == "binary")
            .unwrap();
        assert!(binary.additions.is_none() && binary.deletions.is_none() && binary.patch_omitted);
        // The formatter has a byte bound independent of the diff algorithm.
        use std::fmt::Write;
        let mut patch = BoundedPatch {
            text: String::new(),
            limit: 5,
        };
        assert!(write!(&mut patch, "한").is_ok());
        assert!(write!(&mut patch, "한").is_err());
        assert_eq!(patch.text, "한");
        Ok(())
    }
}
mod screen;
pub(crate) use screen::merge_display_windows;
pub use screen::{
    FileChange, FileChangeRole, FileChangeStatus, PolicyWindow, ProviderUsage, UsageWindow,
    WorkspaceChanges, WorkspaceKind, WorkspaceLocation,
};
