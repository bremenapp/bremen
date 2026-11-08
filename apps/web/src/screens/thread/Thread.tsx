// Center panel: one flat conversation. The thread follows its end until the
// reader scrolls away from it or opens part of a row, and again once they
// scroll back or ask for the end. New rows and a resized window never decide that.
import { Fragment, type ComponentChildren } from "preact";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import type { AppModel } from "../../app/model";
import { useStore } from "../../app/store";
import { byLead, replyAttempts, turnFacts, type TrunkEntry } from "../../app/thread";
import type { RoleIdentity, RoleSymbol } from "../../native/types";
import { RoleTile } from "../../ui/RoleTile";
import { Spinner } from "../../ui/common";
import { stillMotion } from "../../app/flight";
import { FindBar } from "./FindBar";
import { Outline, outlineMarks, outlineShown, readingMark } from "./Outline";
import { TurnFooter } from "./TurnFooter";
import { Row } from "./rows";

// Scrolling up within this distance of the start asks for the page before it.
const NEAR_START = 300;
// Product decision: a task opens on its latest 40 items, and each page adds 40.
const PAGE = 40;

export function Thread({ model, alone, openRole, result }: {
  model: AppModel; alone: RoleIdentity | null; openRole: (id: string) => void; result?: ComponentChildren;
}) {
  const version = useStore(model.store, (s) => s.threadVersion);
  const historyLoading = useStore(model.store, (s) => s.historyLoading);
  const doneShown = useStore(model.store, (s) => model.showsChangedFiles(s));
  const selected = useStore(model.store, (s) => s.selected);
  const running = useStore(model.store, (s) => s.control?.running === true);
  const thread = model.thread;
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
  const following = useRef(true);
  const programmatic = useRef(false);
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
    if (element) setReading(readingMark(tops.current, element.scrollTop, element.clientHeight, atEndOf(element)));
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
  const jump = useCallback((id: string) => {
    const element = scroller.current;
    const target = content.current?.querySelector<HTMLElement>(`.entry[data-id="${CSS.escape(id)}"]`);
    if (!element || !target) return;
    following.current = false;
    element.scrollTo({ top: Math.max(target.offsetTop - 16, 0), behavior: stillMotion() ? "auto" : "smooth" });
  }, []);
  // The first item and height before this render, to keep the view still
  // when history joins above it.
  const before = useRef<{ first?: string; height: number; top: number }>({ height: 0, top: 0 });
  before.current = {
    first: content.current?.querySelector<HTMLElement>(".entry")?.dataset.id,
    height: scroller.current?.scrollHeight ?? 0,
    top: scroller.current?.scrollTop ?? 0,
  };

  const toEnd = useCallback(() => {
    const element = scroller.current;
    if (!element) return;
    programmatic.current = true;
    element.scrollTop = element.scrollHeight;
  }, []);
  // The reader opened or closed part of a row: it grows or shrinks below what
  // they clicked, and the view stays where it is.
  const hold = useCallback(() => {
    following.current = false;
  }, []);
  // At once rather than animated: a role at work keeps adding rows.
  const backToLatest = () => {
    following.current = true;
    toEnd();
  };

  // A new task starts at its end.
  useEffect(() => {
    following.current = true;
    setPlaced(false);
    // Never leave the thread hidden, even if no frame settles.
    const timer = setTimeout(() => setPlaced(true), thread.opened ? 1000 : 3000);
    return () => clearTimeout(timer);
  }, [selected]);

  useLayoutEffect(() => {
    const element = scroller.current;
    if (!element) return;
    const first = items[0]?.id;
    if (following.current) {
      toEnd();
    } else if (before.current.first && first !== before.current.first) {
      // History joined above: keep the rows the reader sees where they were.
      programmatic.current = true;
      element.scrollTop = before.current.top + element.scrollHeight - before.current.height;
    }
    if (thread.opened && items.length > 0 && !placed) setPlaced(true);
    // Fill a thread shorter than the window; otherwise wait for the reader.
    if (element.scrollHeight <= element.clientHeight && thread.hasEarlier) model.earlier(PAGE);
  }, [version, doneShown]);

  // Content or window size changes keep a following view at its end.
  useEffect(() => {
    const element = scroller.current;
    const inner = content.current;
    if (!element || !inner) return;
    const observer = new ResizeObserver(() => {
      if (following.current) toEnd();
      measure();
    });
    observer.observe(element);
    observer.observe(inner);
    return () => observer.disconnect();
  }, []);

  const scrolled = () => {
    const element = scroller.current;
    if (!element) return;
    const end = atEndOf(element);
    if (programmatic.current) {
      programmatic.current = false;
    } else {
      // Only the reader's own scrolling decides whether the view follows.
      following.current = end;
      if (element.scrollTop < NEAR_START && thread.hasEarlier) model.earlier(PAGE);
    }
    if (end !== atEnd) setAtEnd(end);
    read();
    const start = element.scrollTop <= 2;
    if (start !== atStart) setAtStart(start);
  };

  const live = livePart(items);
  return (
    <div class="thread">
      <FindBar scope={content} />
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
                leadWorking={leadWorking.has(entry.id)} lastUser={entry.id === lastUser} />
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

function atEndOf(element: HTMLElement): boolean {
  return element.scrollTop + element.clientHeight >= element.scrollHeight - 2;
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
