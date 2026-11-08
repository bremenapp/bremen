// What the work produced, under the Lead's last message: its pull requests and
// the changed files with their branch. A file opens its diff; the header opens
// Changes, where Finder and Terminal are. Below them, a rewind's state.
import { basename, dirname } from "../../app/format";
import { restoreAction, restoreFailed, restoreText } from "../../app/model";
import type { TaskView } from "../../app/taskView";
import { useStore, useStoreKeys } from "../../app/store";
import { native } from "../../native/host";
import type { FileChange, TaskPullRequest } from "../../native/types";
import { Glyph, Icon, Spinner, lineWidth } from "../../ui/common";
import { FileCounts } from "../../ui/FileRow";

export function Result({ task, openFile }: { task: TaskView; openFile: (path: string | null) => void }) {
  return (
    <div class="result">
      <ResultChips task={task} openFile={openFile} />
      <WorkspaceRestoreLine task={task} />
    </div>
  );
}

function ResultChips({ task, openFile }: { task: TaskView; openFile: (path: string | null) => void }) {
  const row = useStore(task.app.store, (s) => task.app.taskRow(task.id, s));
  const stopped = useStore(task.store, (s) => s.control?.running === false);
  const files = useStore(task.store, (s) => s.changes?.files);
  const branch = useStore(task.store, (s) => s.workspace?.branch ?? null);
  if (!stopped || row?.status?.kind !== "done") return null;
  const prs = row.pull_requests;
  return (
    <div class="result-chips">
      {prs.length > 0 ? (
        <div class="pr-chips">
          {prs.map((pr) => (
            <button key={pr.url} type="button" class="tactile row pr-chip" onClick={() => void native.openURL(pr.url)}>
              <PullRequestGlyph state={pr.state ?? null} size={12} />
              <span class="pr-number">#{pr.number}</span>
              {pr.title ? <span class="pr-title">{pr.title}</span> : null}
            </button>
          ))}
        </div>
      ) : null}
      {files && files.length > 0 ? <ChangedFiles files={files} branch={branch} open={openFile} /> : null}
    </div>
  );
}

// Product decision: up to five files show; the rest wait in Changes.
const SHOWN_FILES = 5;
function ChangedFiles({ files, branch, open }: { files: readonly FileChange[]; branch: string | null; open: (path: string | null) => void }) {
  const added = files.reduce((sum, f) => sum + (f.additions ?? 0), 0);
  const removed = files.reduce((sum, f) => sum + (f.deletions ?? 0), 0);
  return (
    <div class="changed-files">
      <button type="button" class="tactile row changed-head" onClick={() => open(null)} aria-description="Opens Changes">
        {/* The task's closing line leads the card instead of a line of its own above it. */}
        <Icon name="checkmark" size={10} />
        <span class="changed-title">Task complete</span>
        <span class="changed-count">{files.length === 1 ? "1 file changed" : `${files.length} files changed`}</span>
        <FileCounts file={{ additions: added, deletions: removed }} />
        <span class="spacer" />
        {branch ? <><span class="fog"><Glyph kind="branch" size={12} /></span><span class="changed-branch">{branch}</span></> : null}
      </button>
      {files.slice(0, SHOWN_FILES).map((file) => {
        const folder = dirname(file.display_path);
        return (
          <button key={file.display_path} type="button" class="tactile row changed-file" onClick={() => open(file.display_path)}
            aria-description="Opens the diff">
            <span class="changed-name">{basename(file.display_path)}</span>
            {folder ? <span class="changed-folder">{folder}</span> : null}
            <span class="spacer" />
            <FileCounts file={file} />
          </button>
        );
      })}
      {files.length > SHOWN_FILES ? (
        <button type="button" class="tactile row changed-more" onClick={() => open(null)}>{files.length - SHOWN_FILES} more</button>
      ) : null}
    </div>
  );
}

// GitHub's colors, except closed: red means a problem in Bremen, and a closed pull
// request is not one.
const PR_PATHS: Record<"open" | "merged" | "closed", string> = {
  merged: "M2.8 3.8v3.4M2.8 3.8Q2.8 6.2 6.7 6.2",
  closed: "M2.8 3.8v3.4M6.8 1.4l2.8 2.8M9.6 1.4 6.8 4.2",
  open: "M2.8 3.8v3.4M8.2 7.2V4.4Q8.2 2.3 6.2 2.3H5.2M6.4 1.1 5.2 2.3",
};
// Three rings: a merge's third sits beside the line, the others' at its foot.
const prRings = (merged: boolean): [number, number][] => [[2.8, 2.3], [2.8, 8.7], [8.2, merged ? 6.2 : 8.7]];
export function PullRequestGlyph({ state, size = 11 }: { state: TaskPullRequest["state"]; size?: number }) {
  const kind = state ?? "open";
  const tone = state === "open" ? "var(--added)" : state === "merged" ? "var(--merged)" : "var(--fog)";
  return (
    <svg width={size} height={size} viewBox="0 0 11 11" aria-hidden="true" fill="none" stroke={tone}
      stroke-width={lineWidth(size, 11)} stroke-linecap="round" stroke-linejoin="round">
      {prRings(kind === "merged").map(([x, y]) => <circle key={`${x}${y}`} cx={x} cy={y} r={1.5} />)}
      <path d={PR_PATHS[kind]} />
    </svg>
  );
}

function WorkspaceRestoreLine({ task }: { task: TaskView }) {
  const s = useStoreKeys(task.store, ["workspaceRestore", "control", "busy", "connected", "workspace"]);
  useStore(task.app.store, (state) => task.app.canAct(state));
  const failure = task.rewindFailure;
  const status = task.workspaceRestoreNotice(s);
  if (!task.restoringFiles && !failure && !status) return null;
  const enabled = task.canRestoreFiles(s);
  let body;
  if (task.restoringFiles) {
    body = <><Spinner size={10} color="var(--quiet)" /><span>Restoring files…</span></>;
  } else if (failure) {
    body = (
      <>
        <span data-tip={failure.message}>Couldn't rewind files before {failure.role}'s call</span>
        <button type="button" class="restore-action" disabled={!enabled} onClick={() => task.recoverFiles()}>
          {failure.undo === null ? "Try again" : "Undo"}
        </button>
      </>
    );
  } else if (status) {
    const action = restoreAction(status);
    const tip = status.checkpoint.workspace_snapshot?.error
      ?? (restoreFailed(status) ? "File restoration did not finish. Recover before continuing." : "Model conversations are unchanged.");
    body = (
      <>
        <span data-tip={tip}>{restoreText(status)}</span>
        {action && s.control?.running !== true ? (
          <button type="button" class="restore-action" disabled={!enabled} onClick={() => task.recoverFiles()}>{action}</button>
        ) : null}
      </>
    );
  }
  return <div class="restore-line">{body}</div>;
}
