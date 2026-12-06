// Merge into main (E33), in place of the message box when a finished task's
// repository has no remote and its branch has work the starting branch lacks:
// Merge into <base>, Keep the branch, Open in editor. A merge that stopped
// names why on the same card, with Ask Lead (or the role working alone) for
// what the branch needs and Try again for what the user fixes.
import { commitTitle } from "../app/text";
import type { TaskView } from "../app/taskView";
import { useStore } from "../app/store";
import { native } from "../native/host";
import type { MergeOutcome, MergePlan } from "../native/types";
import { Button, Glyph, Icon } from "../ui/common";
import { modal } from "../ui/Modal";
import { composingKey } from "../ui/sendsOnReturn";
import { Card, UncommittedFiles } from "./PushCard";
import { useCanAct, useFocusedKey } from "./paneHooks";

// Whether the card asks now: a finished, stopped task whose branch has work
// to merge, no remote to open a PR on, and no Keep the branch at this commit.
export function useMergeAsks(task: TaskView): boolean {
  const done = useStore(task.app.store, (s) => task.app.taskRow(task.id, s)?.status?.kind === "done");
  return useStore(task.store, (s) => done && s.control?.running === false && s.merge !== null
    && s.merge.plan.remote === null && !s.merge.plan.kept);
}

export function MergeCard({ task }: { task: TaskView }) {
  const card = useStore(task.store, (s) => s.merge);
  const canAct = useCanAct(task);
  const title = useStore(task.app.store, (s) => {
    const row = task.app.taskRow(task.id, s);
    return row ? commitTitle(row) : "";
  });
  const asked = useStore(task.app.store, (s) => task.app.aloneRole(task.id, s)?.name ?? "Lead");
  const path = useStore(task.store, (s) => s.workspace?.path ?? null);
  const blocked = card !== null && card.stop === null && card.plan.moved_on && card.plan.pushed;
  const merge = () => { if (canAct && card && card.stop === null && !blocked) task.mergeIntoMain(title); };
  useFocusedKey((event) => {
    const target = event.target as HTMLElement | null;
    if (event.key !== "Enter" || event.defaultPrevented || modal.state.card !== null || composingKey(event)
      || event.metaKey || target?.closest("input, textarea, button")) return;
    event.preventDefault();
    merge();
  });
  if (!card) return null;
  const { plan, stop } = card;
  const keep = <Button tactile="ghost" class="card-secondary" disabled={!canAct} why={task.whyNot()} onClick={() => task.keepBranch()}>Keep the branch</Button>;
  const editor = path ? (
    <span class="card-quiet">
      <Button tactile="ghost" class="card-tertiary" onClick={() => void native.openPath(path, "editor")}>Open in editor</Button>
    </span>
  ) : null;
  const ask = (label: string, text: string) => (
    <Button tactile="solid" class="card-primary" disabled={!canAct} why={task.whyNot()} onClick={() => task.askAboutMerge(text)}>{label}</Button>
  );
  if (blocked || stop?.stop === "moved_on") {
    return (
      <Card failure head={<span class="card-who">{plan.base} moved on</span>}
        text={`${plan.branch} is on a remote, so Bremen won't rebase it. Ask ${asked} to bring ${plan.base}'s changes into it.`}>
        {ask(`Ask ${asked}`, mergeQuestion(plan, "moved_on", []))}
        {keep}
        {editor}
      </Card>
    );
  }
  if (stop !== null && stop.stop !== null) return <MergeStopped task={task} plan={plan} stop={stop} asked={asked} keep={keep} editor={editor} ask={ask} />;
  const rebase = plan.moved_on ? ` Bremen first rebases the branch onto ${plan.base}, which moved on.` : "";
  return (
    <Card head={<><Glyph kind="branch" size={12} /><span class="card-who">Bring it into {plan.base}?</span><span class="spacer" /><span class="card-meta">no remote, so no PR</span></>}
      text={`Merging fast-forwards your local ${plan.base} and removes the task's worktree.${rebase} Keeping it leaves the branch for you to push or open later.`}
      extra={<UncommittedFiles paths={plan.uncommitted} title={title} />}>
      <Button tactile="solid" class="card-primary" disabled={!canAct} why={task.whyNot()} tip={`Merge into ${plan.base}, ↩`} onClick={merge}>
        <span>Merge into {plan.base}</span>
        <Icon name="return" size={10} />
      </Button>
      {keep}
      {editor}
    </Card>
  );
}

// Product decision: a conflict names its files in one line and asks the Lead
// (or the role) to resolve it; local changes in the starting branch name the
// files the user commits or stashes before Try again.
function MergeStopped({ task, plan, stop, asked, keep, editor, ask }: {
  task: TaskView; plan: MergePlan; stop: MergeOutcome; asked: string;
  keep: preact.ComponentChildren; editor: preact.ComponentChildren;
  ask: (label: string, text: string) => preact.ComponentChildren;
}) {
  const canAct = useCanAct(task);
  const title = useStore(task.app.store, (s) => {
    const row = task.app.taskRow(task.id, s);
    return row ? commitTitle(row) : "";
  });
  const files = stop.files.join(", ");
  const again = <Button tactile="solid" class="card-primary" disabled={!canAct} why={task.whyNot()} onClick={() => task.mergeIntoMain(title)}>Try again</Button>;
  switch (stop.stop) {
    case "conflict":
      return (
        <Card failure head={<span class="card-who">Rebasing onto {plan.base} conflicts</span>} text={files}>
          {ask(`Ask ${asked} to resolve`, mergeQuestion(plan, "conflict", stop.files))}
          {keep}
          {editor}
        </Card>
      );
    case "local_changes":
      return (
        <Card failure head={<span class="card-who">Your {plan.base} has uncommitted changes</span>}
          text={`Commit or stash them, then choose Try again: ${files}`}>
          {again}
          {keep}
        </Card>
      );
    default:
      return (
        <Card failure head={<span class="card-who">Merge failed</span>} block={stop.text ?? undefined}>
          {again}
          {keep}
        </Card>
      );
  }
}

// The fixed message Ask sends: why the merge stopped and that the user merges
// again after the turn.
export function mergeQuestion(plan: MergePlan, stop: "moved_on" | "conflict", files: readonly string[]): string {
  const why = stop === "conflict"
    ? `Rebasing ${plan.branch} onto ${plan.base} conflicts in ${files.join(", ")}.`
    : `${plan.base} moved on since ${plan.branch} started, and ${plan.branch} is on a remote, so Bremen won't rebase it.`;
  const fix = stop === "conflict" ? `rebase ${plan.branch} onto ${plan.base}, resolve the conflicts` : `bring ${plan.base}'s changes into ${plan.branch}`;
  return `${why}\n\nPlease ${fix}, commit, and end your turn. Then I'll merge it into ${plan.base} again.`;
}
