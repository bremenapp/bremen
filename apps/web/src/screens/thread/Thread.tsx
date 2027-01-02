// Center panel: one flat conversation. The thread follows its end until the
// reader scrolls away from it or opens part of a row, and again once they
// scroll back or ask for the end. New rows and a resized window never decide that.
import { Fragment, type ComponentChildren } from "preact";
import { useCallback, useEffect, useLayoutEffect, useMemo, useReducer, useRef, useState } from "preact/hooks";
import { catches, drawsItem, LOOP, matchRows, type Catch, type MatchRow } from "../../app/catches";
import { stillMotion } from "../../app/flight";
import type { TaskView } from "../../app/taskView";
import { useStore } from "../../app/store";
import { appliedRewind, byLead, FOLLOWING, leadTurns, rewound, replyAttempts, shownOrder, turnFacts, type Rewind, type TrunkEntry } from "../../app/thread";
import type { QueuedRoleData, RoleIdentity, RoleSymbol } from "../../native/types";
import { controlsIn, editable } from "../../ui/focus";
import { RoleTile } from "../../ui/RoleTile";
import { Spinner, copyText } from "../../ui/common";
import { call } from "../../native/host";
import { requests } from "../../native/requests";
import { FindBar, FindMatches } from "./FindBar";
import { Outline, outlineMarks, outlineShown, readingMark } from "./Outline";
import { RewindTurn, TurnFooter } from "./TurnFooter";
import { QueuedView, Row, UserBubble } from "./rows";
import { OutgoingRetry } from "../Composer";
import { atEnd as endOf, ThreadScroll } from "./scroll";
import { lastSpan, OVERSCAN, RowHeights, sameSpan, spanOf, tabNext, tabSpan, union, type Span } from "./window";

// Product decision: a task opens on its latest 40 items, each page adds 40,
// and returning to the end keeps the latest 40 again.
const PAGE = 40;
// An outline tick puts its message this far below the top of the view.
const TICK_MARGIN = 16;
// WebKit's smooth scroll ends within this time; until then a held view aims it again.
const SMOOTH_MS = 1000;
// Product decision: find keeps its current match this far inside the view's
// edges, else centres it.
const FIND_MARGIN = 40;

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
  // Work calls waiting for the role that is changing files.
  const queued = useStore(task.store, (s) => s.control?.queued_roles ?? NONE, sameQueue);
  // Role calls the Lead's plan names next, drawn dim after the queued ones (E16).
  const planned = useStore(task.store, (s) => s.control?.planned_roles ?? NONE, sameQueue);
  const waiting = queued.length + planned.length;
  const crew = useStore(task.store, (s) => s.taskCrew);
  // A message to the Lead on its way, shown at the end while the task is idle;
  // a running task shows it in the queue over the message box.
  const outgoing = useStore(task.store, (s) => s.control?.running ? null : s.outgoing);
  const thread = task.thread;
  // A question the sheet asks shows there, as its title, and not here too.
  const sheetAsks = useStore(task.store, (s) => task.questionInSheet(s));
  // A Lead run that ended before it wrote anything has only its name to show,
  // and a failure right after a failed call repeats that call's red line.
  const all = useMemo(
    () => shownOrder(leadTurns(thread.items.filter((e, index) =>
      drawsItem(e, thread.items[index - 1]) && !(sheetAsks && "question" in e.value)))),
    [version, sheetAsks],
  );
  // The task card lists the finished task's files; a turn that changed the same leaves them to it.
  const card = useStore(task.store, (s) => (doneShown ? s.changes?.files ?? null : null));
  const rewind = useStore(task.store, (s) => appliedRewind(s.workspaceRestore), sameRewind);
  // A Review's fix and second look stay folded under it until opened.
  const problems = useStore(task.store, (s) => s.blockingProblems);
  const caughtBefore = useRef(new Map<string, Catch>());
  const caught = useMemo(() => (caughtBefore.current = catches(all, problems, caughtBefore.current)), [all, problems]);
  // Bumped when a Review's fold opens or closes; the row keeps which.
  const [loops, bump] = useReducer((n: number) => n + 1, 0);
  const refold = useCallback(() => bump(0), []);
  // Where find lights a match in a loaded item the thread leaves out or folds.
  const rowsOfMatches = useMemo(() => matchRows(thread.items, caught), [version, caught]);
  const shownIn = useRef<ReadonlyMap<string, MatchRow>>(rowsOfMatches);
  shownIn.current = rowsOfMatches;
  const matchRow = (id: string) => shownIn.current.get(id)?.row ?? id;
  const items = useMemo(() => {
    const hidden = new Set<string>();
    for (const [id, c] of caught) {
      if (c.loop && !thread.opened_(id).has(LOOP)) for (const folded of c.loop.ids) hidden.add(folded);
    }
    return hidden.size === 0 ? all : all.filter((e) => !hidden.has(e.id));
  }, [all, caught, loops]);
  const turns = useMemo(() => turnFacts(items, running, rewind, thread.hasEarlier), [items, running, rewind, thread.hasEarlier]);
  const cards = useMemo(() => cardParts(items, waiting, turns), [items, waiting, turns]);
  // The last turn's footer sits under its last entry that is not a system line.
  const lastTurn = items.findLast((e) => !("notice" in e.value))?.id;
  const lastUser = useMemo(() => items.findLast((e) => "user" in e.value)?.id, [items]);
  const live = useMemo(() => livePart(items), [items]);
  // Roles work beside the Lead, so its mark moves only while its own turn runs.
  const leadWorking = useMemo(() => {
    const working = new Set<string>();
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

  const aloneNow = useRef(alone);
  aloneNow.current = alone;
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
  const finds = useMemo(() => new FindMatches(), []);
  // The first screen draws without overscan, and widens once it has shown.
  const [wide, setWide] = useState(false);
  const ids = useMemo(() => items.map((e) => e.id), [items]);
  const indexOf = useMemo(() => new Map(ids.map((id, index) => [id, index])), [ids]);
  const tops = heights.tops(ids);
  const span = ((): Span => {
    const start = drawn ? indexOf.get(drawn.from) : undefined;
    const last = drawn ? indexOf.get(drawn.to) : undefined;
    if (start === undefined || last === undefined || last < start) return lastSpan(tops, innerHeight);
    // A view at the end draws new items as they arrive.
    return { start, end: view.following ? ids.length : last + 1 };
  })();
  // What the scroll and resize handlers read. `base` is where the first item
  // would start in the scrolled content.
  // `gap` is the column's gap between items, read from its style.
  const now = useRef({ ids, indexOf, tops, span, wide, base: 0, gap: 0 });
  Object.assign(now.current, { ids, indexOf, tops, span, wide });
  const positionOf = (id: string): number | undefined => {
    const { indexOf, tops, base } = now.current;
    const index = indexOf.get(id);
    return index === undefined ? undefined : base + tops[index]!;
  };
  // The message an outline tick or the find match asked for, or the reader's
  // place to go back to, until it is drawn.
  const target = useRef<{ id: string; by: "tick" | "find" } | { id: string; by: "place"; offset: number } | null>(null);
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

    const going = heading.current && rowOf(heading.current.id);
    if (going && Math.abs(tickTop(going, element) - heading.current!.top) > 1) smoothTo(going);

    markTops.current = marksNow.current.map((mark) => positionOf(mark.id) ?? 0);
    setOutlined(outlineShown(element.scrollHeight, element.clientHeight, marksNow.current.length));
    read();

    const goal = target.current;
    if (goal) {
      const row = rowOf(goal.id);
      const index = current.indexOf.get(goal.id);
      if (index === undefined) target.current = null;
      // Not drawn yet: draw the region around it, then move there.
      else if (!row) {
        const top = current.tops[index]!;
        return draw(spanOf(current.tops, top - element.clientHeight, top + element.clientHeight));
      } else if (goal.by === "tick") {
        target.current = null;
        glide(row);
      } else if (goal.by === "place") {
        target.current = null;
        view.move(element, placeOf(row, element) - goal.offset);
      }
    }
    // While a target waits to be reached, the rows it asked for stay.
    if (target.current || tabbing.current || current.ids.length === 0) return;
    const over = current.wide ? OVERSCAN : 0;
    const top = element.scrollTop - current.base;
    let next = view.following
      ? lastSpan(current.tops, element.clientHeight + over)
      : spanOf(current.tops, top - over, top + element.clientHeight + over);
    // Rows from one end of the reader's selection to the other, the row
    // holding keyboard focus and the row a smooth move heads for stay drawn,
    // so a drag never loses its start.
    const headed = heading.current ? current.indexOf.get(heading.current.id) : undefined;
    for (const held of [
      selectedSpan(inner, current.indexOf), rowSpan(document.activeElement, inner, current.indexOf),
      headed === undefined ? null : { start: headed, end: headed + 1 },
    ]) {
      if (held) next = union(next, held);
    }
    if (!sameSpan(next, current.span)) draw(next);
  };
  const rowOf = (id: string) => content.current?.querySelector<HTMLElement>(`:scope > .entry[data-id="${CSS.escape(id)}"]`);
  // An outline tick's message drawn after the jump: the view goes most of the
  // way at once and moves the last stretch, from the side it came from.
  const glide = (row: HTMLElement) => {
    const element = scroller.current;
    if (!element) return;
    const top = tickTop(row, element);
    if (stillMotion()) return view.move(element, top);
    const from = element.scrollTop;
    claim(row);
    view.move(element, top - Math.sign(top - from) * Math.min(Math.abs(top - from), element.clientHeight / 2));
    // A frame later, once the rows around it have their heights; by then
    // the row may be drawn anew.
    const id = row.dataset.id!;
    requestAnimationFrame(() => {
      const now = rowOf(id);
      if (now) smoothTo(now);
    });
  };
  // The row a smooth move is heading for, and where it was aimed. WebKit's
  // smooth scroll keeps its first destination, so when rows join or take
  // their heights and the row moves, the move is aimed again.
  // Asks for the page before or after the loaded items when the view is near
  // their edge. Not during a smooth move: a page joining would move its
  // destination; it asks once the move ends.
  const reach = () => {
    const element = scroller.current;
    if (!element || heading.current) return;
    if (view.wantsEarlier(element, task.thread.hasEarlier)) task.earlier(PAGE);
    else if (view.wantsLater(element, task.thread.hasLater)) task.later(PAGE);
  };
  // By entry ID: a row can be drawn anew when a page joins.
  const heading = useRef<{ id: string; top: number } | null>(null);
  const headingTimer = useRef<ReturnType<typeof setTimeout>>();
  const claim = (row: HTMLElement) => {
    const element = scroller.current;
    if (!element) return;
    heading.current = { id: row.dataset.id!, top: tickTop(row, element) };
    clearTimeout(headingTimer.current);
    headingTimer.current = setTimeout(() => {
      heading.current = null;
      reach();
    }, SMOOTH_MS);
  };
  const smoothTo = (row: HTMLElement) => {
    claim(row);
    scroller.current?.scrollTo({ top: heading.current!.top, behavior: "smooth" });
  };
  // A tick moves the reader to its message; the view stops following the end.
  const jump = useCallback((id: string) => {
    const element = scroller.current;
    if (!element || !now.current.indexOf.has(id)) return;
    view.following = false;
    const row = rowOf(id);
    if (row) return stillMotion() ? view.move(element, tickTop(row, element)) : smoothTo(row);
    target.current = { id, by: "tick" };
    frame();
  }, []);
  // Find's current match: loaded around it first when it is outside the
  // loaded items, then drawn, then moved into view.
  // A match in a folded item opens its Review's fold first; one in a left-out
  // problem line goes to the failed call's row that says the same.
  const reveal = useCallback((match: { id: string; ordinal: number }) => {
    if (task.thread.entries.has(match.id)) return goToMatch(match.id);
    view.following = false;
    // Its rows and folds are known once the loaded items render.
    const current = () => finds.open && finds.current?.id === match.id;
    void task.around(match.ordinal, PAGE, current).then((loaded) => {
      if (loaded && current()) revealing.current = match.id;
    });
  }, []);
  const revealing = useRef<string | null>(null);
  const goToMatch = (id: string) => {
    const shown = shownIn.current.get(id);
    target.current = { id: shown?.row ?? id, by: "find" };
    painted.current = "";
    if (shown?.fold != null && task.thread.open(shown.fold, LOOP)) {
      // The fold's rows join on the next render, which reaches the target.
      refold();
      return;
    }
    frame();
    lightFinds();
  };
  // WebKit keeps painting a highlight after it is replaced; redrawing the
  // thread's layer clears what no longer matches. The layer must reach one
  // drawn frame: a single frame callback runs before that frame's paint.
  const nudge = () => {
    const inner = content.current;
    if (!inner) return;
    inner.style.transform = "translateZ(0)";
    requestAnimationFrame(() => requestAnimationFrame(() => { inner.style.transform = ""; }));
  };
  const repaint = useCallback(() => {
    if (content.current) finds.paint(content.current, matchRow);
    nudge();
  }, []);
  // What the last paint lit, so renders that change none of it paint nothing.
  const painted = useRef("");
  // After a render with find open: light the drawn matches, and bring the
  // current one into view when a step asked for it.
  const lightFinds = () => {
    const element = scroller.current;
    const inner = content.current;
    if (!finds.open || !element || !inner) return;
    const { span } = now.current;
    const key = `${finds.serial} ${finds.at} ${span.start} ${span.end} ${task.thread.version}`;
    if (key === painted.current && target.current?.by !== "find") return;
    painted.current = key;
    const current = finds.paint(inner, matchRow);
    if (target.current?.by !== "find" || !current) return;
    target.current = null;
    nudge();
    const box = element.getBoundingClientRect();
    const rect = current.getBoundingClientRect();
    if (rect.top >= box.top + FIND_MARGIN && rect.bottom <= box.bottom - FIND_MARGIN) return;
    view.following = false;
    view.move(element, current instanceof HTMLElement
      ? tickTop(current, element)
      : element.scrollTop + rect.top - box.top - (element.clientHeight - rect.height) / 2);
  };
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
  // The reader's place, read when a cited call is about to replace the items.
  useEffect(() => {
    task.readPlace = () => {
      const element = scroller.current;
      if (!element || (view.following && !thread.hasLater)) return FOLLOWING;
      const anchor = anchorOf(content.current, element);
      const entry = anchor ? thread.entries.get(anchor.row.dataset.id!) : undefined;
      return anchor && entry ? { following: false, id: entry.id, ordinal: entry.ordinal, offset: anchor.top - element.scrollTop } : FOLLOWING;
    };
  }, []);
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
  // At once rather than animated: a role at work keeps adding rows. A
  // window away from the end gives way to the latest items first.
  const backToLatest = () => {
    void task.latest(PAGE);
    if (thread.hasLater) return;
    view.following = true;
    toEnd();
    dropRead();
  };

  // A task starts at its end. The screen remounts per task.
  useEffect(() => {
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
    if (thread.toLatest) {
      thread.toLatest = false;
      revealing.current = null;
      heading.current = null;
      target.current = null;
      thread.returnTo = null;
      view.following = true;
    }
    // A window away from the latest items has no end to follow: following it
    // would load every later page in turn.
    if (thread.hasLater) view.following = false;
    if (revealing.current !== null) {
      const id = revealing.current;
      revealing.current = null;
      if (finds.current?.id === id) goToMatch(id);
    }
    if (thread.returnTo) {
      const { id, offset } = thread.returnTo;
      thread.returnTo = null;
      view.following = false;
      target.current = { id, by: "place", offset };
    }
    view.settle(element, anchor?.row.isConnected ? placeOf(anchor.row, element) - anchor.top : 0);
    moveTab();
    if (thread.opened && items.length > 0 && !placed) setPlaced(true);
    frame();
    lightFinds();
  });
  // Fill a thread shorter than the window, and keep loading while the reader
  // is still near the start. Not on the spinner's renders: only a new page
  // asks again, so a failed read waits for the reader instead of retrying.
  useLayoutEffect(() => { reach(); }, [version, doneShown]);
  // Product decision: a view that follows the end of a long run keeps at most
  // three pages; past that it drops back to the latest page, as a newly opened
  // task has, so memory stays flat. Scrolling up reads the rest back.
  useEffect(() => {
    if (view.following && thread.items.length > PAGE * 3) dropRead();
  }, [version]);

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

  // ⌘A in the thread selects the whole conversation, and copying that
  // selection copies it as Markdown from the saved items, drawn or not.
  // Text fields keep their own ⌘A.
  useEffect(() => {
    const selectAll = (event: KeyboardEvent) => {
      const inner = content.current;
      if (event.code !== "KeyA" || !event.metaKey || event.shiftKey || event.altKey || event.ctrlKey) return;
      if (!inner || task.app.focused() !== task || editable(document.activeElement)) return;
      event.preventDefault();
      getSelection()?.selectAllChildren(inner);
    };
    const copy = (event: ClipboardEvent) => {
      const selection = getSelection();
      if (!selection || !content.current || !wholeSelection(selection, content.current)) return;
      event.preventDefault();
      const drawnText = selection.toString();
      const lead = aloneNow.current?.name ?? "Lead";
      call(requests.threadMarkdown(task.id, lead)).then(
        (reply) => copyText(reply.markdown),
        // The drawn rows rather than nothing.
        () => copyText(drawnText),
      );
    };
    document.addEventListener("keydown", selectAll);
    document.addEventListener("copy", copy);
    return () => {
      document.removeEventListener("keydown", selectAll);
      document.removeEventListener("copy", copy);
    };
  }, []);

  // Tab from the last control in the drawn rows draws the next rows and moves
  // into them; Shift-Tab from the first does the same above.
  const tabbing = useRef<{ from: number; back: boolean } | null>(null);
  const tab = (event: KeyboardEvent) => {
    const inner = content.current;
    if (event.key !== "Tab" || event.metaKey || event.ctrlKey || event.altKey || !inner) return;
    const back = event.shiftKey;
    const stops = controls(inner);
    if (stops.length === 0 || document.activeElement !== (back ? stops[0] : stops.at(-1))) return;
    const { span, ids } = now.current;
    const next = tabSpan(span, ids.length, back);
    if (!next) return;
    event.preventDefault();
    tabbing.current = { from: back ? span.start : span.end - 1, back };
    draw(next);
  };
  // After the rows are drawn: the first control past where Tab left off.
  const moveTab = () => {
    const going = tabbing.current;
    const inner = content.current;
    if (!going || !inner) return;
    const { indexOf, span, ids } = now.current;
    const stop = controls(inner).filter((element) => {
      const index = rowSpan(element, inner, indexOf)?.start;
      return index !== undefined && (going.back ? index < going.from : index > going.from);
    });
    const found = going.back ? stop.at(-1) : stop[0];
    // Rows without a control: draw further, and past the loaded items the
    // keyboard moves on beyond the thread, as Tab would have.
    const next = tabNext(span, ids.length, going.back, found !== undefined);
    if (typeof next === "object") return draw(next);
    tabbing.current = null;
    (next === "focus" ? found : controlBeside(inner, going.back))?.focus();
  };

  const scrolled = () => {
    const element = scroller.current;
    if (!element) return;
    const wasFollowing = view.following;
    if (view.scrolled(element, thread.hasLater)) {
      // Only on the way back to the end, not on every scroll while there.
      if (view.following && !wasFollowing) dropRead();
      else reach();
    }
    const end = endOf(element);
    if (end !== atEnd) setAtEnd(end);
    frame();
    const start = element.scrollTop <= 2;
    if (start !== atStart) setAtStart(start);
  };

  // A spacer stands for the items it replaces; the column's gap follows it.
  const spacer = (height: number) => Math.max(height - now.current.gap, 0);
  return (
    <div class="thread">
      {thread.opened ? null : <Opening task={task} />}
      <FindBar task={task} matches={finds} focused={() => task.app.focused() === task} reveal={reveal} repaint={repaint} />
      <div class="thread-scroll" ref={scroller} onScroll={scrolled} onKeyDown={tab}
        // The reader's own scroll ends a smooth move's claim on the view.
        onWheel={() => { heading.current = null; }} onPointerDown={() => { heading.current = null; }} style={{ opacity: placed ? 1 : 0 }}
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
                doneShown={doneShown} alone={alone} hold={hold} openRole={openRole} card={cards[index]!}
                caught={caught.get(entry.id)} refold={refold} rewound={rewound(entry, rewind)}
                leadWorking={leadWorking.has(entry.id)} choosingTeam={choosingTeam && "lead" in entry.value && entry.value.lead._0.live} lastUser={entry.id === lastUser} />
            );
            if (!facts) return row;
            return (
              <Fragment key={entry.id}>
                {row}
                {/* The finished task's own card lists its changed files; the last turn leaves them to it. */}
                <TurnFooter facts={doneShown && entry.id === lastTurn ? { ...facts, files: [] } : facts} card={card}>
                  {facts.rewindRole && facts.attempt !== null ? <RewindTurn task={task} attempt={facts.attempt} role={facts.rewindRole} asked={facts.asked} /> : null}
                </TurnFooter>
              </Fragment>
            );
          })}
          {span.end < items.length
            ? <div ref={below} aria-hidden="true" style={{ height: spacer(tops[items.length]! - tops[span.end]!) }} />
            : null}
          {[...queued, ...planned].map((call, index) => {
            const member = crew?.members.find((m) => m.id === call.role?.id || m.name === call.role?.name);
            return <QueuedView key={index} call={call} card={cards[items.length + index]!} model={member?.model?.model} effort={member?.effort}
              planned={index >= queued.length} />;
          })}
          {outgoing?.filter(item => item.to === null).map(item => (
            <UserBubble key={item.id} text={item.input?.text ?? item.text} files={item.input?.attachments} delivery={null} flight={false} outgoing
              failed={item.failure ? <OutgoingRetry task={task} item={item} /> : undefined} />
          ))}
          {result}
        </div>
      </div>
      {placed && outlined ? <Outline marks={marks} reading={reading} jump={jump} /> : null}
      {/* A history window can be away from the end even when nobody is working. */}
      {placed && (thread.hasLater || (!atEnd && live)) ? (
        <button type="button" class="tactile live-chip" onClick={backToLatest}
          aria-label={live ? `Back to latest, ${live.name}` : "Back to latest"}>
          {live && <>
            <RoleTile symbol={live.symbol} size={20} />
            <span class="live-chip-name">{live.name}</span>
          </>}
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

// A task whose first page is slow to arrive shows one spinner where its
// conversation will be; a quick one shows nothing, so it never flickers.
// A failed read stops it.
// Product decision: the spinner waits 400 ms.
function Opening({ task }: { task: TaskView }) {
  const failed = useStore(task.store, (s) => s.error !== null);
  const [late, setLate] = useState(false);
  useEffect(() => {
    const timer = setTimeout(() => setLate(true), 400);
    return () => clearTimeout(timer);
  }, []);
  if (!late || failed) return null;
  return <div class="thread-opening" role="status" aria-label="Loading conversation"><Spinner size={12} color="var(--fog)" /></div>;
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

const NONE: readonly QueuedRoleData[] = [];
// Where each entry, then each queued or planned call, sits in a call card. Back-to-back
// role calls share one card, and so does a notice between two of them, such as
// a usage-limit wait, so the card keeps time order without breaking. Queued
// calls join the card after the last entry. A turn's footer ends the card.
// Returns "" outside a card, else "call-card" with "card-top" and "card-bottom" at its ends.
function cardParts(items: readonly TrunkEntry[], queued: number, turns: ReadonlyMap<string, unknown>): string[] {
  const total = items.length + queued;
  const call = (i: number) => i >= items.length ? i < total : i >= 0 && "branch" in items[i]!.value;
  const member = (i: number) => call(i) || (i >= 0 && i < items.length && "notice" in items[i]!.value && call(i - 1) && call(i + 1));
  // An entry with a footer under it ends any card it is in.
  const joins = (i: number) => member(i) && member(i + 1) && !(i < items.length && turns.has(items[i]!.id));
  return Array.from({ length: total }, (_, i) => {
    if (!member(i)) return "";
    return `call-card${joins(i - 1) ? "" : " card-top"}${joins(i) ? "" : " card-bottom"}`;
  });
}

function sameQueue(a: readonly QueuedRoleData[], b: readonly QueuedRoleData[]): boolean {
  return a.length === b.length && a.every((call, i) => call.role?.id === b[i]!.role?.id && call.instructions === b[i]!.instructions);
}

// Who is at work, latest first: the Lead and any roles working beside it.
// The chip shows the latest and counts the others.
function livePart(items: readonly TrunkEntry[]): { symbol: RoleSymbol; name: string } | null {
  const live: { symbol: RoleSymbol; name: string }[] = [];
  for (let i = items.length - 1; i >= 0; i--) {
    const value = items[i]!.value;
    if ("branch" in value) {
      const branch = value.branch._0;
      const reply = replyAttempts(branch).findLast((attempt) => attempt.state === "now");
      if (reply) live.push({ symbol: reply.symbol, name: reply.role });
      else if (branch.state === "now") live.push({ symbol: branch.symbol, name: branch.role });
    } else if ("lead" in value && value.lead._0.live) {
      live.push({ symbol: "compass", name: "Lead" });
    }
  }
  const [latest] = live;
  if (!latest) return null;
  return live.length === 1 ? latest : { symbol: latest.symbol, name: `${latest.name} and ${live.length - 1} more` };
}

// Whether the selection is the whole conversation, as ⌘A in the thread makes it.
function wholeSelection(selection: Selection, column: HTMLElement): boolean {
  return !selection.isCollapsed && selection.anchorNode === column && selection.focusNode === column;
}

// The controls the keyboard reaches in the drawn rows, in order.
const controls = (column: HTMLElement) => controlsIn(column, ":scope > .entry");
// The page's first control after the thread's rows, or its last before them.
function controlBeside(column: HTMLElement, back: boolean): HTMLElement | undefined {
  const outside = controlsIn(document.body).filter((element) => !column.contains(element));
  const side = back ? Node.DOCUMENT_POSITION_PRECEDING : Node.DOCUMENT_POSITION_FOLLOWING;
  const beside = outside.filter((element) => column.compareDocumentPosition(element) & side);
  return back ? beside.at(-1) : beside[0];
}

// The item holding a node of the column, as a span of one.
function rowSpan(node: Node | null, column: HTMLElement, indexOf: ReadonlyMap<string, number>): Span | null {
  const element = node instanceof Element ? node : node?.parentElement;
  const row = element?.closest<HTMLElement>(".entry");
  const index = row && row.parentElement === column ? indexOf.get(row.dataset.id!) : undefined;
  return index === undefined ? null : { start: index, end: index + 1 };
}

// The items from one end of the reader's selection to the other. Not the
// whole conversation's: that would draw every item.
function selectedSpan(column: HTMLElement, indexOf: ReadonlyMap<string, number>): Span | null {
  const selection = getSelection();
  if (!selection || selection.isCollapsed || wholeSelection(selection, column)) return null;
  // An end on the column itself sits between two of its children.
  const end = (node: Node | null, offset: number) => node === column ? column.childNodes[offset] ?? column.lastChild : node;
  const a = rowSpan(end(selection.anchorNode, selection.anchorOffset), column, indexOf);
  const b = rowSpan(end(selection.focusNode, selection.focusOffset), column, indexOf);
  return a && b ? union(a, b) : a ?? b;
}

const sameRewind = (a: Rewind | null, b: Rewind | null) => a?.attempt === b?.attempt && a?.at === b?.at;
