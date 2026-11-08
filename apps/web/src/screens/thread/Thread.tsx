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

// Product decision: a task opens on its latest 40 items, each page adds 40,
// and returning to the end keeps the latest 40 again.
const PAGE = 40;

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
  const view = useMemo(() => new ThreadScroll(), []);
  const [atEnd, setAtEnd] = useState(true);
  const [atStart, setAtStart] = useState(false);
  // Hidden until the opened thread has reached its first place.
  const [placed, setPlaced] = useState(false);
  // Where each of the user's messages starts, and which one is being read.
  const tops = useRef<number[]>([]);
  const [outlined, setOutlined] = useState(false);
  const [reading, setReading] = useState(-1);
  const read = () => {
    const element = scroller.current;
    if (element) setReading(readingMark(tops.current, element.scrollTop, element.clientHeight, endOf(element)));
  };
  // Runs when the messages change and whenever the column changes size.
  const measure = () => {
    const element = scroller.current;
    const inner = content.current;
    if (!element || !inner) return;
    const entries = new Map([...inner.querySelectorAll<HTMLElement>(".entry[data-id]")].map((e) => [e.dataset.id, e]));
    tops.current = marksNow.current.map((mark) => entries.get(mark.id)?.offsetTop ?? 0);
    setOutlined(outlineShown(element.scrollHeight, element.clientHeight, marksNow.current.length));
    read();
  };
  useLayoutEffect(measure, [markKey]);
  // A tick moves the reader to its message; the view stops following the end.
  const rowOf = (id: string) => content.current?.querySelector<HTMLElement>(`.entry[data-id="${CSS.escape(id)}"]`);
  const jump = useCallback((id: string) => {
    const element = scroller.current;
    const target = rowOf(id);
    if (!element || !target) return;
    view.following = false;
    element.scrollTo({ top: Math.max(target.offsetTop - 16, 0), behavior: stillMotion() ? "auto" : "smooth" });
  }, []);
  // The row at the top of the view before this render and where it was, to
  // keep it still when the spinner or history joins above it, or a row above
  // it changes. A following view goes to the end instead, so it measures nothing.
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
    const row = first && rowOf(first.id);
    if (element && row && view.fillsFrom(element, row.offsetTop)) task.keepLatest(PAGE);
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

  useLayoutEffect(() => {
    const element = scroller.current;
    if (!element) return;
    // Keyed rows keep their element, so the row measured before is the same one now.
    const anchor = before.current;
    view.settle(element, anchor?.row.isConnected ? placeOf(anchor.row, element) - anchor.top : 0);
    if (thread.opened && items.length > 0 && !placed) setPlaced(true);
  }, [version, doneShown, historyLoading]);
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
      measure();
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
    read();
    const start = element.scrollTop <= 2;
    if (start !== atStart) setAtStart(start);
  };

  const live = livePart(items);
  return (
    <div class="thread">
      <FindBar scope={content} focused={() => task.app.focused() === task} />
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
          {items.map((entry, index) => {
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

// The first row whose bottom is below the top of the view. Rows are in order,
// so a binary search reads a few of them instead of every one.
function anchorOf(column: HTMLElement | null, element: HTMLElement | null): { row: HTMLElement; top: number } | null {
  if (!column || !element) return null;
  const rows = column.querySelectorAll<HTMLElement>(".entry");
  const top = element.getBoundingClientRect().top;
  let low = 0;
  let high = rows.length - 1;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (rows[middle]!.getBoundingClientRect().bottom > top) high = middle;
    else low = middle + 1;
  }
  const row = rows[low];
  return row ? { row, top: placeOf(row, element) } : null;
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
