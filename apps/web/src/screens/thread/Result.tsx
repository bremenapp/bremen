// What the work produced, under the Lead's last message: its pull requests and
// the changed files with their branch, drawn as one card. A file opens its
// diff and stays marked while it shows; the summary row opens Changes, where
// Finder and Terminal are. A footer row says the PR merged and offers Save team
// and, once merged, Archive. Below the card, a rewind's state, where the user
// can tell the Lead why they rewound.
import { lineCounts } from "../../app/diff";
import { effortLevel } from "../../app/effort";
import { ago, counted, effortTitle, modelTitle } from "../../app/format";
import { restoreAction, restoreFailed, restoreText, type TaskCrew } from "../../app/model";
import { hasOpenOrMergedPR, rowTitle } from "../../app/text";
import type { TaskView } from "../../app/taskView";
import { useCanAct, usePushCard, usePushing } from "../paneHooks";
import { useStore, useStoreKeys } from "../../app/store";
import { openWebLink } from "../../ui/openPath";
import type { CallRun, FileChange, LocalMerge, PushResult, RoleIdentity, RoleSymbol, TaskPullRequest, WorkspaceRestoreStatus } from "../../native/types";
import { Button, CopyButton, Glyph, Icon, ProblemMark, PullRequestGlyph, Spinner, useNow } from "../../ui/common";
import { CommentEditor } from "../../ui/Comments";
import { FileCounts, FileRow } from "../../ui/FileRow";
import { MarkLine } from "../../ui/MarkLine";
import { askName } from "../../ui/Modal";
import { RoleMark, RoleTile } from "../../ui/RoleTile";
import { tipped } from "../../ui/tips";

export function Result({ task, openFile }: { task: TaskView; openFile: (path: string | null) => void }) {
  return (
    <div class="result">
      <ResultCard task={task} openFile={openFile} />
      <WorkspaceRestoreLine task={task} />
      <RewindRecovery task={task} />
    </div>
  );
}

// Product decision: one card holds the result. Its pull requests lead as
// title rows that open GitHub; a summary row with a done check, the file count,
// line counts and branch opens Changes; each changed file is one 28pt row.
// "Task complete" is read with the summary row, not shown as words.
function ResultCard({ task, openFile }: { task: TaskView; openFile: (path: string | null) => void }) {
  const row = useStore(task.app.store, (s) => task.app.taskRow(task.id, s));
  const stopped = useStore(task.store, (s) => s.control?.running === false);
  const gitError = useStore(task.store, (s) => s.gitError);
  const files = useStore(task.store, (s) => s.changes?.files);
  const branch = useStore(task.store, (s) => s.workspace?.branch ?? null);
  const shown = useStore(task.panel, (p) => (p.open && p.file && "path" in p.file ? p.file.path : null));
  const push = useStore(task.store, (s) => s.control?.push ?? null);
  const local = useStore(task.store, (s) => s.control?.local_merge ?? null);
  const noRemote = useStore(task.store, (s) => s.merge?.plan.remote === null);
  const checks = useStore(task.store, (s) => s.resultChecks);
  if (!stopped || row?.status?.kind !== "done") return null;
  const prs = row.pull_requests;
  const lastPr = prs.at(-1) ?? null;
  const changed = files ?? [];
  const outcome = push?.outcome;
  const failedPush = push && outcome && outcome !== "ok" ? { outcome, text: push.text } : null;
  const failedCreate = checks?.pr_create_failed && prs.length === 0;
  if (!gitError && prs.length === 0 && changed.length === 0 && !failedPush && !failedCreate && !checks?.tests.length && !checks?.review) return null;
  // Product decision (E26): a team or solo role in a worktree can open a
  // PR. Until one is open or merged, the branch heads the card, as in E28, and
  // Open PR ends it; the PR line then takes the branch's place.
  // Without a remote the branch merges locally instead (E28), and the head
  // says so; after the merge it says where the branch went.
  const opens = !gitError?.sync && branch !== null && !noRemote && local === null
    && !hasOpenOrMergedPR(row);
  const headed = branch !== null && (opens || noRemote || local !== null);
  return (
    <div class="result-card">
      {headed ? <BranchHead task={task} branch={branch} where={local ? `merged into ${local.base}` : noRemote ? "local branch · no remote" : null} /> : null}
      {local?.rebased ? (
        <div class="row result-rebased">
          <span class="fog"><Glyph kind="branch" size={13} /></span>
          <span>Rebased onto {local.base}</span>
          <span class="spacer" />
          <span class="result-branch-where">tests ran before the rebase</span>
        </div>
      ) : null}
      {prs.map((pr) => (
        <button key={pr.url} type="button" class="tactile row result-pr" onClick={() => openWebLink(pr.url)}
          aria-description="Opens on GitHub">
          <PullRequestGlyph state={pr.state ?? null} size={13} />
          {pr.state === "draft" ? <span>Draft</span> : null}
          <span class="pr-number">#{pr.number}</span>
          {pr.title ? <span class="pr-title">{pr.title}</span> : null}
          <span class="spacer" />
          <span class="fog"><Icon name="external" size={10} /></span>
        </button>
      ))}
      {gitError && <div class="result-push" role="alert">{gitError.text}
        <Button tactile="ghost" onClick={() => task.retryGit()}>{gitError.sync ? "Retry Git sync" : "Retry merge check"}</Button>
      </div>}
      {failedPush ? (
        <div class="result-push">
          <PushLine outcome={failedPush.outcome} text={failedPush.text} />
        </div>
      ) : null}
      {failedCreate ? <div class="row result-check failed"><ProblemMark /><span>Couldn’t create the pull request</span></div> : null}
      <CheckRows task={task} changed={changed.length > 0} />
      {changed.length > 0 ? <ChangedFiles files={changed} branch={headed ? null : branch} shown={shown} open={openFile}
        checked={checks !== null} /> : null}
      <ResultFooter task={task} merged={local !== null || lastPr?.state === "merged"} local={local}
        pr={lastPr} opens={opens} />
    </div>
  );
}

// Product decision: the card's last row. With the merge glyph, "Merged into
// main · 2m ago" after Merge into, whose time Bremen records, or once a PR
// merged on GitHub, with GitHub's merge time from a command output or Bremen's
// own lookup, and "Merged into main" without one (E20); at the right, Save team for an Auto team or for a saved team this
// task ran on other models, and Archive once merged. Archiving leaves the same Undo line as the sidebar.
function ResultFooter({ task, merged, local, pr, opens }: {
  task: TaskView; merged: boolean; local: LocalMerge | null; pr: TaskPullRequest | null; opens: boolean;
}) {
  const at = local?.merged_ms ?? pr?.merged_ms ?? null;
  const base = local?.base ?? pr?.base ?? null;
  const visible = useStore(task.app.store, (s) => s.visible);
  const now = useNow(60_000, visible && at !== null);
  const row = useStore(task.app.store, (s) => task.app.taskRow(task.id, s));
  const crew = useStore(task.store, (s) => s.taskCrew);
  const busy = useStore(task.app.store, (s) => s.busy);
  const canAct = useCanAct(task);
  const asking = usePushCard(task) !== null;
  const pushing = task.pushing();
  const saving = saveState(row ?? null, crew);
  const review = !merged && pr?.state === "open" && task.store.state.workspace?.branch;
  if (!row || (!merged && !saving && !opens && !review)) return null;
  const archive = () => task.app.archiveTasks([row.id]);
  return (
    <div class="result-foot">
      {merged ? <span class="result-merged"><PullRequestGlyph state="merged" size={11} />
        {[base ? `Merged into ${base}` : "Merged", at !== null ? ago(at, now) : null].filter(Boolean).join(" · ")}</span> : null}
      <span class="spacer" />
      {saving ? <SaveTeam task={task} crew={saving} name={rowTitle(row)} class="result-save" disabled={busy} /> : null}
      {review && pr ? (
        <Button tactile="solid" disabled={!canAct || asking} onClick={() => task.openPullRequest(pr.number)}>
          Review merge
        </Button>
      ) : null}
      {opens ? (
        <Button tactile="solid" class="result-open-pr" disabled={!canAct || asking}
          onClick={() => task.openPullRequest()}>
          {pushing ? <Spinner size={10} color="currentColor" /> : null}Open PR<Icon name="external" size={10} />
        </Button>
      ) : null}
      {merged ? (
        <Button tactile="ghost" class="result-archive" disabled={busy} onClick={archive}>
          <Icon name="archive" size={11} />Archive
        </Button>
      ) : null}
    </div>
  );
}

// The task branch at the head of the card: before a one-role task's PR, local
// until pushed, then on the remote an Open PR pushed it to; without a remote,
// local, then merged into the starting branch.
function BranchHead({ task, branch, where }: { task: TaskView; branch: string; where: string | null }) {
  const pushed = useStore(task.app.store, () => {
    const job = task.app.pullRequestJob(task.id);
    return job && job.branch === branch && !job.working && job.stop !== null && ["gh_missing", "gh_signed_out", "create_failed"].includes(job.stop)
      ? job.remote : null;
  });
  return (
    <div class="row result-branch">
      <span class="fog"><Glyph kind="branch" size={13} /></span>
      <span class="result-branch-name">{branch}</span>
      <span class="spacer" />
      <span class="result-branch-where">{where ?? (pushed ? `on ${pushed}` : "local branch")}</span>
    </div>
  );
}

// Whether a team task's card and Team tab offer Save team: for an Auto team,
// or a saved team this task ran on other models, or once saved, "Saved as".
export function saveState(row: { alone: unknown } | null, crew: TaskCrew | null): TaskCrew | null {
  return !row?.alone && crew !== null && (crew.savedAs !== null || crew.name === null || crew.changed) ? crew : null;
}
// Product decision: Save team, or once this task's team is saved, "Saved as
// <team>", which opens that team in Teams; another change in the task brings
// Save team back.
export function SaveTeam({ task, crew, name, class: className, disabled }: {
  task: TaskView; crew: TaskCrew; name: string; class: string; disabled: boolean;
}) {
  if (crew.savedAs) {
    const { teamId, name: team } = crew.savedAs;
    return (
      <Button tactile="ghost" class={className} tip={`Open ${team} in Teams`} onClick={() => task.app.openTeam(teamId)}>
        <Icon name="checkmark" size={10} />Saved as {team}
      </Button>
    );
  }
  return (
    <Button tactile="ghost" class={className} disabled={disabled} onClick={() => askSaveTeam(task, crew, name)}>
      <Icon name="plus" size={10} />Save team
    </Button>
  );
}

// Product decision: saving a task's team names it after the task and lists the
// roles with the models and effort the new team keeps, this task's changes
// included, marked as the Team tab marks them. A saved team the task changed
// is saved as a new team. The first save says where team instructions go (E57).
export function askSaveTeam(task: TaskView, crew: TaskCrew, name: string): void {
  const body = (
    <>
      <div class="save-team-roles">
        {crew.members.map((member) => (
          <div key={member.id} class="save-team-role">
            <RoleTile symbol={member.symbol} size={12} bare />
            <span class="save-team-name">{member.name}</span>
            <span class="save-team-model">{member.model ? modelTitle(member.model.model) : ""}</span>
            <span class="save-team-effort">{effortTitle(effortLevel(member.effort) ?? "")}</span>
          </div>
        ))}
      </div>
      {task.app.firstTeamSave() ? <p class="save-team-later">Add team instructions later in Teams.</p> : null}
    </>
  );
  askName("Save this team", "Save", (value) => task.app.saveTaskTeam(task.id, value), { initial: name, body });
}

// Product decision: a push that failed is a Mark Line under the pull requests,
// named by how it failed, with Git's own lines after it to open and copy.
const PUSH_FAILED: Record<Exclude<PushResult["outcome"], "ok">, string> = {
  behind: "Push behind the remote",
  rejected: "Push rejected",
  no_remote: "No remote to push to",
  detached: "Push from no branch",
  other: "Push failed",
};
function PushLine({ outcome, text }: { outcome: keyof typeof PUSH_FAILED; text: string | null }) {
  return (
    <MarkLine title={PUSH_FAILED[outcome]} text={text ?? ""}>
      {text ? <CopyButton text={() => text} tip="Copy error" /> : null}
    </MarkLine>
  );
}

// Product decision: up to five files show; the rest wait in Changes.
const SHOWN_FILES = 5;
// Product decision (E12, T2): each test runner and Review’s result
// take a row above the files, with the check on them, signed at the right
// with the role and the model and effort of the call it comes from (G1). Each row opens
// that call, except for a role working alone, whose turns are the
// conversation itself. Without a test run, a task that changed files says
// Tests not run. Nothing here comes from a model's words.
function CheckRows({ task, changed }: { task: TaskView; changed: boolean }) {
  const checks = useStore(task.store, (s) => s.resultChecks);
  const alone = useStore(task.app.store, (s) => task.app.isAlone(task.id, s));
  const canInspect = useCanAct(task);
  if (!checks) return null;
  const open = (attempt: number) => (alone ? null : () => task.openCall(attempt));
  // The model and effort the call ran on, as the core recorded it. Never the
  // team setting, which may differ: unknown shows the role alone.
  const signer = (role: RoleIdentity | null, run: CallRun | null | undefined): Signer | null => {
    if (!role) return null;
    const effort = effortLevel(run?.effort);
    const model = run ? [modelTitle(run.model), effort ? effortTitle(effort) : null].filter(Boolean).join(" · ") : null;
    return { symbol: role.symbol, name: role.name, model };
  };
  const { review } = checks;
  const ordered = [...checks.tests].sort((a,b) =>
    Number(!!a.outdated) - Number(!!b.outdated) || Number(a.passed !== false) - Number(b.passed !== false));

  const blocks = (n: number) => (n === 1 ? "1 block" : `${n} blocks`);
  return (
    <div class="result-checks">
      {ordered.map((t) => {
        const state = t.outdated || t.passed === null ? "outdated" : t.passed ? "passed" : "failed";
        const title = t.outdated ? "Changes since last run" : t.passed === null ? "Result unknown"
          : t.project_check ? (t.passed ? "Check passed" : "Check failed")
          : t.passed ? "Tests pass" : "Tests fail";
        const count = !t.outdated && t.count !== null ? ` ${t.count}` : "";
        const tool = t.tool_id;
        return (
          <div key={`${t.attempt_id}-${t.label}-${tool}`} class="result-run">
            <CheckRow open={open(t.attempt_id)} signer={signer(t.role, t.run)} state={state}
              text={`${title} · ${t.label}${count}`} />
            {tool != null && <Button tactile="ghost" class="result-output" disabled={!canInspect} why={task.whyNot()}
              aria-label={`Show command and output for ${t.label}`}
              onClick={() => task.inspect({ kind: "tool", id: tool })}>Output</Button>}
          </div>
        );
      })}
      {changed && !ordered.length && (
        <div class="row result-check"><span class="result-check-mark fog">—</span><span>{checks.has_finished_commands === false ? "No finished commands recorded" : "No test command recognized"}</span></div>
      )}
      {review ? (
        <CheckRow open={open(review.attempt_id)} signer={signer(review.role, review.run)}
          state={review.open > 0 ? "failed" : "passed"}
          text={review.open > 0 ? `Review: ${blocks(review.open)} open` : `Review passed${review.fixed > 0 ? ` · ${blocks(review.fixed)} fixed` : ""}`} />
      ) : null}
    </div>
  );
}

interface Signer { symbol: RoleSymbol; name: string; model: string | null }

function CheckRow({ open, signer, state, text }: {
  open: (() => void) | null; signer: Signer | null; state: "passed" | "failed" | "outdated"; text: string;
}) {
  const body = (
    <>
      <span class="result-check-mark">{state === "outdated" ? "—" : state === "passed" ? <Icon name="checkmark" size={10} /> : <ProblemMark />}</span>
      <span class="result-check-text">{text}</span>
      <span class="spacer" />
      {signer ? (
        <span class="result-check-signer">
          <RoleMark symbol={signer.symbol} size={12} />
          <span class="result-check-role">{signer.name}</span>
          {signer.model ? <span>{signer.model}</span> : null}
        </span>
      ) : null}
    </>
  );
  return open ? (
    <button type="button" class={`tactile row result-check ${state}`} onClick={open} aria-description="Opens the role call">{body}</button>
  ) : <div class={`row result-check ${state}`}>{body}</div>;
}

function ChangedFiles({ files, branch, shown, open, checked }: {
  files: readonly FileChange[]; branch: string | null; shown: string | null; open: (path: string | null) => void;
  checked: boolean;
}) {
  const lines = lineCounts(files);
  const count = files.length === 1 ? "1 file" : `${files.length} files`;
  return (
    <div class="changed-files">
      <button type="button" class="tactile row changed-head" onClick={() => open(null)} aria-description="Opens Changes">
        {checked ? <span class="fog"><Icon name="doc" size={11} /></span> : <Icon name="checkmark" size={10} />}
        <span class="changed-count"><span class="hidden-label">Task complete, </span>{count}</span>
        <FileCounts file={lines} />
        <span class="spacer" />
        {branch ? <><span class="fog"><Glyph kind="branch" size={12} /></span><span class="changed-branch">{branch}</span></> : null}
      </button>
      {files.slice(0, SHOWN_FILES).map((file) => (
        <FileRow key={file.display_path} file={file} open={() => open(file.display_path)} selected={file.display_path === shown} />
      ))}
      {files.length > SHOWN_FILES ? (
        <button type="button" class="tactile row changed-more" onClick={() => open(null)}>{files.length - SHOWN_FILES} more</button>
      ) : null}
    </div>
  );
}

// A later run or rewind can retire the original checkpoint. Never attach
// the old explanation to a new one or replace a message in progress.
function RewindRecovery({ task }: { task: TaskView }) {
  const s = useStoreKeys(task.store, ["workspaceRestore", "control", "busy", "connected", "rewindDraft", "draft"]);
  const draft = s.rewindDraft;
  if (!draft?.text.trim() || !s.connected || !s.control || task.rewindToExplain(s)?.checkpoint.id === draft.checkpoint) return null;
  return (
    <div class="restore-card rewind-recovery">
      <div>This reason belongs to an earlier rewind.</div>
      <div class="queue-edit">
        <textarea readOnly aria-label="Earlier rewind reason" value={draft.text} />
        <CopyButton text={() => draft.text} tip="Copy reason" />
        <Button tactile="ghost" disabled={s.busy} onClick={() => task.app.drafts.recoverRewind(task.id, draft)}>
          {s.draft ? "Append to draft" : "Move to draft"}
        </Button>
        <Button tactile="ghost" disabled={s.busy} onClick={() => task.app.drafts.writeRewind(task.id)}>Dismiss</Button>
      </div>
    </div>
  );
}

function WorkspaceRestoreLine({ task }: { task: TaskView }) {
  const s = useStoreKeys(task.store, ["workspaceRestore", "control", "busy", "connected", "workspace", "rewindDraft"]);
  useCanAct(task);
  usePushing(task);
  const failure = task.rewindFailure;
  const status = task.workspaceRestoreNotice(s);
  // One role working alone rewinds its own turn, and reads the reason itself.
  const alone = useStore(task.app.store, (a) => task.app.isAlone(task.id, a));
  const point = alone ? "turn" : "call";
  const reader = alone && status ? status.role : "the Lead";
  if (!task.restoringFiles && !failure && !status) return null;
  const enabled = task.canRestoreFiles(s);
  // The reason box follows the rewind, not whether a message can go this
  // moment: the words being written stay through a send and a failed one.
  const toExplain = !task.restoringFiles && !failure ? task.rewindToExplain(s) : null;
  const canExplain = toExplain !== null && task.canExplainRewind(s);
  const writing = toExplain && s.rewindDraft?.checkpoint === toExplain.checkpoint.id ? s.rewindDraft : null;
  let body;
  if (task.restoringFiles) {
    body = <><Spinner size={10} color="var(--quiet)" /><span>Restoring files…</span></>;
  } else if (failure) {
    body = (
      <MarkLine title={`Couldn't rewind files before ${failure.role}'s ${point}`} text={failure.message}>
        <Button tactile="ghost" class="restore-action" disabled={!enabled} onClick={() => task.recoverFiles()}>
          {failure.undo === null ? "Try again" : "Undo"}
        </Button>
      </MarkLine>
    );
  } else if (status) {
    const action = restoreAction(status);
    const failed = restoreFailed(status);
    const tip = status.checkpoint.workspace_snapshot?.error
      ?? (failed ? "File restoration did not finish. Recover before continuing." : "Model conversations are unchanged.");
    body = (
      <>
        {/* Product decision: the rewind as one sentence in a quiet card
            (E25): whose call it went back before and how many later write
            calls went back too; why it failed is the tip. */}
        <span class="restore-what" {...tipped(`${restoreText(status, alone)}. ${tip}`, true)}>
          {failed ? <ProblemMark size={10} /> : <Icon name="rewind" size={12} />}
          <span>{rewoundSentence(status, alone, failed)}</span>
        </span>
        {action && s.control?.running !== true ? (
          <Button tactile="ghost" class="restore-action" disabled={!enabled} onClick={() => task.recoverFiles()}>
            {action === "Undo" ? <Icon name="rewind" size={11} /> : null}{action}
          </Button>
        ) : null}
      </>
    );
  }
  const explainable = status && canExplain && !writing && !s.rewindDraft?.text.trim() && !task.restoringFiles && !failure;
  return (
    <div class="restore-card">
      <div class="restore-line">{body}</div>
      {explainable ? (
        <Button tactile="ghost" class="restore-reason" tip={`Tell ${reader} why you rewound`}
          onClick={() => task.app.drafts.writeRewind(task.id, { checkpoint: status.checkpoint.id, text: "" })}>Add reason for Lead</Button>
      ) : null}
      {writing ? (
        <>
          <div class="restore-reason-label">Add reason · {reader === "the Lead" ? "Lead" : reader} reads it once, with which {point} was rewound</div>
          <CommentEditor key={writing.checkpoint} text={writing.text} change={text => task.app.drafts.writeRewind(task.id, { ...writing, text })}
            placeholder={`Reason for ${reader}`} action={alone ? "Send" : "Send to Lead"} blocked={!canExplain} readOnly={s.busy}
            cancel={() => task.app.drafts.writeRewind(task.id)} save={text => task.explainRewind(text)} />
        </>
      ) : null}
    </div>
  );
}

// "Rewound to before Coding's call · 1 later call undone".
function rewoundSentence(status: WorkspaceRestoreStatus, alone: boolean, failed: boolean): string {
  const point = `before ${status.role}'s ${alone ? "turn" : "call"}`;
  if (failed) return `Rewind ${point} unfinished`;
  if (status.checkpoint.workspace_snapshot?.phase === "undo") return `Rewind ${point} undone`;
  const later = alone || status.later_calls === 0 ? ""
    : ` · ${counted(status.later_calls, "later call")} undone`;
  return `Rewound to ${point}${later}`;
}
