//! Read-only screen data. None of these projections grants execution authority.
use crate::*;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[cfg(target_os = "macos")]
mod file_authorship;

impl CrewRevision {
    /// Saved crews expose membership only. Execution values are pinned separately
    /// for task display; current settings are read from the referenced role.
    pub fn crew_display_value(&self) -> anyhow::Result<serde_json::Value> {
        let mut value = self.display_value()?;
        let config = value["config"].as_object_mut().unwrap();
        config.remove("preferences");
        config.remove("functions");
        for role in config["roles"].as_array_mut().unwrap() {
            let member = role.as_object_mut().unwrap();
            member.remove("execution");
            member.remove("conversation");
        }
        Ok(value)
    }

    /// Current tool support is display data, not part of a saved configuration.
    pub fn display_value(&self) -> anyhow::Result<serde_json::Value> {
        let mut value = serde_json::to_value(self)?;
        for (index, role) in self.config.roles.iter().enumerate() {
            value["config"]["roles"][index]["tool_unavailability"] = serde_json::to_value(
                crate::roles::role_tool_unavailability(role.requires_computer_use),
            )?;
        }
        Ok(value)
    }
}

impl Crew {
    pub fn display_value(&self) -> anyhow::Result<serde_json::Value> {
        Ok(match self {
            Self::Role(role) => serde_json::json!({"kind":"role", "value": role}),
            Self::Saved(crew) => {
                serde_json::json!({"kind":"team", "value": crew.crew_display_value()?})
            }
        })
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsageWindow {
    pub product: String,
    pub window: String,
    pub duration_minutes: Option<i64>,
    pub used_percent: Option<f64>,
    pub resets_ms: Option<i64>,
    pub observed_ms: i64,
    /// The model family a window limits, such as Fable's own weekly
    /// allowance; none when every model of the account shares it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
}
impl UsageWindow {
    pub(crate) fn from_observation(value: &QuotaObservation) -> Self {
        Self {
            product: value.bucket.product.clone(),
            window: value.bucket.window.clone(),
            duration_minutes: duration_minutes(&value.bucket.window),
            used_percent: Some(value.used_percent),
            resets_ms: (!value.window_not_started && value.resets_ms > 0)
                .then_some(value.resets_ms),
            observed_ms: value.observed_ms,
            scope: None,
        }
    }
    pub(crate) fn observed(
        product: &str,
        window: String,
        duration_minutes: Option<i64>,
        used_percent: Option<f64>,
        resets_ms: Option<i64>,
        observed_ms: i64,
    ) -> Self {
        Self {
            product: product.into(),
            window,
            duration_minutes,
            used_percent: used_percent.filter(|n| n.is_finite() && (0.0..=100.0).contains(n)),
            resets_ms: resets_ms.filter(|n| *n > 0),
            observed_ms,
            scope: None,
        }
    }
    pub(crate) fn scoped(mut self, scope: Option<&str>) -> Self {
        self.scope = scope.map(Into::into);
        self
    }
}
/// Sparse provider updates retain other observed meters with their old timestamps.
pub(crate) fn merge_display_windows(
    next: &mut Option<Vec<UsageWindow>>,
    observations: &[QuotaObservation],
    previous: Option<Vec<UsageWindow>>,
    previous_observations: &[QuotaObservation],
) {
    // Older snapshots saved only observations. Read those facts before quota
    // enforcement merges high-water marks into this update's observations.
    let next = next.get_or_insert_with(|| {
        observations
            .iter()
            .map(UsageWindow::from_observation)
            .collect()
    });
    let previous = previous.unwrap_or_else(|| {
        previous_observations
            .iter()
            .map(UsageWindow::from_observation)
            .collect()
    });
    for old in previous {
        if !next
            .iter()
            .any(|n| n.window == old.window && n.product == old.product)
        {
            next.push(old);
        }
    }
}
pub(crate) fn duration_minutes(window: &str) -> Option<i64> {
    match window {
        "gemini-weekly" | "3p-weekly" => Some(7 * 24 * 60),
        value => value.strip_suffix('m')?.parse().ok().filter(|n| *n > 0),
    }
}
/// Display projection only; policy enforcement uses the original model rules.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PolicyWindow {
    pub provider: String,
    pub account: String,
    pub product: String,
    pub window: String,
    pub duration_minutes: Option<i64>,
    pub percent: f64,
}
impl Policy {
    pub fn windows(&self) -> Vec<PolicyWindow> {
        let mut seen = std::collections::HashSet::new();
        let mut windows = Vec::new();
        for model in &self.models {
            for limit in &model.limits {
                if seen.insert((
                    &model.model.provider,
                    &model.model.account,
                    &model.model.product,
                    &limit.window,
                )) {
                    windows.push(PolicyWindow {
                        provider: model.model.provider.clone(),
                        account: model.model.account.clone(),
                        product: model.model.product.clone(),
                        window: limit.window.clone(),
                        duration_minutes: duration_minutes(&limit.window),
                        percent: limit.max_percent,
                    });
                }
            }
        }
        windows
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProviderUsage {
    #[serde(default)]
    pub plan: Option<String>,
    pub provider: String,
    pub account: String,
    pub windows: Vec<UsageWindow>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceKind {
    Current,
    GitWorktree,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceLocation {
    pub mode: WorkspaceKind,
    pub project: PathBuf,
    pub path: PathBuf,
    /// The branch recorded when this managed worktree was created.
    pub branch: Option<String>,
    /// Absent for historical records and a base specified only as a commit.
    pub base_branch: Option<String>,
    /// Exact starting ref for delivery; old records retain their name-only base.
    #[serde(default)]
    pub base_reference: Option<String>,
    pub baseline_commit: Option<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileChangeStatus {
    Added,
    Modified,
    Deleted,
    TypeChanged,
    ModeChanged,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileChangeRole {
    pub id: String,
    pub name: Option<String>,
    pub symbol: Option<RoleSymbol>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileChange {
    /// Raw relative path bytes preserve names that are not valid UTF-8.
    pub path: Vec<u8>,
    pub display_path: String,
    pub status: FileChangeStatus,
    pub additions: Option<u64>,
    pub deletions: Option<u64>,
    /// Bounded display-only unified diff. Never use it to apply a change.
    pub patch: Option<String>,
    pub patch_omitted: bool,
    #[serde(skip)]
    pub(crate) current_state: Option<Option<crate::workspace::FileState>>,
    /// Last completed file-change observation whose state matches this diff.
    #[serde(default)]
    pub last_attempt_id: Option<i64>,
    #[serde(default)]
    pub last_role: Option<FileChangeRole>,
    /// Distinct attempts in first observed modification order.
    #[serde(default)]
    pub modifying_attempt_ids: Vec<i64>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceChanges {
    pub location: WorkspaceLocation,
    pub baseline_available: bool,
    pub files: Vec<FileChange>,
}

#[cfg(target_os = "macos")]
impl Store {
    /// Read the latest saved observations; never opens a CLI or refreshes a meter.
    pub fn usage_windows(&self) -> anyhow::Result<Vec<ProviderUsage>> {
        let mut query = self.db.prepare(
            "SELECT provider,account,data FROM provider_snapshots ORDER BY provider,account",
        )?;
        let rows = query.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut usage = Vec::new();
        for row in rows {
            let (provider, account, raw) = row?;
            if let Some(value) = crate::providers::saved_usage(&provider, account, &raw)? {
                usage.push(value);
            }
        }
        Ok(usage)
    }

    /// Stored location only; reading it cannot scan or modify the workspace.
    pub fn workspace_location(&self, task_id: i64) -> anyhow::Result<WorkspaceLocation> {
        let task = self.task(task_id)?;
        Ok(match self.git_workspace(task_id)? {
            Some(git) => WorkspaceLocation {
                mode: WorkspaceKind::GitWorktree,
                project: git.source,
                path: git.directory,
                branch: git.worktree.map(|w| w.branch).filter(|b| !b.is_empty()),
                base_branch: git.base_branch,
                base_reference: git.base_reference,
                baseline_commit: Some(git.source_head),
            },
            None => WorkspaceLocation {
                mode: WorkspaceKind::Current,
                project: task.workspace.clone(),
                path: task.workspace,
                branch: None,
                base_branch: None,
                base_reference: None,
                baseline_commit: None,
            },
        })
    }

    /// Reuse both comparison engines and their writer/cleanup exclusion checks.
    pub fn workspace_changes(&mut self, task_id: i64) -> anyhow::Result<WorkspaceChanges> {
        let location = self.workspace_location(task_id)?;
        let record_version = self.file_authorship_version(task_id)?;
        let (baseline_available, mut files) = match location.mode {
            WorkspaceKind::GitWorktree => (true, self.git_diff(task_id)?.files),
            WorkspaceKind::Current => {
                let changes = self.current_folder_changes(task_id)?;
                // A display calculation budget, never a task execution limit.
                let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
                let mut patch_budget = 1024 * 1024;
                let files = changes
                    .changes
                    .into_iter()
                    // A folder appearing or going is not a file change; the
                    // files inside it are listed on their own.
                    .filter(|change| {
                        [&change.before, &change.after]
                            .into_iter()
                            .flatten()
                            .any(|entry| entry.kind != WorkspaceEntryKind::Directory)
                    })
                    .map(|change| {
                        use WorkspaceEntryKind::Directory;
                        let status = match (&change.before, &change.after) {
                            (None, _) => FileChangeStatus::Added,
                            (_, None) => FileChangeStatus::Deleted,
                            (Some(old), Some(new)) if old.kind != new.kind => {
                                FileChangeStatus::TypeChanged
                            }
                            (Some(old), Some(new)) if old.hash == new.hash => {
                                FileChangeStatus::ModeChanged
                            }
                            _ => FileChangeStatus::Modified,
                        };
                        let text = !change.text_omitted
                            && change.before.as_ref().is_none_or(|f| f.kind != Directory)
                            && change.after.as_ref().is_none_or(|f| f.kind != Directory);
                        let mut file = FileChange {
                            path: change.path,
                            display_path: change.display_path,
                            status,
                            additions: None,
                            deletions: None,
                            patch: None,
                            patch_omitted: true,
                            last_attempt_id: None,
                            last_role: None,
                            modifying_attempt_ids: Vec::new(),
                            current_state: Some(
                                change.after.as_ref().map(crate::current_folder::file_state),
                            ),
                        };
                        if text && std::time::Instant::now() < deadline {
                            let diff = similar::TextDiff::configure()
                                .deadline(deadline)
                                .diff_lines(
                                    change.before_text.as_deref().unwrap_or(""),
                                    change.after_text.as_deref().unwrap_or(""),
                                );
                            // Do not label a deadline fallback as an exact line count.
                            if std::time::Instant::now() < deadline {
                                let (mut additions, mut deletions) = (0, 0);
                                for line in diff.iter_all_changes() {
                                    match line.tag() {
                                        similar::ChangeTag::Insert => additions += 1,
                                        similar::ChangeTag::Delete => deletions += 1,
                                        _ => (),
                                    }
                                }
                                file.additions = Some(additions);
                                file.deletions = Some(deletions);
                                use std::fmt::Write;
                                let mut patch = BoundedPatch {
                                    text: String::new(),
                                    limit: patch_budget,
                                };
                                if write!(&mut patch, "{}", diff.unified_diff()).is_ok() {
                                    patch_budget -= patch.text.len();
                                    file.patch = Some(patch.text);
                                    file.patch_omitted = false;
                                } else {
                                    patch_budget = 0;
                                }
                            }
                        }
                        file
                    })
                    .collect();
                (changes.baseline.is_some(), files)
            }
        };
        #[cfg(test)]
        file_authorship::before_authors();
        self.attach_file_authors(task_id, &location.path, &mut files)?;
        anyhow::ensure!(
            self.file_authorship_version(task_id)? == record_version,
            "workspace activity changed while reading file authors; retry"
        );
        Ok(WorkspaceChanges {
            location,
            baseline_available,
            files,
        })
    }
}

#[cfg(target_os = "macos")]
struct BoundedPatch {
    text: String,
    limit: usize,
}
#[cfg(target_os = "macos")]
impl std::fmt::Write for BoundedPatch {
    fn write_str(&mut self, value: &str) -> std::fmt::Result {
        if self.text.len() + value.len() > self.limit {
            return Err(std::fmt::Error);
        }
        self.text.push_str(value);
        Ok(())
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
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
