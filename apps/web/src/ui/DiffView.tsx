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
import { addComment, extendComment, lineRange, reviews, type ReviewBasis, type ReviewComment } from "../app/review";
import { useStore } from "../app/store";
import type { RoleSymbol } from "../native/types";
import { focusEmptyComment, ReviewCard } from "./Comments";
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

// All selected lines must still match. The last line alone cannot identify a range.
function locate(lines: readonly DiffLine[], picked: readonly DiffLine[]) {
  const first = picked[0];
  if (!first) return null;
  const from = lines.findIndex(row => sameLine(row, first));
  if (from < 0) return null;
  let at = from;
  for (const saved of picked) {
    while (lines[at]?.kind === "hunk") at++;
    if (!lines[at] || !sameLine(lines[at]!, saved)) return null;
    at++;
  }
  return { from, to: at - 1 };
}

// `by`: the role whose call this diff is; its hunks and the comment box name it.
// `owners`: in the task's diff, the role that wrote each new-file line a role
// call wrote, by line number.
interface DiffProps {
  patch: string; review?: DiffReview; line?: number; by?: LineRole; owners?: ReadonlyMap<number, LineRole>;
  missingLine?: JSX.Element;
}
export const DiffView = memo(function DiffView(props: DiffProps) {
  const { patch, line, missingLine } = props;
  const lines = useMemo(() => diffLines(patch), [patch]);
  // A path:line link names the current file. A replacement can share its
  // number with an earlier deletion in the same hunk.
  const here = useMemo(() => {
    if (line === undefined) return -1;
    const current = lines.findIndex(row => row.kind !== "hunk" && row.new === line);
    return current >= 0 ? current : lines.findIndex(row => row.kind === "removed" && row.old === line);
  }, [lines, line]);
  if (line !== undefined && here < 0 && missingLine) return missingLine;
  return <DiffRows {...props} lines={lines} here={here} />;
});

function DiffRows({ lines, here, review, by, owners }: DiffProps & { lines: DiffLine[]; here: number }) {
  const hunkBy = useMemo(() => (owners ? hunkOwners(lines, owners) : NO_HUNK_OWNERS), [lines, owners]);
  const words = useMemo(() => wordRuns(lines), [lines]);
  const first = lines[0]?.id ?? 0;
  const all = useStore(reviews, (s) => s.comments);
  // This file's comments by the index of the row they end on; one whose rows
  // left the diff goes first.
  const [selected, setSelected] = useState<string | null>(null);
  const { placed, loose, range } = useMemo(() => {
    let range: ReturnType<typeof locate> = null;
    const placed = new Map<number, ReviewComment[]>();
    const loose: ReviewComment[] = [];
    if (!review) return { placed, loose, range };
    for (const comment of all) {
      if (comment.task !== review.task || comment.path !== review.path || !sameBasis(comment.basis, review.basis)) continue;
      const match = locate(lines, comment.lines);
      if (comment.id === selected && comment.draft != null && !comment.text) range = match;
      if (!match) loose.push(comment);
      else placed.set(match.to, [...(placed.get(match.to) ?? []), comment]);
    }
    return { placed, loose, range };
  }, [all, review, lines, selected]);
  const target = useRef<HTMLDivElement>(null);
  useEffect(() => target.current?.scrollIntoView({ block: "center" }), [here, lines]);
  // What the chunks do, the same object every render, so a chunk redraws only
  // when its own lines, choice or comments change.
  const act = useRef<ChunkActions>({ press: () => {}, card: () => null });
  act.current.press = (index, extend) => {
    if (!review) return;
    if (extend && range && selected) {
      extendComment(selected, lines.slice(Math.min(index, range.from), Math.max(index, range.to) + 1).filter(l => l.kind !== "hunk"));
    } else if (!focusEmptyComment(placed.get(index)?.filter(c => c.lines.length === 1) ?? [])) {
      addComment({ ...review, lines: [lines[index]!], text: "", draft: "" });
    }
  };
  act.current.card = comment => (
    <ReviewCard key={comment.id} comment={comment} onFocus={() => setSelected(comment.id)} label={lineRange(comment.lines)}
      info={by ? wroteBy(by, comment.lines) : owners ? wroteByOwner(owners, comment.lines) : undefined} />
  );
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
      {loose.map(comment => <ReviewCard key={comment.id} comment={comment} onFocus={() => setSelected(null)}
        label={`Diff changed · original ${lineRange(comment.lines)}`} />)}
      {chunks.map(({ from, rows }) => {
        const to = from + rows.length - 1;
        const inside = (index: number) => index >= from && index <= to;
        const comments = new Map([...placed].filter(([index]) => inside(index)));
        return (
          <DiffChunk key={from} rows={rows} from={from} words={words} first={first} review={review !== undefined} by={by} hunkBy={hunkBy}
            chosen={range && range.from <= to && range.to >= from ? `${Math.max(range.from, from)}-${Math.min(range.to, to)}` : null}
            comments={comments.size > 0 ? comments : NO_COMMENTS}
            commentKey={comments.size ? JSON.stringify([...comments.values()].flat().map(c => [c.id, c.text, c.draft])) : ""}
            here={inside(here) ? here : null} target={target} act={act.current} />
        );
      })}
    </div>
  );
}

const NO_COMMENTS: ReadonlyMap<number, ReviewComment[]> = new Map();
type ChunkActions = { press: (index: number, extend: boolean) => void; card: (comment: ReviewComment) => JSX.Element | null };

// One chunk of a diff's lines. `chosen` is the part of the chosen rows in this
// chunk ("from-to"), and
// `commentKey` names its comments, so an unchanged chunk skips its redraw.
const DiffChunk = memo(function DiffChunk({ rows, from, words, first, review, chosen, comments, here, target, act, by, hunkBy }: {
  rows: readonly DiffLine[]; from: number; words: ReturnType<typeof wordRuns>; first: number; review: boolean; chosen: string | null;
  by: LineRole | undefined; hunkBy: ReadonlyMap<number, LineRole>;
  comments: ReadonlyMap<number, ReviewComment[]>; commentKey: string; here: number | null;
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
          </Fragment>
        );
      })}
    </div>
  );
// The comments map is new each render; its key says whether they changed.
}, (a, b) => a.rows === b.rows && a.from === b.from && a.words === b.words && a.first === b.first && a.review === b.review && a.by?.name === b.by?.name && a.hunkBy === b.hunkBy
  && a.chosen === b.chosen && a.commentKey === b.commentKey && a.here === b.here);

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
