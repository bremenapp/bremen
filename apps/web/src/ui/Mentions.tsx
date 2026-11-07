// The @ list under a message box: the work folder's files and folders that
// match what follows the @. ↑↓ move, ↩ or Tab puts the path in, esc closes.
// While a syllable is composed the keys go to the input method, so a Return
// only commits it; the next Return picks.
import type { RefObject } from "preact";
import { useRef, useState } from "preact/hooks";
import { basename } from "../app/format";
import { insertMention, mentionAt, rankEntries, type Mention, type WorkspaceEntry } from "../app/mention";
import type { AppModel } from "../app/model";
import { Glyph, Icon } from "./common";
import { composingKey } from "./sendsOnReturn";

// Keys that move the caret without typing, after which the list is read again.
export const CARET_KEYS = new Set(["ArrowLeft", "ArrowRight", "Home", "End"]);

interface Shown {
  readonly mention: Mention;
  readonly rows: readonly WorkspaceEntry[];
  readonly active: number;
}

export interface Mentions {
  // Read the text at the caret again: after input, a click or a caret move.
  readonly update: () => void;
  // Takes ↑↓, ↩, Tab and esc while the list is open; returns whether it did.
  readonly keydown: (event: KeyboardEvent) => boolean;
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

  const update = () => {
    const element = field.current;
    const caret = element?.selectionStart ?? 0;
    const mention = element && folder && caret === element.selectionEnd ? mentionAt(element.value, caret) : null;
    if (!mention) {
      if (latest.current) setShown(null);
      return;
    }
    const ask = ++asked.current;
    void model.mentionFiles(folder!).then((entries) => {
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
    element.value = next.text;
    element.setSelectionRange(next.caret, next.caret);
    close();
    apply(next.text);
  };
  const keydown = (event: KeyboardEvent): boolean => {
    const now = latest.current;
    if (!now || composingKey(event) || event.metaKey || event.ctrlKey || event.altKey) return false;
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
            {entry.folder ? <Glyph kind="folder" size={13} /> : <Icon name="doc" size={12} />}
            <span class="chooser-title mono">{basename(entry.path)}{entry.folder ? "/" : ""}</span>
            <span class="spacer" />
            {parent ? <span class="chooser-detail mono">{parent}</span> : null}
          </button>
        );
      })}
    </div>
  ) : null;
  return { update, keydown, open: () => latest.current !== null, close, list };
}
