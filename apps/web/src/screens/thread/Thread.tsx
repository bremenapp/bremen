// Center panel: one flat conversation. The thread follows its end until the
// reader scrolls away from it or opens part of a row, and again once they
// scroll back or ask for the end. New rows and a resized window never decide that.
import { Fragment, type ComponentChildren } from "preact";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { stillMotion } from "../../app/flight";
import type { TaskView } from "../../app/taskView";
import { useStore } from "../../app/store";
import { byLead, replyAttempts, turnFacts, type TrunkEntry } from "../../app/thread";
import type { RoleIdentity, RoleSymbol } from "../../native/types";
import { RoleTile } from "../../ui/RoleTile";
import { Spinner } from "../../ui/common";
import { FindBar } from "./FindBar";
import { Outline, outlineMarks, outlineShown, readingMark } from "./Outline";
import { TurnFooter } from "./TurnFooter";
import { Row } from "./rows";
import { atEnd as endOf, ThreadScroll } from "./scroll";
import { lastSpan, OVERSCAN, RowHeights, sameSpan, spanOf, union, type Span } from "./window";

// Product decision: a task opens on its latest 40 items, each page adds 40,
// and returning to the end keeps the latest 40 again.
const PAGE = 40;
// An outline tick puts its message this far below the top of the view.
const TICK_MARGIN = 16;

export function Thread({ task, alone, openRole, result }: {
  task: TaskView; alone: RoleIdentity | null; openRole: (id: string) => void; result?: ComponentChildren;
}) {
  const version = useStore(task.store, (s) => s.threadVersion);
  const historyLoading = useStore(task.store, (s) => s.historyLoading);
  // Home says when the task is done; the pane holds its changes.
  useStore(task.app.store, (s) => task.app.taskRow(task.id, s)?.status?.kind);
  const doneShown = useStore(task.store, (s) => task.showsChangedFiles(s));
  const running = useStore(task.store, (s) => s.control?.running === true);
  // Until Auto's team is approved, the Lead's work is choosing one.
  const choosingTeam = useStore(task.store, (s) => s.control?.awaiting_team === true);
  const thread = task.thread;
  // A Lead run that ended before it wrote anything has only its name to show.
  const items = useMemo(
    () => thread.items.filter((e) => !("lead" in e.value && !e.value.lead._0.live && e.value.lead._0.blocks.length === 0)),
    [version],
  );
  const turns = useMemo(() => turnFacts(items, running), [items, running]);
  const lastTurn = items[items.length - 1]?.id;
  const lastUser = useMemo(() => items.findLast((e) => "user" in e.value)?.id, [items]);
  // The Lead waits while a role works; only the role's mark moves then.
  const leadWorking = useMemo(() => {
    const working = new Set<string>();
    if (items.some((e) => "branch" in e.value && e.value.branch._0.state === "now")) return working;
    // The mark sits on the first of a run of Lead entries; a live entry later
    // in the run lights that one.
    let head: string | undefined;
    items.forEach((entry, index) => {
      const previous = items[index - 1];
      if (!(previous && byLead(previous.value) && byLead(entry.value))) head = entry.id;
      if ("lead" in entry.value && entry.value.lead._0.live && head) working.add(head);
    });
    return working;
  }, [items]);

  // A sent message never changes, so the marks change only with the set of messages.
  const markKey = useMemo(() => items.filter((e) => "user" in e.value).map((e) => e.id).join(" "), [items]);
  const marks = useMemo(() => outlineMarks(items), [markKey]);
  const marksNow = useRef(marks);
  marksNow.current = marks;

  const scroller = useRef<HTMLDivElement>(null);
  const content = useRef<HTMLDivElement>(null);
  const below = useRef<HTMLDivElement>(null);
  const view = useMemo(() => new ThreadScroll(), []);
  const [atEnd, setAtEnd] = useState(true);
  const [atStart, setAtStart] = useState(false);
  // Hidden until the opened thread has reached its first place.
  const [placed, setPlaced] = useState(false);

  // Only the items near the view are drawn; spacers hold the place of the
  // rest. The first and last drawn are kept by ID, so a page joining above
  // or the oldest items leaving keep the same rows drawn.
  const heights = useMemo(() => new RowHeights(), []);
  const [drawn, setDrawn] = useState<{ from: string; to: string } | null>(null);
  // Find reads the page's text, so every loaded item is drawn while it is open.
  const [finding, setFinding] = useState(false);
  // The first screen draws without overscan, and widens once it has shown.
  const [wide, setWide] = useState(false);
  const ids = useMemo(() => items.map((e) => e.id), [items]);
  const indexOf = useMemo(() => new Map(ids.map((id, index) => [id, index])), [ids]);
  const tops = heights.tops(ids);
  const span = ((): Span => {
    if (finding) return { start: 0, end: ids.length };
    const start = drawn ? indexOf.get(drawn.from) : undefined;
    const last = drawn ? indexOf.get(drawn.to) : undefined;
    if (start === undefined || last === undefined || last < start) return lastSpan(tops, innerHeight);
    // A view at the end draws new items as they arrive.
    return { start, end: view.following ? ids.length : last + 1 };
  })();
  // What the scroll and resize handlers read. `base` is where the first item
  // would start in the scrolled content.
  // `gap` is the column's gap between items, read from its style.
  const now = useRef({ ids, indexOf, tops, span, finding, wide, base: 0, gap: 0 });
  Object.assign(now.current, { ids, indexOf, tops, span, finding, wide });
  const positionOf = (id: string): number | undefined => {
    const { indexOf, tops, base } = now.current;
    const index = indexOf.get(id);
    return index === undefined ? undefined : base + tops[index]!;
  };
  // The message an outline tick asked for, until it is drawn.
  const target = useRef<string | null>(null);
  const draw = (next: Span) => setDrawn({ from: now.current.ids[next.start]!, to: now.current.ids[next.end - 1]! });

  // Where each of the user's messages starts, and which one is being read.
  const markTops = useRef<number[]>([]);
  const [outlined, setOutlined] = useState(false);
  const [reading, setReading] = useState(-1);
  const read = () => {
    const element = scroller.current;
    if (element) setReading(readingMark(markTops.current, element.scrollTop, element.clientHeight, endOf(element)));
  };
  // After every render, scroll and resize: measures the drawn rows, places
  // the outline, and draws the items the view now reaches.
  const frame = () => {
    const element = scroller.current;
    const inner = content.current;
    if (!element || !inner) return;
    const current = now.current;
    const rows = inner.querySelectorAll<HTMLElement>(":scope > .entry");
    // Rows take the column's text width; its margins grow with a wide window
    // without changing any row.
    if (rows[0]) heights.fit(rows[0].clientWidth);
    current.gap ||= parseFloat(getComputedStyle(inner).rowGap) || 0;
    // An item's height runs to the next item's top, so it holds its turn
    // footer and the gap after it.
    rows.forEach((row, index) => {
      const next = rows[index + 1] ?? below.current;
      if (next) heights.set(row.dataset.id!, placeOf(next, element) - placeOf(row, element));
    });
    current.tops = heights.tops(current.ids);
    if (rows[0]) current.base = placeOf(rows[0], element) - current.tops[current.span.start]!;

    markTops.current = marksNow.current.map((mark) => positionOf(mark.id) ?? 0);
    setOutlined(outlineShown(element.scrollHeight, element.clientHeight, marksNow.current.length));
    read();

    if (target.current) {
      const goal = rowOf(target.current);
      if (goal || !current.indexOf.has(target.current)) target.current = null;
      if (goal) view.move(element, tickTop(goal, element));
    }
    // While a tick's message waits to be drawn, the rows it asked for stay.
    if (current.finding || target.current || current.ids.length === 0) return;
    const over = current.wide ? OVERSCAN : 0;
    const top = element.scrollTop - current.base;
    let next = view.following
      ? lastSpan(current.tops, element.clientHeight + over)
      : spanOf(current.tops, top - over, top + element.clientHeight + over);
    // Rows holding the reader's selection or keyboard focus stay drawn.
    const selection = getSelection();
    const selected = selection && !selection.isCollapsed && (inner.contains(selection.anchorNode) || inner.contains(selection.focusNode));
    if (selected || inner.contains(document.activeElement)) {
      next = union(next, current.span);
    }
    if (!sameSpan(next, current.span)) draw(next);
  };
  const rowOf = (id: string) => content.current?.querySelector<HTMLElement>(`:scope > .entry[data-id="${CSS.escape(id)}"]`);
  // A tick moves the reader to its message; the view stops following the end.
  const jump = useCallback((id: string) => {
    const element = scroller.current;
    const top = positionOf(id);
    if (!element || top === undefined) return;
    view.following = false;
    const row = rowOf(id);
    if (row) {
      element.scrollTo({ top: tickTop(row, element), behavior: stillMotion() ? "auto" : "smooth" });
      return;
    }
    // Not drawn yet: draw the screen it starts, then move there at once.
    const { tops, base } = now.current;
    target.current = id;
    draw(spanOf(tops, top - base, top - base + element.clientHeight));
  }, []);
  // The row at the top of the view before this render and where it was, to
  // keep it still when the spinner or history joins above it, a row above it
  // changes, rows are drawn above it, or the spacer above takes new heights.
  // Every render settles. A following view goes to the end instead, so it
  // measures nothing.
  const before = useRef<{ row: HTMLElement; top: number } | null>(null);
  before.current = view.following ? null : anchorOf(content.current, scroller.current);

  const toEnd = () => {
    if (scroller.current) view.toEnd(scroller.current);
  };
  // The reader opened or closed part of a row: it grows or shrinks below what
  // they clicked, and the view stays where it is.
  const hold = useCallback(() => {
    view.following = false;
  }, []);
  // Back at the end, the pages read back through leave, so a long read does
  // not keep every row. Only when the rows that stay still fill the window:
  // otherwise the next render would ask for the page again.
  const dropRead = () => {
    const element = scroller.current;
    const first = thread.items.length > PAGE ? thread.items.at(-PAGE) : undefined;
    const top = first && positionOf(first.id);
    if (element && top !== undefined && view.fillsFrom(element, top)) task.keepLatest(PAGE);
  };
  // At once rather than animated: a role at work keeps adding rows.
  const backToLatest = () => {
    view.following = true;
    toEnd();
    dropRead();
  };

  // A task starts at its end. The screen remounts per task.
  useEffect(() => {
    view.following = true;
    setPlaced(false);
    // Never leave the thread hidden, even if no frame settles.
    const timer = setTimeout(() => setPlaced(true), thread.opened ? 1000 : 3000);
    return () => clearTimeout(timer);
  }, []);
  // Two frames after the first screen shows, the rows around it are drawn.
  useEffect(() => {
    if (!placed) return;
    let id = requestAnimationFrame(() => {
      id = requestAnimationFrame(() => setWide(true));
    });
    return () => cancelAnimationFrame(id);
  }, [placed]);

  // After every render: hold the view, then measure and pick the rows to draw.
  useLayoutEffect(() => {
    const element = scroller.current;
    if (!element) return;
    // Keyed rows keep their element, so the row measured before is the same one now.
    const anchor = before.current;
    view.settle(element, anchor?.row.isConnected ? placeOf(anchor.row, element) - anchor.top : 0);
    if (thread.opened && items.length > 0 && !placed) setPlaced(true);
    frame();
  });
  // Fill a thread shorter than the window, and keep loading while the reader
  // is still near the start. Not on the spinner's renders: only a new page
  // asks again, so a failed read waits for the reader instead of retrying.
  useLayoutEffect(() => {
    const element = scroller.current;
    if (element && view.wantsEarlier(element, thread.hasEarlier)) task.earlier(PAGE);
  }, [version, doneShown]);

  // Content or window size changes keep a following view at its end.
  useEffect(() => {
    const element = scroller.current;
    const inner = content.current;
    if (!element || !inner) return;
    const observer = new ResizeObserver(() => {
      if (view.following) toEnd();
      frame();
    });
    observer.observe(element);
    observer.observe(inner);
    return () => observer.disconnect();
  }, []);

  const scrolled = () => {
    const element = scroller.current;
    if (!element) return;
    const wasFollowing = view.following;
    if (view.scrolled(element)) {
      // Only on the way back to the end, not on every scroll while there.
      if (view.following && !wasFollowing) dropRead();
      else if (view.wantsEarlier(element, thread.hasEarlier)) task.earlier(PAGE);
    }
    const end = endOf(element);
    if (end !== atEnd) setAtEnd(end);
    frame();
    const start = element.scrollTop <= 2;
    if (start !== atStart) setAtStart(start);
  };

  const live = livePart(items);
  // A spacer stands for the items it replaces; the column's gap follows it.
  const spacer = (height: number) => Math.max(height - now.current.gap, 0);
  return (
    <div class="thread">
      <FindBar scope={content} focused={() => task.app.focused() === task} onShown={setFinding} />
      <div class="thread-scroll" ref={scroller} onScroll={scrolled} style={{ opacity: placed ? 1 : 0 }}
        aria-label="Conversation"
        aria-description={scrollStatus({
          opened: thread.opened, count: items.length, total: thread.total, loading: historyLoading, atEnd, atStart,
          earlier: thread.hasEarlier,
        })}>
        <div class="thread-column" ref={content}>
          {/* Long tasks open on their latest page; scrolling near the top
              loads the page before it, which joins above what is shown. */}
          {historyLoading ? <div class="thread-loading"><Spinner size={12} color="var(--fog)" /></div> : null}
          {span.start > 0 ? <div aria-hidden="true" style={{ height: spacer(tops[span.start]!) }} /> : null}
          {items.slice(span.start, span.end).map((entry, offset) => {
            const index = span.start + offset;
            const previous = items[index - 1];
            const next = items[index + 1];
            const continues = !!previous && byLead(previous.value) && byLead(entry.value);
            const joined = "lead" in entry.value && !!next && ("branch" in next.value || byLead(next.value));
            const facts = turns.get(entry.id);
            const row = (
              <Row key={entry.id} entry={entry} opened={thread.opened_(entry.id)} continues={continues} joined={joined}
                doneShown={doneShown} alone={alone} hold={hold} openRole={openRole}
                leadWorking={leadWorking.has(entry.id)} choosingTeam={choosingTeam && "lead" in entry.value && entry.value.lead._0.live} lastUser={entry.id === lastUser} />
            );
            if (!facts) return row;
            return (
              <Fragment key={entry.id}>
                {row}
                {/* The finished task's own card lists its changed files; the last turn leaves them to it. */}
                <TurnFooter facts={facts} files={!(doneShown && entry.id === lastTurn)} />
              </Fragment>
            );
          })}
          {span.end < items.length
            ? <div ref={below} aria-hidden="true" style={{ height: spacer(tops[items.length]! - tops[span.end]!) }} />
            : null}
          {result}
        </div>
      </div>
      {placed && outlined ? <Outline marks={marks} reading={reading} jump={jump} /> : null}
      {/* Away from the end while work goes on, the work floats above the message box. */}
      {placed && !atEnd && live ? (
        <button type="button" class="tactile live-chip" onClick={backToLatest} aria-label={`Back to latest, ${live.name}`}>
          <RoleTile symbol={live.symbol} size={20} />
          <span class="live-chip-name">{live.name}</span>
          <span class="live-chip-tail">Back to latest</span>
        </button>
      ) : null}
    </div>
  );
}

// The first drawn row whose bottom is below the top of the view. Rows are in order,
// so a binary search reads a few of them instead of every one.
function anchorOf(column: HTMLElement | null, element: HTMLElement | null): { row: HTMLElement; top: number } | null {
  if (!column || !element) return null;
  const rows = column.querySelectorAll<HTMLElement>(":scope > .entry");
  const view = element.getBoundingClientRect();
  let low = 0;
  let high = rows.length - 1;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (rows[middle]!.getBoundingClientRect().bottom > view.top) high = middle;
    else low = middle + 1;
  }
  const row = rows[low];
  if (!row) return null;
  // Over a spacer no drawn row is in view, and the spacer holds the view.
  const box = row.getBoundingClientRect();
  return box.bottom > view.top && box.top < view.bottom ? { row, top: placeOf(row, element) } : null;
}

// Where an outline tick puts its message's row.
function tickTop(row: HTMLElement, element: HTMLElement): number {
  return Math.max(placeOf(row, element) - TICK_MARGIN, 0);
}

// A row's place in the scrolled content, unrounded: rounding would add up
// over many pages.
function placeOf(row: HTMLElement, element: HTMLElement): number {
  return row.getBoundingClientRect().top - element.getBoundingClientRect().top + element.scrollTop;
}

// Where the reader is in the history, for VoiceOver.
function scrollStatus({ opened, count, total, loading, atEnd, atStart, earlier }: {
  opened: boolean; count: number; total: number; loading: boolean; atEnd: boolean; atStart: boolean; earlier: boolean;
}): string {
  if (!opened) return "Loading history.";
  if (count === 0) return "No history yet.";
  const loaded = `${count} of ${total} history items loaded.`;
  if (loading) return `Loading earlier history. ${loaded}`;
  if (atEnd) return `Latest history. ${loaded}`;
  if (atStart) {
    return `${earlier ? "Start of loaded history. Earlier history is available." : "Start of history."} ${loaded}`;
  }
  return loaded;
}

// The role at work, or the Lead while it works on its own.
function livePart(items: readonly TrunkEntry[]): { symbol: RoleSymbol; name: string } | null {
  for (let i = items.length - 1; i >= 0; i--) {
    const value = items[i]!.value;
    if ("branch" in value) {
      const branch = value.branch._0;
      const reply = [...replyAttempts(branch)].reverse().find((attempt) => attempt.state === "now");
      if (reply) return { symbol: reply.symbol, name: reply.role };
      if (branch.state === "now") return { symbol: branch.symbol, name: branch.role };
    } else if ("lead" in value && value.lead._0.live) {
      return { symbol: "compass", name: "Lead" };
    }
  }
  return null;
}
