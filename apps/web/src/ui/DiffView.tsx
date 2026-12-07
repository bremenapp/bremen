// A unified diff, one column: the line's number in the new file, blank on a
// removed line, and its text on the added or removed tint. The first hunk
// starts the list; a later one marks the lines skipped with its context, or ⋯. A removed line and the added line that
// replaces it show the words that differ on a stronger tint. With `review`, a
// press on a line's number (a + while the pointer or focus is on the line)
// starts a comment on that line, and a Shift-press extends it to a range.
// A role call's diff names the role on each hunk. The task's diff names, on a
// hunk, the role whose calls wrote all its added lines, and in the comment box
// the role that wrote the chosen added lines.
import { Fragment, type JSX } from "preact";
import { memo } from "preact/compat";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { chunkHeight, diffLines, hangColumns, wordRuns, type DiffLine, type DiffMetrics } from "../app/diff";
import { addComment, editComment, lineRange, removeComments, reviews, type ReviewBasis, type ReviewComment } from "../app/review";
import { useStore } from "../app/store";
import type { RoleSymbol } from "../native/types";
import { CommentCard, CommentEditor } from "./Comments";
import { RoleTile } from "./RoleTile";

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

export interface LineRole { readonly name: string; readonly symbol: RoleSymbol }

// `by`: the role whose call this diff is; its hunks and the comment box name it.
// `owners`: in the task's diff, the role that wrote each new-file line a role
// call wrote, by line number.
export const DiffView = memo(function DiffView({ patch, review, line, by, owners }: {
  patch: string; review?: DiffReview; line?: number; by?: LineRole; owners?: ReadonlyMap<number, LineRole>;
}) {
  const lines = useMemo(() => diffLines(patch), [patch]);
  const hunkBy = useMemo(() => (owners ? hunkOwners(lines, owners) : NO_HUNK_OWNERS), [lines, owners]);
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
    ? <CommentEditor key={comment.id} initial={comment.text} cancel={() => setEditing(null)}
        save={(text) => { editComment(comment.id, text); setEditing(null); }} />
    : <CommentCard key={comment.id} label={lineRange(comment.lines)} text={comment.text}
        edit={() => { setRange(null); setEditing(comment.id); }} remove={() => removeComments([comment.id])} />;
  act.current.editor = () => (review ? (
    <CommentEditor info={by ? wroteBy(by, picked) : owners ? wroteByOwner(owners, picked) : undefined} cancel={() => setRange(null)}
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
          <DiffChunk key={from} rows={rows} from={from} words={words} first={first} review={review !== undefined} by={by} hunkBy={hunkBy}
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
const DiffChunk = memo(function DiffChunk({ rows, from, words, first, review, chosen, ends, comments, here, target, act, by, hunkBy }: {
  rows: readonly DiffLine[]; from: number; words: ReturnType<typeof wordRuns>; first: number; review: boolean; chosen: string | null;
  by: LineRole | undefined; hunkBy: ReadonlyMap<number, LineRole>;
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
          const who = by ?? hunkBy.get(row.id);
          return (
            <div key={row.id} class="diff-hunk">
              <span class="diff-hunk-text">{row.text === "" ? "⋯" : row.text}</span>
              {who ? <span class="diff-hunk-by"><RoleTile symbol={who.symbol} size={12} bare />{who.name}</span> : null}
            </div>
          );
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
}, (a, b) => a.rows === b.rows && a.from === b.from && a.words === b.words && a.first === b.first && a.review === b.review && a.by?.name === b.by?.name && a.hunkBy === b.hunkBy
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

const NO_HUNK_OWNERS: ReadonlyMap<number, LineRole> = new Map();

// Each hunk whose added lines one role wrote, by the hunk row's id, to that role.
function hunkOwners(lines: readonly DiffLine[], owners: ReadonlyMap<number, LineRole>): ReadonlyMap<number, LineRole> {
  const out = new Map<number, LineRole>();
  let hunk: number | null = null;
  let who: LineRole | null | undefined;
  const close = () => { if (hunk !== null && who) out.set(hunk, who); };
  for (const row of lines) {
    if (row.kind === "hunk") { close(); hunk = row.id; who = undefined; continue; }
    if (row.kind !== "added" || row.new === null || who === null) continue;
    const owner = owners.get(row.new) ?? null;
    who = who === undefined || who?.name === owner?.name ? owner : null;
  }
  close();
  return out;
}

// The role that wrote all the chosen lines, when they are all added lines one
// role wrote.
function wroteByOwner(owners: ReadonlyMap<number, LineRole>, lines: readonly DiffLine[]): string | undefined {
  const names = new Set(lines.map((l) => (l.kind === "added" && l.new !== null ? owners.get(l.new)?.name ?? null : null)));
  const [name] = names;
  return names.size === 1 && name ? wroteBy({ name }, lines) : undefined;
}

// The role whose call wrote, removed or changed the chosen lines; nothing for
// lines its call left as they were.
function wroteBy(by: { name: string }, lines: readonly DiffLine[]): string | undefined {
  const kinds = new Set(lines.map((l) => l.kind));
  if (!kinds.has("added") && !kinds.has("removed")) return undefined;
  if (kinds.size === 1) return `${by.name} ${kinds.has("added") ? "wrote" : "removed"} ${lines.length > 1 ? "these lines" : "this line"}`;
  return `${by.name} changed ${lines.length > 1 ? "these lines" : "this line"}`;
}
