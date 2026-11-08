// The @ list under a message box: the work folder's files and folders that
// match what follows the @. ↑↓ move, ↩ or Tab puts the path in, esc closes.
// While a syllable is composed the keys go to the input method, so a Return
// only commits it; the next Return picks.
//
// A picked path is drawn as a pill over the text: the textarea keeps the
// text, its caret and the input method, and a layer above it paints each
// @path that names an entry of the folder. The caret steps over a pill and
// Backspace removes it whole, through the editing commands so Undo brings it
// back. The message itself still carries only the @path text.
import type { RefObject } from "preact";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { basename } from "../app/format";
import {
  caretOutside, insertMention, mentionAt, mentionRanges, rankEntries, type Mention, type MentionRange, type WorkspaceEntry,
} from "../app/mention";
import type { AppModel } from "../app/model";
import { Glyph, Icon } from "./common";
import { composing, composingKey } from "./sendsOnReturn";

// Keys that move the caret without typing, after which the list is read again.
const CARET_KEYS = new Set(["ArrowLeft", "ArrowRight", "Home", "End"]);

interface Shown {
  readonly mention: Mention;
  readonly rows: readonly WorkspaceEntry[];
  readonly active: number;
}

export interface Mentions {
  // Read the text at the caret again: after input, a click or a caret move.
  readonly update: () => void;
  // After a key that moved the caret, including ↑↓ while the list is closed.
  readonly keyup: (event: KeyboardEvent) => void;
  // Takes ↑↓, ↩, Tab and esc while the list is open, and ←, →, Backspace and
  // Delete at a pill's edge; returns whether it did.
  readonly keydown: (event: KeyboardEvent) => boolean;
  // The pills over the box's text.
  readonly pills: (text: string) => preact.JSX.Element | null;
  readonly open: () => boolean;
  readonly close: () => void;
  readonly list: preact.JSX.Element | null;
}

// `below` opens the list under the box, for a box near the top of the window.
export function useMentions(model: AppModel, folder: string | null, field: RefObject<HTMLTextAreaElement>,
  apply: (text: string) => void, below = false): Mentions {
  const [shown, setShown] = useState<Shown | null>(null);
  const latest = useRef(shown);
  latest.current = shown;
  const asked = useRef(0);
  // The folder's entries, for drawing pills. The model hands back the same
  // cached list while it is fresh, so an unchanged list draws nothing new.
  const [entries, setEntries] = useState<readonly WorkspaceEntry[]>([]);
  const known = useMemo(() => new Map(entries.map((e) => [e.path, e.folder])), [entries]);
  // Where the caret was, so one moved into a pill leaves on the side it came from.
  const lastCaret = useRef(0);
  useEffect(() => {
    setEntries([]);
    if (folder) void model.mentionFiles(folder).then(setEntries);
  }, [folder]);
  const ranges = (): MentionRange[] => mentionRanges(field.current?.value ?? "", known);

  const update = () => {
    const element = field.current;
    if (!element || element.selectionStart !== element.selectionEnd) {
      if (latest.current) setShown(null);
      return;
    }
    let caret = element.selectionStart;
    if (!composing(element)) {
      caret = caretOutside(ranges(), caret, lastCaret.current);
      if (caret !== element.selectionStart) element.setSelectionRange(caret, caret);
      lastCaret.current = caret;
    }
    const mention = folder ? mentionAt(element.value, caret) : null;
    if (!mention) {
      if (latest.current) setShown(null);
      return;
    }
    const ask = ++asked.current;
    void model.mentionFiles(folder!).then((entries) => {
      setEntries(entries);
      if (ask !== asked.current) return;
      setShown({ mention, rows: rankEntries(entries, mention.query), active: 0 });
    });
  };
  const close = () => {
    asked.current++;
    setShown(null);
  };
  const pick = (entry: WorkspaceEntry) => {
    const element = field.current;
    const now = latest.current;
    if (!element || !now) return;
    const next = insertMention(element.value, now.mention, element.selectionStart, entry);
    // Typed in as an edit, so Undo takes the path out again.
    element.setSelectionRange(now.mention.start, next.replaced);
    if (!document.execCommand("insertText", false, next.text.slice(now.mention.start, next.caret))) element.value = next.text;
    element.setSelectionRange(next.caret, next.caret);
    lastCaret.current = next.caret;
    close();
    apply(next.text);
  };
  // ← and → step over a pill, Backspace and Delete remove it whole.
  const pillKey = (event: KeyboardEvent): boolean => {
    const element = field.current;
    if (!element || event.shiftKey || element.selectionStart !== element.selectionEnd) return false;
    // ← and Backspace act on a pill that ends at the caret, → and Delete on
    // one that starts there.
    const back = event.key === "ArrowLeft" || event.key === "Backspace";
    if (!back && event.key !== "ArrowRight" && event.key !== "Delete") return false;
    const caret = element.selectionStart;
    const range = ranges().find((r) => (back ? r.end : r.start) === caret);
    if (!range) return false;
    if (event.key.startsWith("Arrow")) {
      const to = back ? range.start : range.end;
      element.setSelectionRange(to, to);
    } else {
      element.setSelectionRange(range.start, range.end);
      if (!document.execCommand("delete")) return false;
    }
    lastCaret.current = element.selectionStart;
    event.preventDefault();
    return true;
  };
  const keydown = (event: KeyboardEvent): boolean => {
    if (composingKey(event) || event.metaKey || event.ctrlKey || event.altKey) return false;
    const now = latest.current;
    if (!now) return pillKey(event);
    if (event.key === "Escape") {
      close();
    } else if (now.rows.length === 0) {
      return false;
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      const step = event.key === "ArrowDown" ? 1 : -1;
      setShown({ ...now, active: (now.active + step + now.rows.length) % now.rows.length });
    } else if ((event.key === "Enter" && !event.shiftKey) || (event.key === "Tab" && !event.shiftKey)) {
      pick(now.rows[now.active]!);
    } else {
      return false;
    }
    event.preventDefault();
    return true;
  };

  const list = shown ? (
    <div class={`chooser mention-list${below ? " below" : ""}`} role="listbox" aria-label="Files">
      {shown.rows.length === 0 ? <div class="chooser-empty">No matching files</div> : shown.rows.map((entry, index) => {
        const parent = entry.path.slice(0, entry.path.length - basename(entry.path).length).replace(/\/$/, "");
        return (
          <button type="button" key={entry.path} role="option" aria-selected={index === shown.active}
            class={`chooser-row${index === shown.active ? " active" : ""}`}
            // Picking keeps the caret in the message box.
            onMouseDown={(event) => event.preventDefault()}
            onMouseEnter={() => setShown({ ...shown, active: index })}
            onClick={() => pick(entry)}>
            <EntryMark folder={entry.folder} size={13} />
            <span class="chooser-title mono">{basename(entry.path)}{entry.folder ? "/" : ""}</span>
            <span class="spacer" />
            {parent ? <span class="chooser-detail mono">{parent}</span> : null}
          </button>
        );
      })}
    </div>
  ) : null;
  const pills = (text: string) => <MentionPills field={field} text={text} ranges={mentionRanges(text, known)} />;
  const keyup = (event: KeyboardEvent) => {
    const lines = event.key === "ArrowUp" || event.key === "ArrowDown";
    if (CARET_KEYS.has(event.key) || (lines && !latest.current)) update();
  };
  return { update, keyup, keydown, pills, open: () => latest.current !== null, close, list };
}

// A layer over the textarea with the same box and wrapping. Plain text is
// left clear so the textarea shows through; each pill covers its @path with
// a filled shape, the file or folder mark in place of the @, and the path.
function MentionPills({ field, text, ranges }: { field: RefObject<HTMLTextAreaElement>; text: string; ranges: readonly MentionRange[] }) {
  const layer = useRef<HTMLDivElement>(null);
  // The layer shares the textarea's grid cell and type, so only scrolling
  // needs following.
  const follow = () => {
    if (layer.current && field.current) layer.current.scrollTop = field.current.scrollTop;
  };
  useLayoutEffect(follow);
  useEffect(() => {
    const element = field.current;
    element?.addEventListener("scroll", follow);
    return () => element?.removeEventListener("scroll", follow);
  }, []);
  if (ranges.length === 0) return null;
  const parts: preact.JSX.Element[] = [];
  let at = 0;
  for (const range of ranges) {
    if (range.start > at) parts.push(<span key={`t${at}`}>{text.slice(at, range.start)}</span>);
    parts.push(
      <span key={`p${range.start}`} class="mention-pill">
        <span class="mention-mark">@<EntryMark folder={range.folder} size={11} /></span>
        {range.path}
      </span>,
    );
    at = range.end;
  }
  // A last empty line still takes its height.
  parts.push(<span key={`t${at}`}>{text.slice(at)}{"\u200b"}</span>);
  return <div ref={layer} class="mention-pills" aria-hidden="true">{parts}</div>;
}

// A file or folder mark, the same in the list and in a pill.
function EntryMark({ folder, size }: { folder: boolean; size: number }) {
  return folder ? <Glyph kind="folder" size={size} /> : <Icon name="doc" size={size - 1} />;
}
