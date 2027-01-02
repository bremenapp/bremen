import { arr, bool, int, lit, nullable, obj, oneOf, optional, str, type Infer } from "./schema";

// Open PR for a team or solo task, read from its worktree:
// the branch, the starting branch the PR goes into, the remote (nil without
// one), the branch's commit, the commits the remote lacks by subject (newest
// first) and the files Bremen commits first, by path. Git's ignored files are
// not among them.
export const PullRequestPlan = obj({
  branch: str,
  base: str,
  remote: nullable(str),
  // Fingerprint of the planned push URLs. Never expose the URLs to the page.
  push_target: nullable(str),
  repository: nullable(str),
  head: str,
  commits: arr(str),
  uncommitted: arr(str),
});
export type PullRequestPlan = Infer<typeof PullRequestPlan>;
// no_remote or destination_changed: nothing pushed. push_rejected: the remote
// refused the branch (it is ahead, or a rule). push_failed: any other push
// failure. gh_missing, gh_signed_out: pushed, but no GitHub CLI or no account
// signed in to it. create_failed: pushed, but gh could not open or read the PR.
export const PullRequestStop = lit("no_remote", "destination_changed", "push_rejected", "push_failed", "gh_missing", "gh_signed_out", "create_failed", "merge_failed");
export type PullRequestStop = Infer<typeof PullRequestStop>;
// A task's latest Open PR, until the next starts. working while Git and gh
// run; then stop and Git's or gh's last lines, or no stop once the PR shows
// among the task's pull requests. id names the job OpenPullRequest answered.
export const PullRequestJob = obj({
  id: int,
  task_id: int,
  branch: str,
  remote: nullable(str),
  working: bool,
  // True only for a user-confirmed GitHub merge.
  merging: optional(bool),
  stop: nullable(PullRequestStop),
  text: nullable(str),
});
export type PullRequestJob = Infer<typeof PullRequestJob>;
export const OpenPullRequestReply = obj({ job: int });
// What Merge into main would bring into the local starting branch. remote: a
// PR's remote; the card asks to merge only without one. commits: the branch's
// commits the starting branch lacks. uncommitted: files Bremen commits first,
// as Open PR lists them. moved_on: the starting branch has commits the branch
// lacks, so Bremen rebases first. pushed: the branch is on a remote, so it is
// not rebased. kept: the user chose Keep the branch at this commit.
export const MergePlan = obj({
  branch: str,
  base: str,
  remote: nullable(str),
  head: str,
  base_head: str,
  commits: int,
  uncommitted: arr(str),
  moved_on: bool,
  pushed: bool,
  kept: bool,
});
export type MergePlan = Infer<typeof MergePlan>;
// Where Merge into main stopped, with both branches and the files as they
// were. moved_on: the starting branch moved on and the branch was pushed.
// conflict: rebasing conflicted in files. local_changes: the starting
// branch's checkout has uncommitted changes to files the merge changes.
// failed: Git refused some other way, its lines in text.
export const MergeStop = lit("moved_on", "conflict", "local_changes", "failed");
export type MergeStop = Infer<typeof MergeStop>;
export const MergeOutcome = obj({
  stop: nullable(MergeStop),
  files: arr(str),
  text: nullable(str),
});
export type MergeOutcome = Infer<typeof MergeOutcome>;

// Local and cached remote branches; default prefers origin/HEAD, then the local
// default. current describes the source checkout, not the new task location.
export const GitBranchRow = obj({
  name: str,
  // Unique even when a local and a remote branch share a name; the value sent as base.
  reference: str,
  commit: str,
  current: bool,
  default: bool,
});
export type GitBranchRow = Infer<typeof GitBranchRow>;
// A Git folder's checkout, read from .git/HEAD without running Git: the
// branch, or the commit's first 7 characters when detached; nil when the
// HEAD could not be read. Folders that are not Git have no entry.
export const FolderHead = obj({ path: str, branch: nullable(str) });
export type FolderHead = Infer<typeof FolderHead>;
export const ProjectInfoReply = obj({
  git: nullable(obj({
    branches: arr(GitBranchRow),
    // Legacy source metadata. New worktrees do not copy dirty files; 0.1 screens
    // do not display a warning or offer to import them.
    uncommitted: int,
  })),
  // With no repository: what Set up Git would commit, or the repository the
  // folder already belongs to. The token identifies the first commit preview.
  setup: nullable(oneOf(
    obj({ kind: lit("new"), files: int, bytes: int, token: str }),
    obj({ kind: lit("nested"), root: str }),
  )),
});
export type ProjectInfoReply = Infer<typeof ProjectInfoReply>;

// Files and folders for an @ mention: Git's tracked and untracked files that
// still exist, without ignored ones, a folder before what it holds. Paths are
// relative with / and no trailing /. truncated means the cap was reached after filtering by query.
// A draft lookup includes matching parent folders. The editor picks the longest path.
export const WorkspaceFilesReply = obj({
  entries: arr(obj({ path: str, folder: bool })),
  truncated: bool,
});
export type WorkspaceFilesReply = Infer<typeof WorkspaceFilesReply>;

// ---- Task view ---------------------------------------------------------------

export const WorkspaceLocation = obj({
  // A removed checkout retains its branch and diff. Disable Open while retired;
  // an explicit continuation recreates it, never a list or history read.
  retired: optional(bool),
  // A tracked file requested an external filter on the last managed checkout.
  skipped_filters: optional(bool),
  mode: lit("current", "git_worktree"),
  project: str,
  path: str,
  branch: optional(str),
  // Older records and commit-only bases have no base branch.
  base_branch: optional(str),
  baseline_commit: optional(str),
});
export type WorkspaceLocation = Infer<typeof WorkspaceLocation>;

// Both workspace modes share this shape. path preserves raw bytes; display_path
// may replace invalid UTF-8. Binary, large or unavailable text keeps metadata and
// marks patch_omitted. Nil line counts are unknown, not zero.
export const FileChange = obj({
  path: arr(int),
  display_path: str,
  status: lit("added", "modified", "deleted", "type_changed", "mode_changed"),
  additions: optional(int),
  deletions: optional(int),
  patch: optional(str),
  patch_omitted: bool,
  // Before and after content identities and modes when the patch is omitted.
  versions: optional(str),
});
export type FileChange = Infer<typeof FileChange>;

// Call boundaries exist only for workspace-writing attempts in managed Git
// worktrees. A missing end is not an empty diff. A boundary with a null commit
// and an error cannot be restored; old checkpoints omit workspace_snapshot.
// Restore and undo require an idle task and stop its terminal before backup. They write only paths changed between
// the backup and target snapshots, reset the index to HEAD, and keep snapshot-only
// files untracked. HEAD and branch positions stay put; admission waits for the
// resulting checkpoint. Lead and resumed writing sessions receive a Bremen notice
// on their next input; model conversations retain their existing messages.
export const WorkspaceSnapshot = obj({
  phase: lit("start", "end", "restore", "undo"),
  // For restore/undo this is the backup taken before changing files.
  commit: optional(str),
  error: optional(str),
  restore: optional(obj({
    attempt_id: int,
    target_commit: str,
    undo_of: optional(int),
    // An interrupted restore retains its lease. Undo its backup to recover;
    // if capture never saved a backup, retry the restore.
    pending: bool,
    applied: bool,
  })),
});
export type WorkspaceSnapshot = Infer<typeof WorkspaceSnapshot>;
export const WorkspaceSnapshotCheckpoint = obj({
  id: int,
  task_id: int,
  attempt_id: optional(int),
  created_ms: int,
  // SHA-256 workspace fingerprint; never a Git tree or commit id.
  workspace_revision: str,
  workspace_snapshot: optional(WorkspaceSnapshot),
});
export type WorkspaceSnapshotCheckpoint = Infer<typeof WorkspaceSnapshotCheckpoint>;

export const AttemptSnapshotsReply = obj({
  // True means the snapshots may include terminal/user writes. Show shared
  // workspace changes, without attributing the whole diff to this role.
  terminal_overlap: bool,
  // Show call changes only after a writing attempt ends, with a saved boundary
  // including a failed capture. No boundaries means read-only, unmanaged or older
  // history; it must not appear as an unrecorded change.
  attempt_id: int,
  // Core reads the call's saved end state. Never infer this from missing snapshots
  // or task-wide running: the Lead can keep working after this call ends.
  running: bool,
  writes_workspace: bool,
  // Echo with the current control and workflow revisions for restore/undo.
  checkpoint_id: optional(int),
  start: optional(WorkspaceSnapshotCheckpoint),
  end: optional(WorkspaceSnapshotCheckpoint),
  // Includes incomplete restores so their backup can be used to recover.
  latest_restore: optional(WorkspaceSnapshotCheckpoint),
});
export type AttemptSnapshotsReply = Infer<typeof AttemptSnapshotsReply>;

// Changed by reads only the paths and line counts for each finished call.
// A null list means the call has no pair of snapshots to compare.
const callFiles = {
  attempt_id: int,
  start_commit: str,
  end_commit: str,
  files: arr(FileChange),
};
export const AttemptFileList = obj(callFiles);
export type AttemptFileList = Infer<typeof AttemptFileList>;

export const AttemptDiffReply = obj({
  ...callFiles,
  terminal_overlap: bool,
  // Same limits and binary/omitted patch semantics as the task Git diff.
  patch: arr(int),
  total_bytes: int,
  truncated: bool,
});
export type AttemptDiffReply = Infer<typeof AttemptDiffReply>;

// Task-wide durable footer, present even when its role call is outside the loaded
// history page. later_calls counts saved workspace-writing role attempts after
// the target and before the original rewind; read-only calls and Lead turns do
// not count. It describes later writing calls also rewound, not all later calls.
// execution_started uses admission's input checkpoint, never wall-clock order;
// once true, a successful footer stays hidden even after execution finishes or
// the app reopens. A failed footer and its recovery action persist until recovery.
export const WorkspaceRestoreStatus = obj({
  checkpoint_id: int,
  checkpoint: WorkspaceSnapshotCheckpoint,
  role: str,
  later_calls: int,
  execution_started: bool,
});
export type WorkspaceRestoreStatus = Infer<typeof WorkspaceRestoreStatus>;

export const WorkspaceChanges = obj({
  // true is an expected writer/read race or held Git operation lock.
  // It is not an empty comparison or a failure.
  // Keep the last files and retry Diff after activity changes; older replies
  // omit this field. A false value carries a stable display comparison.
  updating: optional(bool),
  location: WorkspaceLocation,
  baseline_available: bool,
  latest_edit_ms: optional(nullable(int)), // Newest observed edit in the live diff.
  files: arr(FileChange),
});
export type WorkspaceChanges = Infer<typeof WorkspaceChanges>;
