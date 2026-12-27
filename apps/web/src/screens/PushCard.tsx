// Open PR's card above the message box, for a task where one role works
// alone: what the push sends and where (the commits, the files Bremen commits
// first, Git's command), Allow push and Keep local. Once allowed it follows
// Home's job for the task: pushing, then the PR on the result card, or why it
// stopped with what to do: a command to copy, Try again, or Ask <role>.
import { useState } from "preact/hooks";
import { counted } from "../app/format";
import { commitTitle } from "../app/text";
import type { TaskView } from "../app/taskView";
import { useStore } from "../app/store";
import type { PullRequestJob, PullRequestPlan, PullRequestStop } from "../native/types";
import { Button, Chevron, Copyable, CopyButton, Glyph, Icon, ProblemMark, Spinner } from "../ui/common";
import { modal } from "../ui/Modal";
import { composingKey } from "../ui/sendsOnReturn";
import { useCanAct, useFocusedKey, usePushCard } from "./paneHooks";

export function PushCard({ task }: { task: TaskView }) {
  const card = usePushCard(task);
  if (!card) return null;
  if (card === "submitting") return <Progress text="Opening PR…" />;
  if (card === "reading") return <Progress text="Checking what to push…" />;
  if (card === "retry") return (
    <Card failure head="Couldn’t check what to push">
      <Button tactile="solid" onClick={() => task.openPullRequest()}>Try again</Button>
      <Button tactile="ghost" onClick={() => task.closePullRequest()}>Close</Button>
    </Card>
  );
  if ("working" in card) return <PushJob task={task} job={card} />;
  if (card.remote === null) {
    return (
      <Card failure head={<span class="card-who">No remote to push to</span>}
        text="This repository has no remote, so Bremen can't push the branch or open a PR.">
        <Button tactile="ghost" class="card-tertiary" onClick={() => task.closePullRequest()}>Close</Button>
      </Card>
    );
  }
  return <PushAsk task={task} plan={card} remote={card.remote} />;
}

// The new commit has no ID yet. HEAD names it after the listed files are committed.
function gitArg(value: string): string {
  return /^[\w./:-]+$/.test(value) ? value : "'" + value.replaceAll("'", "'\\''") + "'";
}

// Product decision: the push is asked like a role's push (E11): where the
// commits go and how many, Git's command, Allow push and Keep local. Files
// Bremen commits first are one line that opens to their paths.
function PushAsk({ task, plan, remote }: { task: TaskView; plan: PullRequestPlan; remote: string }) {
  const canAct = useCanAct(task);
  const title = useStore(task.app.store, (s) => {
    const row = task.app.taskRow(task.id, s);
    return row ? commitTitle(row) : "";
  });
  const commits = plan.commits.length + (plan.uncommitted.length > 0 ? 1 : 0);
  const allow = () => { if (canAct) task.allowPush(title); };
  useFocusedKey((event) => {
    const target = event.target as HTMLElement | null;
    if (event.key !== "Enter" || event.defaultPrevented || modal.state.card !== null || composingKey(event)
      || event.metaKey || target?.closest("input, textarea, button")) return;
    event.preventDefault();
    allow();
  });
  return (
    <Card head={<><Glyph kind="branch" size={12} /><span class="card-who">Push to {remote} and open a PR</span></>}
      text={`Pushes ${counted(commits, "commit")} and opens a PR into ${plan.base}.`}
      block={`git push --porcelain ${gitArg(remote)} ${gitArg(`${plan.uncommitted.length ? "HEAD" : plan.head}:refs/heads/${plan.branch}`)}`}
      extra={<UncommittedFiles paths={plan.uncommitted} title={title} />}>
      <Button tactile="solid" class="card-primary" disabled={!canAct} why={task.whyNot()} tip="Allow push ↩" onClick={allow}>
        <span>Allow push</span>
        <Icon name="return" size={10} />
      </Button>
      <Button tactile="ghost" class="card-tertiary" onClick={() => task.closePullRequest()}>Keep local</Button>
    </Card>
  );
}

// Product decision: each stop names what happened in the head and what to do
// in the row: a command to copy for gh, Try again once that is done, or Ask
// <role> for what the role can fix in the branch. A refused push sends the
// role Git's lines.
const STOP: Record<PullRequestStop, { head: (job: PullRequestJob) => string; text: string; failure: boolean }> = {
  no_remote: { head: () => "No remote to push to", text: "This repository has no remote, so Bremen can't push the branch or open a PR.", failure: true },
  destination_changed: { head: () => "Push destination needs review", text: "Bremen couldn’t confirm the destination. Nothing was pushed. Check the remote and try again.", failure: true },
  push_rejected: { head: (j) => `${j.remote ?? "The remote"} refused the push`, text: "The remote has commits this branch doesn't, or a rule on it refused the push.", failure: true },
  push_failed: { head: () => "Push failed", text: "", failure: true },
  gh_missing: { head: (j) => `Pushed ${j.branch} to ${j.remote ?? "the remote"}`, text: "GitHub CLI isn't installed, so Bremen can't open the PR. Install it, sign in, then choose Try again.", failure: false },
  gh_signed_out: { head: (j) => `Pushed ${j.branch} to ${j.remote ?? "the remote"}`, text: "GitHub CLI isn't signed in, so Bremen can't open the PR. Sign in, then choose Try again.", failure: false },
  create_failed: { head: () => "Pushed, but the PR didn't open", text: "GitHub CLI couldn't open or read the PR.", failure: true },
};
const COMMAND: Partial<Record<PullRequestStop, string>> = {
  gh_missing: "brew install gh && gh auth login",
  gh_signed_out: "gh auth login",
};

function Progress({ text }: { text: string }) {
  return <Card head={<><Spinner size={10} color="var(--quiet)" /><span class="card-who">{text}</span></>}>{null}</Card>;
}

function PushJob({ task, job }: { task: TaskView; job: PullRequestJob }) {
  const canAct = useCanAct(task);
  const role = useStore(task.app.store, (s) => task.app.aloneRole(task.id, s)?.name ?? "the role");
  if (job.working || job.stop === null) return <Progress text={`Pushing ${job.branch} to ${job.remote}…`} />;
  const stop = STOP[job.stop];
  const command = COMMAND[job.stop];
  const ask = job.stop === "push_rejected" || job.stop === "push_failed";
  const close = <Button tactile="ghost" class="card-tertiary" onClick={() => task.closePullRequest()}>Close</Button>;
  return (
    <Card failure={stop.failure} head={<span class="card-who">{stop.head(job)}</span>} text={stop.text || undefined}
      block={job.text ?? undefined}>
      {command ? (
        <CopyButton text={() => command} tip="Copy command" label={`Copy ${command}`} class="command-copy"><code>{command}</code></CopyButton>
      ) : null}
      {ask ? (
        <Button tactile="solid" class="card-primary" disabled={!canAct} why={task.whyNot()}
          onClick={() => task.askAboutPush(pushQuestion(job, stop.head(job), stop.text))}>Ask {role}</Button>
      ) : (
        <Button tactile={command ? "ghost" : "solid"} class={command ? "card-secondary" : "card-primary"} disabled={!canAct} why={task.whyNot()}
          onClick={() => task.openPullRequest()}>Try again</Button>
      )}
      {close}
    </Card>
  );
}

// The fixed message Ask <role> sends: what stopped the push, Git's lines, and
// that the user opens the PR again after the role's turn.
export function pushQuestion(job: PullRequestJob, head: string, text: string): string {
  const lines = job.text ? `\n\n${job.text}` : "";
  return `${text ? `${head}: ${text}` : head}${lines}\n\nGet ${job.branch} ready to push to ${job.remote ?? "the remote"}, commit it, and end your turn. Then I'll open the PR again.`;
}

// Files Bremen commits first: one line that opens to their paths.
export function UncommittedFiles({ paths, title }: { paths: readonly string[]; title: string }) {
  const [open, setOpen] = useState(false);
  if (paths.length === 0) return null;
  return (
    <div class="push-files">
      <button type="button" class="push-files-head" aria-expanded={open} onClick={() => setOpen(!open)}>
        <span>{counted(paths.length, "file")} not committed · Bremen commits them as “{title}”</span>
        <Chevron open={open} />
      </button>
      {open ? (
        <div class="push-files-list selectable">
          {paths.map((path) => <div key={path} class="push-file">{path}</div>)}
        </div>
      ) : null}
    </div>
  );
}

// The decision card's frame: head, text, extra lines, a copyable block, actions.
export function Card({ failure = false, head, text, block, extra, children }: {
  failure?: boolean; head: preact.ComponentChildren; text?: string; block?: string;
  extra?: preact.ComponentChildren; children: preact.ComponentChildren;
}) {
  return (
    <div class={`decision-card push-card${failure ? " failure" : ""}`} role="group">
      <div class="card-head">
        {failure ? <ProblemMark /> : <span class="card-dot" />}
        {head}
      </div>
      {text ? <div class="card-text">{text}</div> : null}
      {extra}
      {block ? (
        <Copyable text={block}>
          <div class="sheet-block card-block selectable"><span class="clamp-6">{block}</span></div>
        </Copyable>
      ) : null}
      {children ? <div class="card-actions">{children}</div> : null}
    </div>
  );
}
