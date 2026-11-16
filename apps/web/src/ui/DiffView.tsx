// A unified diff, one column: the line's number in the new file, blank on a
// removed line, and its text on the added or removed tint. The first hunk
// starts the list; a later one marks the lines skipped with its context, or ⋯. A removed line and the added line that
// replaces it show the words that differ on a stronger tint. With `review`, a
// press on a line's number (a + while the pointer or focus is on the line)
// starts a comment on that line, and a Shift-press extends it to a range.
import { Fragment } from "preact";
import { memo } from "preact/compat";
import { useEffect, useMemo, useRef, useState } from "preact/hooks";
import { diffLines, wordRuns, type DiffLine } from "../app/diff";
import { addComment, editComment, lineRange, removeComments, reviews, type ReviewBasis, type ReviewComment } from "../app/review";
import { useStore } from "../app/store";
import { sendsOnReturn } from "./sendsOnReturn";

export interface DiffReview {
  readonly task: number;
  readonly path: string;
  readonly basis: ReviewBasis;
}

// The same row in another read of the patch: its kind, numbers and text.
const sameLine = (a: DiffLine, b: DiffLine) => a.kind === b.kind && a.old === b.old && a.new === b.new && a.text === b.text;
const sameBasis = (a: ReviewBasis, b: ReviewBasis) => a.kind === "call"
  ? b.kind === "call" && a.attempt === b.attempt && a.start === b.start && a.end === b.end
  : b.kind === "task" && a.baseline === b.baseline && a.baseBranch === b.baseBranch;

export const DiffView = memo(function DiffView({ patch, review, line }: { patch: string; review?: DiffReview; line?: number }) {
  const lines = useMemo(() => diffLines(patch), [patch]);
  const words = useMemo(() => wordRuns(lines), [lines]);
  const first = lines[0]?.id ?? 0;
  const all = useStore(reviews, (s) => s.comments);
  // This file's comments by the index of the row they end on; one whose rows
  // left the diff goes first.
  const { placed, loose } = useMemo(() => {
    const placed = new Map<number, ReviewComment[]>();
    const loose: ReviewComment[] = [];
    if (!review) return { placed, loose };
    for (const comment of all) {
      if (comment.task !== review.task || comment.path !== review.path || !sameBasis(comment.basis, review.basis)) continue;
      const last = comment.lines[comment.lines.length - 1];
      const index = last ? lines.findIndex((l) => sameLine(l, last)) : -1;
      if (index < 0) loose.push(comment);
      else placed.set(index, [...(placed.get(index) ?? []), comment]);
    }
    return { placed, loose };
  }, [all, review, lines]);
  // The comment being written: the rows chosen, by index into `lines`.
  const [range, setRange] = useState<{ from: number; to: number } | null>(null);
  const [editing, setEditing] = useState<string | null>(null);
  const picked = range ? lines.slice(range.from, range.to + 1).filter((l) => l.kind !== "hunk") : [];
  const target = useRef<HTMLDivElement>(null);
  useEffect(() => target.current?.scrollIntoView({ block: "center" }), [line, patch]);
  const press = (index: number, extend: boolean) => {
    setEditing(null);
    setRange(extend && range ? { from: Math.min(range.from, index), to: Math.max(range.from, index) } : { from: index, to: index });
  };
  const chosen = (index: number) => range !== null && index >= range.from && index <= range.to;
  const card = (comment: ReviewComment) => editing === comment.id
    ? <CommentEditor key={comment.id} initial={comment.text} lines={comment.lines} cancel={() => setEditing(null)}
        save={(text) => { editComment(comment.id, text); setEditing(null); }} />
    : <CommentCard key={comment.id} comment={comment} edit={() => { setRange(null); setEditing(comment.id); }} />;
  return (
    <div class={`diff selectable${review ? " reviewable" : ""}`}>
      {loose.map(card)}
      {lines.map((row, index) => {
        if (row.kind === "hunk") {
          if (row.id <= first + 3 && row.text === "") return null;
          return <div key={row.id} class="diff-hunk">{row.text === "" ? "⋯" : row.text}</div>;
        }
        const runs = words.get(row.id);
        const number = row.new ?? row.old;
        const removed = row.kind === "removed";
        const here = line !== undefined && number === line && (row.new !== null || row.kind === "removed");
        return (
          <Fragment key={row.id}>
            <div class={`diff-line ${row.kind}${chosen(index) ? " chosen" : ""}`} ref={here ? target : undefined}>
              {review ? (
                <button type="button" class="diff-number" aria-label={`Comment on ${removed ? "removed " : ""}line ${number}`}
                  onClick={(event) => press(index, event.shiftKey)}>
                  <span class="diff-digits">{removed ? "" : number}</span><span class="diff-plus" aria-hidden="true">+</span>
                </button>
              ) : <span class="diff-number">{removed ? "" : number}</span>}
              <span class="diff-text" style={hang(row.text)}>{runs ? runs.map((run, at) => run.changed
                ? <mark key={at} class="diff-word">{run.text}</mark> : run.text) : row.text || " "}</span>
            </div>
            {placed.get(index)?.map(card)}
            {review && range && range.to === index ? (
              <CommentEditor lines={picked} cancel={() => setRange(null)}
                save={(text) => { addComment({ ...review, lines: picked, text }); setRange(null); }} />
            ) : null}
          </Fragment>
        );
      })}
    </div>
  );
});

// A wrapped line's later rows start past the line's own indent and 2 more
// columns, so they read as its continuation, not a line of their own.
// Product decision: the indent counts up to 24 columns, a tab as 8.
function hang(text: string) {
  const lead = /^[ \t]*/.exec(text)![0];
  const columns = Math.min(24, lead.length + 7 * (lead.split("\t").length - 1));
  return { "--hang": `${columns + 2}ch` };
}

function CommentCard({ comment, edit }: { comment: ReviewComment; edit: () => void }) {
  return (
    <div class="diff-comment">
      <div class="diff-comment-head">
        <span>{lineRange(comment.lines)}</span>
        <span class="spacer" />
        <button type="button" class="diff-comment-action" onClick={edit}>Edit</button>
        <button type="button" class="diff-comment-action" onClick={() => removeComments([comment.id])}>Delete</button>
      </div>
      <div class="diff-comment-text">{comment.text}</div>
    </div>
  );
}

// Return adds the comment, Shift-Return starts a new line and Escape cancels.
function CommentEditor({ initial = "", lines, save, cancel }: {
  initial?: string; lines: readonly DiffLine[]; save: (text: string) => void; cancel: () => void;
}) {
  const [text, setText] = useState(initial);
  const field = useRef<HTMLTextAreaElement>(null);
  const ready = text.trim() !== "";
  // Reads the field itself: a Hangul syllable committed by Return is not in `text` yet.
  const submit = () => {
    const value = field.current?.value.trim() ?? "";
    if (value) save(value);
  };
  const latest = useRef(submit);
  latest.current = submit;
  useEffect(() => {
    const element = field.current;
    if (!element) return;
    element.focus();
    return sendsOnReturn(element, () => latest.current());
  }, []);
  return (
    <div class="diff-comment editing">
      <div class="diff-comment-head"><span>{lineRange(lines)}</span></div>
      <textarea ref={field} class="text-field diff-comment-field" rows={2} value={text} placeholder="Comment for the Lead"
        onInput={(event) => setText(event.currentTarget.value)}
        onKeyDown={(event) => { if (event.key === "Escape") { event.preventDefault(); cancel(); } }} />
      <div class="dialog-buttons">
        <button type="button" class="dialog-button secondary" onClick={cancel}>Cancel</button>
        <button type="button" class="dialog-button primary" disabled={!ready} onClick={submit}>{initial ? "Save" : "Add Comment"}</button>
      </div>
    </div>
  );
}
