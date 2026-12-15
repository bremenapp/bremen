// The panel's Plan tab: the Lead's own plan, its goal as the title with its
// version, its to-dos numbered with the role each went to, what the last
// version changed, then its decisions. The user answers a
// to-do or a decision with a comment under it, which waits there until the bar
// under the panel sends it.
import { Fragment } from "preact";
import { useEffect, useMemo, useState } from "preact/hooks";
import {
  addPlanComment, decisionTarget, editComment, looseLabel, loosePlanComments, removeComments, reviews, samePlanItem,
  todoTarget, type PlanTarget,
} from "../../app/review";
import { useStore } from "../../app/store";
import type { TaskView } from "../../app/taskView";
import { CommentCard, CommentEditor } from "../../ui/Comments";
import { RoleTile } from "../../ui/RoleTile";
import { Button, Copyable, CopyButton, Icon, Spinner } from "../../ui/common";
import { dayTime } from "../../app/format";

const CHANGE_MARK = { added: "+", changed: "~", removed: "−" } as const;

export function PlanPanel({ view }: { view: TaskView }) {
  const plan = useStore(view.store, (s) => s.taskPlan);
  const request = useStore(view.app.store, (s) => view.app.taskRow(view.id, s)?.request ?? "");
  useEffect(() => view.watchPlan(), [view]);
  const goal = plan?.goal ? plan.goal : request;
  // Product decision (E65): who saved the plan, its version and when, at the
  // goal's right; the Lead's notes on its last change under the to-dos.
  const version = plan?.version ?? 0;
  const changes = plan?.changes ?? [];
  const saved = plan?.saved_ms != null && version > 0 ? `Saved by Lead · v${version} · ${dayTime(plan.saved_ms)}` : null;
  const todos = useMemo(() => (plan?.items ?? []).map(todoTarget), [plan]);
  const decisions = useMemo(() => (plan?.decisions ?? []).map(decisionTarget), [plan]);
  const all = useStore(reviews, (r) => r.plan);
  const mine = useMemo(() => all.filter((c) => c.task === view.id), [all, view.id]);
  // The row a new comment is being written under, or the comment being edited.
  const [writing, setWriting] = useState<PlanTarget | null>(null);
  const [editing, setEditing] = useState<string | null>(null);
  const card = (comment: (typeof mine)[number], label: string) => editing === comment.id
    ? <CommentEditor key={comment.id} initial={comment.text} cancel={() => setEditing(null)}
        save={(text) => { editComment(comment.id, text); setEditing(null); }} />
    : <CommentCard key={comment.id} label={label} text={comment.text}
        edit={() => { setWriting(null); setEditing(comment.id); }} remove={() => removeComments([comment.id])} />;
  // `notes`: whether the row carries its comments. A decision has only its
  // text, so the first of two that read the same carries them for both.
  // `n`: a to-do's number in the plan.
  const row = (target: PlanTarget, key: string, n: number | null, notes = true) => (
    <Fragment key={key}>
      <div class={`plan-item copy-host${target.state === "in progress" ? " running" : ""}`}>
        {n !== null ? (
          <span class="plan-n">{target.state === "done" ? <Icon name="checkmark" size={9} /> : n}</span>
        ) : null}
        <span class={`plan-text${target.state === "done" ? " done" : ""}`}>{target.text}</span>
        {target.role ? <span class="plan-role" data-tip={target.role.name}><RoleTile symbol={target.role.symbol} size={14} bare /></span> : null}
        {target.state === "in progress" ? <Spinner size={11} /> : null}
        <Button tactile="ghost" class="copy-button reveal corner plan-comment-button" tip="Comment for the Lead"
          aria-label={`Comment on ${target.kind === "todo" ? "to-do" : "decision"}: ${target.text}`}
          onClick={() => { setEditing(null); setWriting(target); }}>
          <Icon name="plus" size={12} />
        </Button>
        <CopyButton text={() => target.text} reveal corner />
      </div>
      {notes ? mine.filter((c) => samePlanItem(c.item, target)).map((c) => card(c, "Your comment")) : null}
      {notes && writing && samePlanItem(writing, target) ? (
        <CommentEditor cancel={() => setWriting(null)}
          save={(text) => { addPlanComment({ task: view.id, item: target, text }); setWriting(null); }} />
      ) : null}
    </Fragment>
  );
  return (
    <div class="panel-scroll plan selectable">
      {/* A comment whose row the Lead has since taken out of the plan names the row it was on. */}
      {loosePlanComments([...todos, ...decisions], mine).map((c) => card(c, looseLabel(c.item, plan !== null)))}
      <div class="plan-head">
        <Copyable class="plan-goal" text={goal} />
        {saved ? <span class="plan-saved">{saved}</span> : null}
      </div>
      {todos.map((target, index) => row(target, target.id!, index + 1))}
      {changes.length > 0 && version > 1 ? (
        <div class="plan-changes">
          <div class="panel-label">Changed since v{version - 1}</div>
          {changes.map((change, index) => (
            <div key={index} class="plan-change"><span class="plan-change-mark">{CHANGE_MARK[change.kind]}</span>{change.text}</div>
          ))}
        </div>
      ) : null}
      {decisions.length > 0 ? <div class="panel-label">Decisions</div> : null}
      {decisions.map((target, index) => {
        // Keyed by its text and which of that text it is, so a comment being
        // written stays with its decision when the plan is saved again.
        const nth = decisions.slice(0, index).filter((other) => samePlanItem(other, target)).length;
        return row(target, `${nth}:${target.text}`, null, nth === 0);
      })}
    </div>
  );
}
