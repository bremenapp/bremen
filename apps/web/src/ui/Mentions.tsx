// The @ list under a message box: the work folder's files and folders that
// match what follows the @. ↑↓ move, ↩ or Tab puts the path in, esc closes.
// While a syllable is composed the keys go to the input method, so a Return
// only commits it; the next Return picks.
//
// A picked path is drawn as a pill over the text: the textarea keeps the
// text, its caret and the input method, and a layer above it paints each
// @path that names an entry of the folder. The caret steps over a pill and a
// deletion removes it whole (see pillEditing). The message itself still
// carries only the @path text.
import type { RefObject } from "preact";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { basename } from "../app/format";
import {
  insertMention, knownPaths, mentionAt, mentionPath, mentionRanges, rankEntries, type Mention, type MentionRange, type WorkspaceEntry,
} from "../app/mention";
import { useStore } from "../app/store";
import type { AppModel } from "../app/model";
import { call } from "../native/host";
import { requests } from "../native/requests";
import type { WorkspaceFilesReply } from "../native/types";
import { Button, Glyph, Icon } from "./common";
import { pillEditing } from "./pillEditing";
import { composingKey } from "./sendsOnReturn";

// Product decision: wait 150 ms after input before a Git search or draft lookup.
const SEARCH_DELAY_MS = 150;
// Keys that move the caret without typing, after which the list is read again.
const CARET_KEYS = new Set(["ArrowLeft", "ArrowRight", "Home", "End"]);

interface Shown {
  readonly mention: Mention;
  readonly rows: readonly WorkspaceEntry[];
  readonly active: number;
  readonly hint?: string;
  readonly failed?: boolean;
  // A complete search can answer narrower queries until the list closes
  // or the model replaces the folder's initial page.
  readonly complete?: { initial: WorkspaceFilesReply; query: string; result: WorkspaceFilesReply };
}

function currentMention(element: HTMLTextAreaElement, previous?: Mention): Mention | null {
  return element.selectionStart === element.selectionEnd ? mentionAt(element.value, element.selectionStart, previous) : null;
}

function stillEditing(element: HTMLTextAreaElement, mention: Mention): boolean {
  const current = currentMention(element, mention);
  return current?.start === mention.start && current.query === mention.query;
}

export interface Mentions {
  // Read the text at the caret again: after input, a click or a caret move.
  readonly update: () => void;
  // After a key that moved the caret, including ↑↓ while the list is closed.
  readonly keyup: (event: KeyboardEvent) => void;
  // Takes ↑↓, ↩, Tab and esc while the list is open; returns whether it did.
  readonly keydown: (event: KeyboardEvent) => boolean;
  // The pills over the box's text.
  readonly pills: preact.JSX.Element | null;
  readonly open: () => boolean;
  readonly close: () => void;
  readonly list: preact.JSX.Element | null;
}

// Keep the path set out of the input listeners' closures. A hidden window
// releases the large list but keeps the few paths the user picked.
const EMPTY: readonly WorkspaceEntry[] = [];
function useKnownPaths(entries: readonly WorkspaceEntry[], picked: readonly WorkspaceEntry[]) {
  return useMemo(() => knownPaths([...entries, ...picked]), [entries, picked]);
}

// `below` opens the list under the box, for a box near the top of the window.
export function useMentions(model: AppModel, folder: string | null, field: RefObject<HTMLTextAreaElement>,
  text: string, apply: (text: string) => void, below = false): Mentions {
  const [shown, setShown] = useState<Shown | null>(null);
  const latest = useRef(shown);
  latest.current = shown;
  const asked = useRef(0);
  // The folder's entries, for drawing pills. The model hands back the same
  // cached list while it is fresh, so an unchanged list draws nothing new.
  const visible = useStore(model.store, (s) => s.visible);
  const [page, setPage] = useState<WorkspaceFilesReply | null>(null);
  const [picked, setPicked] = useState<readonly WorkspaceEntry[]>([]);
  const known = useKnownPaths(page?.entries ?? EMPTY, picked);
  useEffect(() => setPicked([]), [folder]);
  useEffect(() => {
    setPage(null);
    setShown(null);
    return () => { asked.current++; };
  }, [folder, visible]);
  // Typed queries load the list in update. Restored or pasted paths also
  // need entries for their pills, even when the picker never opens.
  const needsPaths = text.includes("@");
  useEffect(() => {
    if (!needsPaths || !visible || !folder) return;
    let current = true;
    void model.mentionFiles(folder).then(reply => {
      if (current) setPage(reply);
    }).catch(() => {});
    return () => { current = false; };
  }, [model, folder, visible, needsPaths]);

  function remember(found: readonly WorkspaceEntry[]) {
    setPicked(old => {
      const paths = new Set(old.map(mentionPath));
      const extra = found.filter(entry => !paths.has(mentionPath(entry)));
      return extra.length ? [...old, ...extra] : old;
    });
  }
  const pillsInText = useMemo(() => mentionRanges(text, known), [text, known]);
  const active = shown?.mention;
  useLayoutEffect(() => {
    if (active && field.current && !stillEditing(field.current, active)) {
      asked.current++;
      setShown(null);
    }
  }, [text, active]);
  const needsLookup = useMemo(() => {
    if (!page?.truncated || !needsPaths) return false;
    // The first page may only know a prefix such as @src/ or @file.ts in @file.tsx.
    const resolved = new Set(pillsInText.filter(range => !text[range.end]?.trim())
      .map(range => range.start));
    for (const match of text.matchAll(/(?<!\S)@\S/g)) {
      if (match.index !== active?.start && !resolved.has(match.index)) return true;
    }
    return false;
  }, [page, text, active, pillsInText]);
  // A replacement draft can contain different paths in the same folder.
  // Resolve them together and discard replies for text that has since changed.
  useEffect(() => {
    if (!visible || !folder || !needsLookup) return;
    let current = true;
    const timer = setTimeout(() => {
      void call(requests.workspaceFiles(folder, undefined, text)).then(restored => {
        if (current) remember(restored.entries);
      }).catch(() => {});
    }, SEARCH_DELAY_MS);
    return () => { current = false; clearTimeout(timer); };
  }, [folder, visible, page, text, needsLookup]);
  // The pill listeners outlive a render, so they read the entries through a ref.
  const knownNow = useRef(known);
  knownNow.current = known;
  const ranges = (): MentionRange[] => mentionRanges(field.current?.value ?? "", knownNow.current);
  // The new task screen swaps its box for a progress card and back, so the
  // pill keys follow whichever box is there.
  const editing = useRef<{ element: HTMLTextAreaElement; detach: () => void } | null>(null);
  useEffect(() => {
    const element = field.current;
    if (editing.current?.element === element) return;
    editing.current?.detach();
    editing.current = element ? { element, detach: pillEditing(element, ranges) } : null;
  });
  useEffect(() => () => editing.current?.detach(), []);

  const update = () => {
    const ask = ++asked.current;
    const element = field.current;
    const previous = latest.current;
    const mention = element && visible && folder ? currentMention(element, previous?.mention) : null;
    if (!mention) {
      if (latest.current) setShown(null);
      return;
    }
    const path = folder!;
    // Include time spent loading the first page.
    const searchAt = performance.now() + SEARCH_DELAY_MS;
    void model.mentionFiles(path).then(async (initial) => {
      if (ask !== asked.current) return;
      setPage(initial);
      let result = initial;
      let complete: Shown["complete"];
      if (initial.truncated && mention.query) {
        const query = mention.query.toLowerCase();
        if (previous?.mention.start === mention.start && previous.complete?.initial === initial
          && query.includes(previous.complete.query)) {
          complete = previous.complete;
          result = complete.result;
        } else {
          const remaining = searchAt - performance.now();
          if (remaining > 0) {
            await new Promise((resolve) => setTimeout(resolve, remaining));
            if (ask !== asked.current) return;
          }
          result = await model.mentionFiles(path, mention.query);
          if (ask !== asked.current) return;
          if (!result.truncated) complete = { initial, query, result };
        }
      }
      if (result !== initial) {
        const exact = result.entries.find(entry => mentionPath(entry) === mention.query);
        if (exact && !knownNow.current.paths.has(mention.query)) remember([exact]);
      }
      const rows = rankEntries(result.entries, mention.query);
      if (!rows.length && mention.query.includes(" ")) return setShown(null);
      setShown({ mention, rows, active: 0, complete,
        hint: result.truncated ? "Showing some matches. Type more to narrow the list." : undefined });
    }).catch(() => {
      if (ask === asked.current) setShown({ mention, rows: [], active: 0, failed: true, hint: "Couldn’t search this folder." });
    });
    // Return and Escape belong to the list even while the first page loads.
    // A cached reply can replace this state before the next render.
    setShown({ mention, rows: [], active: 0, hint: "Searching…" });
  };
  const close = () => {
    asked.current++;
    setShown(null);
  };
  // Selection can change without input or a click, including Select All.
  useEffect(() => {
    const element = field.current;
    if (!element || !shown) return;
    const check = () => {
      if (latest.current?.mention === shown.mention && !stillEditing(element, shown.mention)) close();
    };
    element.addEventListener("selectionchange", check);
    return () => element.removeEventListener("selectionchange", check);
  }, [shown?.mention]);

  const pick = (entry: WorkspaceEntry) => {
    const element = field.current;
    const now = latest.current;
    if (!element || !now || !stillEditing(element, now.mention)) return close();
    if (!knownNow.current.paths.has(mentionPath(entry))) remember([entry]);
    const next = insertMention(element.value, now.mention, element.selectionStart, entry);
    // Typed in as an edit, so Undo takes the path out again.
    element.setSelectionRange(now.mention.start, next.replaced);
    if (!document.execCommand("insertText", false, next.text.slice(now.mention.start, next.caret))) element.value = next.text;
    element.setSelectionRange(next.caret, next.caret);
    close();
    apply(next.text);
  };
  const listBox = useRef<HTMLDivElement>(null);
  const retry = () => {
    const now = latest.current;
    if (now?.failed && field.current && stillEditing(field.current, now.mention)) update();
    else close();
  };
  const keydown = (event: KeyboardEvent): boolean => {
    if (composingKey(event) || event.metaKey || event.ctrlKey || event.altKey) return false;
    const now = latest.current;
    if (!now) return false;
    if (event.key === "Escape") {
      close();
    } else if (now.rows.length === 0) {
      if (event.key === "Enter" && !event.shiftKey) {
        event.preventDefault();
        if (now.failed) retry();
        return true;
      }
      return false;
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      const step = event.key === "ArrowDown" ? 1 : -1;
      const active = (now.active + step + now.rows.length) % now.rows.length;
      listBox.current?.querySelectorAll(".chooser-row")[active]?.scrollIntoView({ block: "nearest" });
      setShown({ ...now, active });
    } else if ((event.key === "Enter" && !event.shiftKey) || (event.key === "Tab" && !event.shiftKey)) {
      pick(now.rows[now.active]!);
    } else {
      return false;
    }
    event.preventDefault();
    return true;
  };

  const list = shown ? (
    <div ref={listBox} class={`chooser mention-list${below ? " below" : ""}`} role="listbox" aria-label="Files">
      {shown.hint ? <div class="chooser-empty">{shown.hint}
        {shown.failed && <Button tactile="ghost" onMouseDown={event => event.preventDefault()} onClick={retry}>Retry</Button>}
      </div> : null}
      {!shown.hint && shown.rows.length === 0 ? <div class="chooser-empty">No matching files</div> : shown.rows.map((entry, index) => {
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
  const pills = needsPaths && visible && folder ? <MentionPills field={field} text={text} ranges={pillsInText} /> : null;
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
