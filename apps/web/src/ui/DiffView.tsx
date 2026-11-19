// A unified diff, one column: the line's number in the new file, blank on a
// removed line, and its text on the added or removed tint. The first hunk
// starts the list; a later one marks the lines skipped with its context, or ⋯. A removed line and the added line that
// replaces it show the words that differ on a stronger tint. With `review`, a
// press on a line's number (a + while the pointer or focus is on the line)
// starts a comment on that line, and a Shift-press extends it to a range.
import { Fragment, type JSX } from "preact";
import { memo } from "preact/compat";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { chunkHeight, diffLines, hangColumns, wordRuns, type DiffLine, type DiffMetrics } from "../app/diff";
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
  // The row a path:line link names.
  const here = useMemo(() => (line === undefined ? -1
    : lines.findIndex((row) => row.kind !== "hunk" && (row.new ?? row.old) === line && (row.new !== null || row.kind === "removed"))), [lines, line]);
  // What the chunks do, the same object every render, so a chunk redraws only
  // when its own lines, choice or comments change.
  const act = useRef({ press: (_index: number, _extend: boolean) => {}, card: (_comment: ReviewComment) => null as JSX.Element | null, editor: () => null as JSX.Element | null });
  act.current.press = (index, extend) => {
    setEditing(null);
    setRange(extend && range ? { from: Math.min(range.from, index), to: Math.max(range.from, index) } : { from: index, to: index });
  };
  act.current.card = (comment) => editing === comment.id
    ? <CommentEditor key={comment.id} initial={comment.text} lines={comment.lines} cancel={() => setEditing(null)}
        save={(text) => { editComment(comment.id, text); setEditing(null); }} />
    : <CommentCard key={comment.id} comment={comment} edit={() => { setRange(null); setEditing(comment.id); }} />;
  act.current.editor = () => (review ? (
    <CommentEditor lines={picked} cancel={() => setRange(null)}
      save={(text) => { addComment({ ...review, lines: picked, text }); setRange(null); }} />
  ) : null);
  // Lines go in chunks the browser lays out only near the view, so a large
  // patch shows its first screen without laying out every line.
  const chunks = useMemo(() => {
    const out: { from: number; rows: DiffLine[] }[] = [];
    for (let from = 0; from < lines.length; from += CHUNK) out.push({ from, rows: lines.slice(from, from + CHUNK) });
    return out;
  }, [lines]);
  // Each chunk stands at the height its lines take when they wrap at this
  // width until it is laid out: WebKit keeps no scroll anchor, so a chunk
  // that grows on layout would push the line being read. Set on the chunks
  // directly, so a new width redraws no line.
  const root = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const element = root.current;
    if (!element) return;
    let width = -1;
    const estimate = () => {
      if (element.clientWidth === width) return;
      width = element.clientWidth;
      const metrics = metricsOf(element);
      element.querySelectorAll<HTMLElement>(":scope > .diff-chunk").forEach((chunk, index) => {
        const rows = chunks[index]?.rows;
        // The property itself, not a variable: a variable is inherited, so
        // setting it restyles every line in the chunk.
        if (rows) chunk.style.containIntrinsicBlockSize = `auto ${chunkHeight(rows, metrics)}px`;
      });
    };
    estimate();
    // Only a new width changes the estimates; chunks laying out change the height.
    const observer = new ResizeObserver(estimate);
    observer.observe(element);
    return () => observer.disconnect();
  }, [chunks]);
  return (
    <div ref={root} class={`diff selectable${review ? " reviewable" : ""}`}>
      {loose.map((comment) => act.current.card(comment))}
      {chunks.map(({ from, rows }) => {
        const to = from + rows.length - 1;
        const inside = (index: number) => index >= from && index <= to;
        const comments = new Map([...placed].filter(([index]) => inside(index)));
        const writing = editing !== null && [...comments.values()].some((list) => list.some((c) => c.id === editing));
        return (
          <DiffChunk key={from} rows={rows} from={from} words={words} first={first} review={review !== undefined}
            chosen={range && range.from <= to && range.to >= from ? `${Math.max(range.from, from)}-${Math.min(range.to, to)}` : null}
            ends={range && inside(range.to) ? range.to : null} comments={comments.size > 0 ? comments : NO_COMMENTS}
            commentKey={comments.size > 0 ? [...comments.values()].flat().map((c) => `${c.id}:${c.text}`).join() + (writing ? editing : "") : ""}
            here={inside(here) ? here : null} target={target} act={act.current} />
        );
      })}
    </div>
  );
});

const NO_COMMENTS: ReadonlyMap<number, ReviewComment[]> = new Map();
type ChunkActions = { press: (index: number, extend: boolean) => void; card: (comment: ReviewComment) => JSX.Element | null; editor: () => JSX.Element | null };

// One chunk of a diff's lines. `chosen` is the part of the chosen rows in this
// chunk ("from-to"), `ends` the chosen row the comment editor follows, and
// `commentKey` names its comments, so an unchanged chunk skips its redraw.
const DiffChunk = memo(function DiffChunk({ rows, from, words, first, review, chosen, ends, comments, here, target, act }: {
  rows: readonly DiffLine[]; from: number; words: ReturnType<typeof wordRuns>; first: number; review: boolean; chosen: string | null;
  ends: number | null; comments: ReadonlyMap<number, ReviewComment[]>; commentKey: string; here: number | null;
  target: { current: HTMLDivElement | null }; act: ChunkActions;
}) {
  const [low, high] = chosen ? chosen.split("-").map(Number) as [number, number] : [-1, -2];
  return (
    <div class="diff-chunk">
      {rows.map((row, offset) => {
        const index = from + offset;
        if (row.kind === "hunk") {
          if (row.id <= first + 3 && row.text === "") return null;
          return <div key={row.id} class="diff-hunk">{row.text === "" ? "⋯" : row.text}</div>;
        }
        const runs = words.get(row.id);
        const number = row.new ?? row.old;
        const removed = row.kind === "removed";
        return (
          <Fragment key={row.id}>
            <div class={`diff-line ${row.kind}${index >= low && index <= high ? " chosen" : ""}`} ref={index === here ? target : undefined}>
              {review ? (
                <button type="button" class="diff-number" aria-label={`Comment on ${removed ? "removed " : ""}line ${number}`}
                  onClick={(event) => act.press(index, event.shiftKey)}>
                  <span class="diff-digits">{removed ? "" : number}</span><span class="diff-plus" aria-hidden="true">+</span>
                </button>
              ) : <span class="diff-number">{removed ? "" : number}</span>}
              <span class="diff-text" style={hang(row.text)}>{runs ? runs.map((run, at) => run.changed
                ? <mark key={at} class="diff-word">{run.text}</mark> : run.text) : row.text || " "}</span>
            </div>
            {comments.get(index)?.map(act.card)}
            {ends === index ? act.editor() : null}
          </Fragment>
        );
      })}
    </div>
  );
// The comments map is new each render; its key says whether they changed.
}, (a, b) => a.rows === b.rows && a.from === b.from && a.words === b.words && a.first === b.first && a.review === b.review
  && a.chosen === b.chosen && a.ends === b.ends && a.commentKey === b.commentKey && a.here === b.here);

// The diff's measures at its width, read from unseen sample lines drawn with
// its own styles. The line numbers, sign and gaps take 56px, the line's end 16px.
function metricsOf(diff: HTMLElement): DiffMetrics {
  const sample = document.createElement("div");
  sample.style.cssText = "position:absolute;visibility:hidden;width:100%";
  sample.innerHTML = '<div class="diff-line added"><span class="diff-text">0</span></div><div class="diff-hunk">0</div><span>0000000000</span>';
  diff.append(sample);
  const [line, hunk, characters] = sample.children as unknown as [HTMLElement, HTMLElement, HTMLElement];
  const text = line.firstElementChild as HTMLElement;
  const style = getComputedStyle(text);
  const row = parseFloat(style.lineHeight) || text.getBoundingClientRect().height;
  const width = characters.getBoundingClientRect().width / 10;
  const wraps = !diff.closest(".preview-patch") && style.whiteSpace !== "pre";
  const metrics = {
    columns: wraps && width > 0 ? Math.max(8, Math.floor((diff.clientWidth - 72) / width)) : Infinity,
    row, padding: line.getBoundingClientRect().height - row, hunk: hunk.getBoundingClientRect().height,
  };
  sample.remove();
  return metrics;
}

// Product decision: a chunk holds 100 lines.
const CHUNK = 100;

// A wrapped line's later rows start past its indent (app/diff.ts hangColumns).
function hang(text: string) {
  return { "--hang": `${hangColumns(text)}ch` };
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
