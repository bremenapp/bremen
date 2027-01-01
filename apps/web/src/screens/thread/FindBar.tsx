// Find in the conversation, from Edit › Find (⌘F, ⌘G, ⇧⌘G, ⌘E). The core
// scans the saved thread, including history outside the loaded window. The
// page counts the visible Markdown and lights the current match more strongly.
// Stepping to a match far away loads and draws the rows around it.
// Return moves on, Escape closes. The web view does not answer the system
// Find menu, so the shell sends its items here.
import { useEffect, useRef, useState } from "preact/hooks";
import { useStore } from "../../app/store";
import type { TaskView } from "../../app/taskView";
import { call } from "../../native/host";
import { requests } from "../../native/requests";
import type { ThreadMatch, ThreadMatches } from "../../native/types";
import { Button } from "../../ui/common";
import { markdownText } from "../../ui/Markdown";
import { composingKey } from "../../ui/sendsOnReturn";

export type FindAction = "show" | "next" | "previous" | "selection";
type Action = FindAction;
// One find bar per thread on screen; the focused pane's answers. A pane that
// shows a role conversation has none to answer, since find searches the Lead
// conversation only, so the keys do nothing there rather than reach the other
// pane. A terminal that has the keyboard answers before its pane's thread.
export interface Finder { focused: () => boolean; keyboard?: () => boolean; act: (action: Action) => void }
export const finders = new Set<Finder>();
// The shell's Find items arrive here.
export function find(action: Action): void {
  const all = [...finders];
  (all.find((h) => h.keyboard?.()) ?? all.find((h) => h.focused()))?.act(action);
}

// Product decision: while find is open, a thread whose saved items change is
// searched again at most this often.
const RESEARCH_MS = 500;

// What each pane lights. The page has one "find" and one "find-now" highlight,
// so they hold every pane's ranges and a pane changes only its own share.
const lit = new Map<FindMatches, { all: Range[]; now: Range | null }>();
function shine(): void {
  const panes = [...lit.values()];
  CSS.highlights.set("find", new Highlight(...panes.flatMap((p) => p.all)));
  CSS.highlights.set("find-now", new Highlight(...panes.flatMap((p) => (p.now ? [p.now] : []))));
}

// The matches of the open find, shared by the bar and the thread that draws them.
export class FindMatches {
  open = false;
  words = "";
  matches: readonly ThreadMatch[] = [];
  total = 0;
  // Changes with every new set of matches or words, so the thread knows to light them again.
  serial = 0;
  // The current match, counted over the whole thread.
  at = -1;

  set(matches: readonly ThreadMatch[], questionInSheet = false): void {
    this.matches = questionInSheet ? matches.filter((m) => m.ordinal !== Number.MAX_SAFE_INTEGER) : matches;
    this.total = this.matches.reduce((sum, m) => sum + m.count, 0);
    this.serial++;
  }
  // The item of the current match, and which of that item's matches it is.
  get current(): { id: string; ordinal: number; nth: number } | null {
    let rest = this.at;
    for (const match of this.matches) {
      if (rest < match.count) return rest < 0 ? null : { id: match.id, ordinal: match.ordinal, nth: rest };
      rest -= match.count;
    }
    return null;
  }
  // The index of an item's nth match, if the item still matches.
  indexOf(id: string, nth: number): number {
    let at = 0;
    for (const match of this.matches) {
      if (match.id === id) return at + Math.min(nth, match.count - 1);
      at += match.count;
    }
    return -1;
  }

  // Lights the matches in the drawn rows. Returns the current match's text,
  // its row if that text changed since the search, or null if not drawn.
  // `rowOf` names the row that shows an item's words.
  paint(column: HTMLElement, rowOf: (id: string) => string = (id) => id): Range | HTMLElement | null {
    const found: Range[] = [];
    let now: Range | HTMLElement | null = null;
    const current = this.current;
    if (this.open && this.words) {
      const currentRow = current ? rowOf(current.id) : null;
      const rows = new Set(this.matches.map((m) => rowOf(m.id)));
      for (const row of column.querySelectorAll<HTMLElement>(":scope > .entry")) {
        const id = row.dataset.id!;
        if (!rows.has(id)) continue;
        const ranges = textRanges(row, this.words);
        found.push(...ranges);
        if (current && currentRow === id) now = ranges[current.nth] ?? row;
      }
    }
    this.light(found, now instanceof Range ? now : null);
    return now;
  }
  // Replaces this pane's lit ranges; other panes keep theirs.
  light(all: Range[], now: Range | null): void {
    lit.set(this, { all, now });
    shine();
  }
  // Takes this pane's ranges off the page.
  clear(): void {
    if (lit.delete(this)) shine();
  }
}

// A search asked for while one runs waits, and a later ask takes its place;
// the running one's reply then no longer applies. A search again of the same
// words (the saved items changed) keeps the current match, but it never turns
// a new query, waiting or running, into one: that query would stay short of
// moving to its latest match.
export function queueSearch(waiting: { text: string; again: boolean } | null, runningAgain: boolean, text: string, again: boolean): { text: string; again: boolean } {
  return { text, again: again && (waiting?.again ?? runningAgain) };
}

// Count and paint the same non-overlapping occurrences, ignoring case.
function* positions(text: string, words: string) {
  if (!words) return;
  for (let at = text.indexOf(words); at >= 0; at = text.indexOf(words, at + words.length)) yield at;
}

// Keep only the counts as each page arrives. Stop before parsing another
// page if the query changes or the bar closes.
export async function findThread(task: number, words: string, current: () => boolean): Promise<ThreadMatch[]> {
  const matches: ThreadMatch[] = [];
  let after: string | null = null;
  do {
    const page: ThreadMatches = await call(requests.threadFind(task, words, after));
    if (!current()) return [];
    for (const item of page.matches) {
      let count = item.count;
      for (const source of item.markdown ?? []) {
        for (const _ of positions(markdownText(source).toLowerCase(), words)) count++;
      }
      if (count) matches.push({ id: item.id, ordinal: item.ordinal, count });
    }
    after = page.next;
  } while (after !== null);
  return matches.sort((a, b) => a.ordinal - b.ordinal);
}

// Lowercasing can expand a character (İ becomes i plus a combining dot).
// Map both ends of each match back to whole characters in the original text.
// Ordinary text needs no map.
function originalOffsets(text: string): number[] {
  const offsets: number[] = [];
  let start = 0;
  for (const character of text) {
    const length = character.toLowerCase().length;
    for (let i = 0; i < length; i++) offsets.push(start);
    start += character.length;
  }
  offsets.push(start);
  return offsets;
}

function textRanges(row: HTMLElement, words: string): Range[] {
  const found: Range[] = [];
  // Search each run of inline text as a whole. Keep its original nodes so
  // one range can start in bold text and end outside it.
  const nodes: Text[] = [];
  const flush = () => {
    if (!nodes.length) return;
    const text = nodes.map((node) => node.data).join("");
    const data = text.toLowerCase();
    const offsets = data.length === text.length ? null : originalOffsets(text);
    let index = 0;
    let start = 0;
    // The matches arrive in order, so we walk the nodes only once.
    const point = (at: number): [Text, number] => {
      while (at - start >= nodes[index]!.length) {
        start += nodes[index++]!.length;
      }
      return [nodes[index]!, at - start];
    };
    for (const at of positions(data, words)) {
      const range = new Range();
      let end = at + words.length;
      while (offsets && offsets[end] === offsets[end - 1]) end++;
      range.setStart(...point(offsets ? offsets[at]! : at));
      const [last, offset] = point((offsets ? offsets[end]! : end) - 1);
      range.setEnd(last, offset + 1);
      found.push(range);
    }
    nodes.length = 0;
  };
  const visit = (node: Node) => {
    if (node instanceof Text) {
      if (node.length) nodes.push(node);
      return;
    }
    if (!(node instanceof HTMLElement) || node.matches("button.tactile.ghost, .author-head, .relay-model, .relay-time")) return;
    const inline = node.matches("a, strong, em, s, code, br, img, .md span");
    if (!inline) flush();
    for (const child of node.childNodes) visit(child);
    if (!inline) flush();
  };
  visit(row);
  return found;
}

// `reveal` brings the current match into view; `repaint` lights the drawn rows again.
export function FindBar({ task, matches, focused, reveal, repaint }: {
  task: TaskView; matches: FindMatches; focused: () => boolean;
  reveal: (match: { id: string; ordinal: number }) => void; repaint: () => void;
}) {
  const [shown, setShownState] = useState(false);
  const setShown = (value: boolean) => {
    matches.open = value;
    setShownState(value);
  };
  const [query, setQuery] = useState("");
  const [status, setStatus] = useState("");
  const [failed, setFailed] = useState(false);
  const field = useRef<HTMLInputElement>(null);
  // One search runs at a time; text typed meanwhile is searched when it
  // returns, and replies to older searches no longer apply.
  const searches = useRef(0);
  const running = useRef(false);
  // Whether the running search is a search again of the same words.
  const runningAgain = useRef(false);
  const waiting = useRef<{ text: string; again: boolean } | null>(null);
  // The sheet can take a question out of the thread without changing its saved text.
  const questionInSheet = useStore(task.store, (s) => task.questionInSheet(s));
  useStore(task.store, (s) => s.threadVersion);
  const head = task.thread.headRevision;
  const researching = useRef<ReturnType<typeof setTimeout> | null>(null);

  const cancelRefresh = () => {
    if (researching.current !== null) clearTimeout(researching.current);
    researching.current = null;
  };

  const show = (move: boolean) => {
    setStatus(matches.total ? `${matches.at + 1} of ${matches.total}` : "No results");
    const current = matches.current;
    if (move && current) reveal(current);
    else repaint();
  };
  const reset = (message: string) => {
    matches.set([]);
    matches.at = -1;
    setStatus(message);
    repaint();
  };
  // A new query starts at the latest match, nearest the end; the same query
  // searched again keeps its place.
  const search = (text: string, again = false) => {
    // This search already covers the changes that scheduled a refresh.
    cancelRefresh();
    setFailed(false);
    const words = text.trim().toLowerCase();
    const serial = ++searches.current;
    matches.words = words;
    if (!words) {
      waiting.current = null;
      return reset("");
    }
    if (!again) reset("Searching…");
    if (running.current) {
      waiting.current = queueSearch(waiting.current, runningAgain.current, text, again);
      return;
    }
    running.current = true;
    runningAgain.current = again;
    const next = () => {
      running.current = false;
      const queued = waiting.current;
      waiting.current = null;
      if (queued) search(queued.text, queued.again);
    };
    const current = () => serial === searches.current && matches.open && !waiting.current;
    findThread(task.id, words, current).then(
      (found) => {
        if (current()) {
          const kept = again ? matches.current : null;
          matches.set(found, task.questionInSheet());
          const place = kept ? matches.indexOf(kept.id, kept.nth) : -1;
          matches.at = place >= 0 ? place : matches.total - 1;
          show(!again);
        }
        next();
      },
      () => {
        // A refresh still has a usable result. New words already cleared it.
        if (current()) setFailed(true);
        next();
      },
    );
  };
  const retry = () => {
    field.current?.focus();
    search(matches.words, matches.total > 0);
  };
  const step = (by: number) => {
    const total = matches.total;
    if (total === 0) return;
    matches.at = (matches.at + by + total) % total;
    show(true);
  };
  const close = () => {
    cancelRefresh();
    setShown(false);
    setFailed(false);
    searches.current++;
    waiting.current = null;
    matches.clear();
    reset("");
  };

  // New or changed items may hold the words; the count follows them.
  useEffect(() => {
    if (!shown || !matches.words || researching.current) return;
    researching.current = setTimeout(() => {
      if (matches.open && matches.words) search(matches.words, true);
    }, RESEARCH_MS);
  }, [head, questionInSheet]);
  useEffect(() => () => {
    matches.open = false;
    searches.current++;
    waiting.current = null;
    cancelRefresh();
  }, []);

  const owner = useRef(focused);
  owner.current = focused;
  useEffect(() => {
    const entry = { focused: () => owner.current(), act: (action: Action) => {
      const refocus = action === "show" && shown && (matches.total > 0 || running.current);
      if (action === "selection") {
        const selected = getSelection()?.toString().trim();
        if (selected) setQuery(selected);
        action = "show";
      }
      if (action === "show" || !shown) {
        setShown(true);
        requestAnimationFrame(() => {
          if (!matches.open) return;
          field.current?.focus();
          field.current?.select();
          if (!refocus) search(field.current?.value ?? "");
        });
        return;
      }
      step(action === "previous" ? -1 : 1);
    } };
    finders.add(entry);
    return () => {
      finders.delete(entry);
      matches.clear();
    };
  }, [shown]);

  if (!shown) return null;
  return (
    <div class="find-bar" role="search">
      <input
        ref={field}
        type="search"
        placeholder="Find in conversation"
        spellcheck={false}
        value={query}
        onInput={(event) => {
          setQuery(event.currentTarget.value);
          search(event.currentTarget.value);
        }}
        onKeyDown={(event) => {
          if (composingKey(event)) return;
          if (event.key === "Enter") {
            event.preventDefault();
            if (failed && !event.shiftKey) retry();
            else step(event.shiftKey ? -1 : 1);
          } else if (event.key === "Escape") {
            event.preventDefault();
            close();
          }
        }}
      />
      <span class="find-count" role="status">
        {failed ? (matches.total ? `${status} · Refresh failed` : "Search failed") : status}
      </span>
      {failed && <Button tactile="ghost" onClick={retry}>Retry</Button>}
    </div>
  );
}
