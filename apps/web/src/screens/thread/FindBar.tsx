// Find in the conversation, from Edit › Find (⌘F, ⌘G, ⇧⌘G, ⌘E). Every match
// is lit, the current one stronger; Return moves on, Escape closes. The web
// view does not answer the system Find menu, so the shell sends its items here.
import type { RefObject } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";
import { composingKey } from "../../ui/sendsOnReturn";

type Action = "show" | "next" | "previous" | "selection";
// One find bar per thread on screen; in split view the focused pane's answers.
const handlers = new Set<{ focused: () => boolean; act: (action: Action) => void }>();
// The shell's Find items arrive here.
export function find(action: Action): void {
  const all = [...handlers];
  (all.find((h) => h.focused()) ?? all[0])?.act(action);
}

// `onShown` hears first, so the thread can draw every row before the search reads them.
export function FindBar({ scope, focused, onShown }: {
  scope: RefObject<HTMLElement>; focused: () => boolean; onShown: (shown: boolean) => void;
}) {
  const [shown, setShownState] = useState(false);
  const setShown = (value: boolean) => {
    onShown(value);
    setShownState(value);
  };
  const [query, setQuery] = useState("");
  const [count, setCount] = useState({ current: -1, total: 0 });
  const field = useRef<HTMLInputElement>(null);
  const matches = useRef<Range[]>([]);
  const current = useRef(-1);

  // WebKit keeps painting a highlight after it is replaced; redrawing the
  // thread's layer clears what no longer matches.
  const repaint = () => {
    const root = scope.current;
    if (!root) return;
    root.style.transform = "translateZ(0)";
    requestAnimationFrame(() => { root.style.transform = ""; });
  };
  const show = () => {
    const range = matches.current[current.current];
    CSS.highlights.set("find-now", new Highlight(...(range ? [range] : [])));
    repaint();
    setCount({ current: current.current, total: matches.current.length });
    if (!range) return;
    const rect = range.getBoundingClientRect();
    const box = scope.current?.parentElement?.getBoundingClientRect();
    if (box && (rect.top < box.top + 40 || rect.bottom > box.bottom - 40)) {
      range.startContainer.parentElement?.scrollIntoView({ block: "center" });
    }
  };
  const search = (text: string) => {
    const words = text.trim().toLocaleLowerCase();
    const found: Range[] = [];
    const root = scope.current;
    if (words && root) {
      const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
      for (let node = walker.nextNode() as Text | null; node; node = walker.nextNode() as Text | null) {
        if (node.parentElement?.closest("svg, button.tactile.ghost")) continue;
        const data = node.data.toLocaleLowerCase();
        for (let at = data.indexOf(words); at >= 0; at = data.indexOf(words, at + words.length)) {
          const range = new Range();
          range.setStart(node, at);
          range.setEnd(node, at + words.length);
          found.push(range);
        }
      }
    }
    matches.current = found;
    CSS.highlights.set("find", new Highlight(...found));
    // Start at the latest match, nearest the end.
    current.current = found.length - 1;
    show();
  };
  const step = (by: number) => {
    const total = matches.current.length;
    if (total === 0) return;
    current.current = (current.current + by + total) % total;
    show();
  };
  const close = () => {
    setShown(false);
    CSS.highlights.delete("find");
    CSS.highlights.delete("find-now");
    repaint();
  };

  const owner = useRef(focused);
  owner.current = focused;
  useEffect(() => {
    const entry = { focused: () => owner.current(), act: (action: Action) => {
      if (action === "selection") {
        const selected = getSelection()?.toString().trim();
        if (selected) {
          setQuery(selected);
          search(selected);
        }
        action = "show";
      }
      if (action === "show" || !shown) {
        setShown(true);
        requestAnimationFrame(() => {
          field.current?.focus();
          field.current?.select();
          search(field.current?.value ?? "");
        });
        return;
      }
      step(action === "previous" ? -1 : 1);
    } };
    handlers.add(entry);
    return () => {
      handlers.delete(entry);
      CSS.highlights.delete("find");
      CSS.highlights.delete("find-now");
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
            step(event.shiftKey ? -1 : 1);
          } else if (event.key === "Escape") {
            event.preventDefault();
            close();
          }
        }}
      />
      <span class="find-count">
        {query.trim() ? (count.total ? `${count.current + 1} of ${count.total}` : "No results") : ""}
      </span>
    </div>
  );
}
