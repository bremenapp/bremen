// Every pick opens this popover instead of a system menu: an optional filter,
// sections of rows, and the current row on the selection fill with an ink
// check. ↑↓ move, ↩ picks, esc closes. ⌘K opens it as a palette: a larger
// field, menu shortcuts at the row ends, ⌘↩ for a row's second action and a
// line of keys under the rows. Action menus (…) and right-click menus
// stay system menus (ui/menu.ts).
import type { ComponentChildren } from "preact";
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "preact/hooks";
import { modelTitle, sameModel } from "../app/format";
import { type WaitingModel } from "../app/model";
import { providers } from "../app/usage";
import { Store, useStore } from "../app/store";
import type { ModelCapability } from "../native/types";
import { Button, Icon, ProviderMark, type Tactile } from "./common";
import { composingKey } from "./sendsOnReturn";

export interface Choice {
  readonly id: string;
  readonly title: string;
  readonly folder?: string;
  // Quiet text at the end of the row: a commit age, a path, a reason.
  readonly detail?: string;
  // A small tag after the title, such as "default".
  readonly tag?: string;
  readonly mono?: boolean;
  // A provider dot before the title.
  readonly provider?: string;
  readonly selected?: boolean;
  // Bremen's recommendation is brass.
  readonly recommended?: boolean;
  // A row shown but not pickable; the detail says why.
  readonly enabled?: boolean;
  // Greyed like a row that can't be picked, yet picking it still runs `pick`:
  // a model waiting for a newer CLI, whose pick asks for the update.
  readonly dimmed?: boolean;
  // A mark before the title: a role tile or the team glyph.
  readonly leading?: ComponentChildren;
  // Quiet text right after the title, cut off with an ellipsis when long.
  readonly note?: string;
  // A quiet line under the title that wraps, such as what a role does.
  readonly description?: string;
  // Content at the end of the row, before the check.
  readonly trailing?: ComponentChildren;
  // Auto's plate: a taller row with the note under the title.
  readonly plate?: boolean;
  // The menu shortcut for the same action, at the end of the row.
  readonly shortcut?: string;
  // An item can disappear while the list is open.
  readonly available?: () => boolean;
  readonly pick: () => void;
  // ⌘↩ on the row: the task in Split View.
  readonly alt?: () => void;
}
export interface ChoiceSection {
  readonly title?: string;
  readonly choices: readonly Choice[];
}

// Keep IDs for keyboard navigation, but build only the rows in view.
type Search = (words: string) => {
  title?: string;
  choices: readonly { id: string; build: () => Choice }[];
};

interface Open {
  // Each list shown gets its own, so it starts without the search text, row
  // or place of the list before it, as Pick a saved team after ⌘K's "team".
  readonly serial: number;
  readonly anchor: DOMRect;
  readonly width: number;
  readonly sections: readonly ChoiceSection[];
  readonly loadSearch?: () => Promise<Search>;
  readonly filterPrompt: string;
  readonly emptyMessage: string;
  // The filter shows however short the list is.
  readonly filter?: boolean;
  // ⌘K: the field on top with esc, and the keys under the rows.
  readonly palette?: boolean;
  // Under the rows, below a rule: controls that change the pick without
  // closing the list, such as the Team tab's effort.
  readonly footer?: ComponentChildren;
}
export const popover = new Store<{ open: Open | null }>({ open: null });
let opened = 0;
// The control that had the keyboard when the chooser opened. Closing gives it
// back, unless what was picked moved the keyboard (an opened task's message box).
let returnTo: HTMLElement | null = null;
const close = () => {
  popover.set({ open: null });
  const back = returnTo;
  returnTo = null;
  requestAnimationFrame(() => {
    const now = document.activeElement;
    if ((!now || now === document.body) && back?.isConnected) back.focus();
  });
};
// Whether a chooser is open, so keys meant for the list stay there.
export const chooserOpen = (): boolean => popover.state.open !== null;

type Show = {
  loadSearch?: Open["loadSearch"];
  width?: number; sections: readonly ChoiceSection[]; filterPrompt?: string; emptyMessage?: string; filter?: boolean; palette?: boolean;
  footer?: ComponentChildren;
};
// Where the last list opened, for a pick that opens a second list in its place.
let lastAnchor: { anchor: DOMRect; width: number } | null = null;
function show(anchor: DOMRect, o: Show): void {
  if (!popover.state.open) returnTo = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  lastAnchor = { anchor, width: o.width ?? 260 };
  popover.set({
    open: {
      serial: ++opened, anchor, loadSearch: o.loadSearch, width: o.width ?? 260, sections: o.sections, filter: o.filter, palette: o.palette, footer: o.footer,
      filterPrompt: o.filterPrompt ?? "Filter", emptyMessage: o.emptyMessage ?? "No options available",
    },
  });
}

// A pick that leads to more choices (New task's One role…) opens them where
// the list it came from was.
export function openNext(o: Show): void {
  if (lastAnchor) show(lastAnchor.anchor, { width: lastAnchor.width, ...o });
}

// Product decision: without a button the chooser hangs 46pt from the window's
// top, centred, just under the screen bar's title; ⌘K's palette hangs 120pt down.
export function openChooser(o: Show & { width: number }): void {
  show(new DOMRect(Math.max(8, (window.innerWidth - o.width) / 2), o.palette ? 114 : 46, o.width, 0), o);
}

// The chooser under a control that opens it without a click, as ⌘K opens a
// Team tab chip.
export function openUnder(element: HTMLElement, o: Show): void {
  show(element.getBoundingClientRect(), o);
}

// A button that opens the chooser under itself.
export function Chooser(props: {
  width?: number;
  tactile?: Tactile;
  // A filter field appears once the list is long enough to need one.
  filterPrompt?: string;
  emptyMessage?: string;
  disabled?: boolean;
  label?: string;
  sections: () => readonly ChoiceSection[];
  footer?: ComponentChildren;
  children: ComponentChildren;
}) {
  return (
    <Button
      tactile={props.tactile ?? "row"}
      class="chooser-button"
      disabled={props.disabled}
      aria-label={props.label}
      aria-haspopup="listbox"
      onClick={(event) => {
        show((event.currentTarget as HTMLElement).getBoundingClientRect(), { ...props, sections: props.sections() });
      }}
    >
      {props.children}
    </Button>
  );
}

// Product decision: a saved folder that is gone stays in the list; picking it
// asks where it went (Locate), since it can't be used where it was.
export function folderChoice(path: string, title: string, missing: boolean, pick: () => void, locate: () => void): Choice {
  return { id: path, title, ...(missing ? { detail: "Locate…", pick: locate } : { pick }) };
}

// Models grouped by provider and account, in the order every model list uses.
// `problem` names what keeps an account from running, as "Signed out"; its
// models stay listed but greyed, with that name at the end of each row.
// `waiting` models follow their account's models, greyed, with their reason
// under the title.
export function modelSections(
  capabilities: readonly ModelCapability[], checked: ModelCapability["model"] | null | undefined,
  choose: (capability: ModelCapability) => void,
  problem: (provider: string, account: string) => string | null = () => null,
  waiting: readonly WaitingModel[] = [],
): ChoiceSection[] {
  const keys: [string, string][] = [];
  for (const m of [...capabilities.map((c) => c.model), ...waiting.map((w) => w.model)]) {
    if (!keys.some(([p, a]) => p === m.provider && a === m.account)) keys.push([m.provider, m.account]);
  }
  keys.sort((x, y) => providers.order(x[0]) - providers.order(y[0]) || x[1].localeCompare(y[1]));
  return keys.map(([provider, account]) => {
    const items = capabilities.filter((c) => c.model.provider === provider && c.model.account === account);
    const several = keys.filter(([p]) => p === provider).length > 1;
    const name = providers.name(provider);
    const broken = problem(provider, account);
    return {
      title: several ? `${name} · ${items[0]?.account_label ?? "Default"}` : name,
      choices: items.map((capability): Choice => ({
        id: `${provider}/${account}/${capability.model.model}`,
        title: modelTitle(capability.model.model),
        provider,
        selected: sameModel(checked, capability.model),
        ...(broken ? { enabled: false, detail: broken } : {}),
        pick: () => choose(capability),
      })).concat(waiting
        .filter((w) => w.model.provider === provider && w.model.account === account
          && !items.some((c) => c.model.model === w.model.model))
        .map((w): Choice => ({
          id: `${provider}/${account}/${w.model.model}/waiting`,
          title: modelTitle(w.model.model),
          provider,
          description: w.reason,
          ...(w.update ? { dimmed: true, trailing: <span class="chooser-update">Update</span>, pick: w.update } : { enabled: false, pick: () => {} }),
        }))),
    };
  });
}

// Draw broad palette matches a page at a time. Arrow keys still use the full list.
const RESULT_PAGE = 50;
const FILTER_FROM = 8;
const MAX_ROWS_HEIGHT = 360;
// Product decision: below this many pixels of rows, the list opens above the button instead.
const MIN_ROWS_HEIGHT = 200;

// Drawn once at the root of the window; shows the chooser that is open.
export function ChooserHost() {
  const open = useStore(popover, (s) => s.open);
  if (!open) return null;
  return (
    <div class="popover-layer" onMouseDown={(event) => { if (event.target === event.currentTarget) close(); }}>
      <ChoiceList key={open.serial} open={open} />
    </div>
  );
}

function ChoiceList({ open }: { open: Open }) {
  const [query, setQuery] = useState("");
  const [limit, setLimit] = useState(RESULT_PAGE);
  const [extra, setExtra] = useState<{ search?: Search; error?: boolean }>({});
  const started = useRef(false);
  function loadOlder() {
    if (!open.loadSearch || !query.trim() || started.current) return;
    started.current = true;
    void open.loadSearch().then((search) => setExtra({ search }), () => setExtra({ error: true }));
  }
  useEffect(loadOlder, [query, open]);
  const filters = open.filter === true || open.sections.reduce((n, s) => n + s.choices.length, 0) >= FILTER_FROM;
  const words = query.trim().toLowerCase();
  const searchingOlder = words && open.loadSearch && !extra.search;
  const [removed, setRemoved] = useState<readonly string[]>([]);
  const results = useMemo(() => {
    const section = words ? extra.search?.(words) : undefined;
    return section && removed.length ? { ...section, choices: section.choices.filter(c => !removed.includes(c.id)) } : section;
  }, [words, extra, removed]);
  const shown = useMemo(() => {
    if (!words && !removed.length) return open.sections;
    const sections: ChoiceSection[] = open.sections
      .map((section) => ({ ...section, choices: section.choices.filter(c => !removed.includes(c.id) && (c.title.toLowerCase().includes(words) || c.folder?.toLowerCase().includes(words))) }))
      .filter((section) => section.choices.length > 0);
    if (results?.choices.length) sections.push({
      title: results.title, choices: results.choices.slice(0, limit).map(row => row.build()),
    });
    return sections;
  }, [open, words, results, removed, limit]);
  const pickable = shown.flatMap((s) => s.choices).filter((c) => c.enabled !== false);
  const [selectedId, setActive] = useState<string | undefined>(
    () => (pickable.find((c) => c.selected) ?? pickable[0])?.id,
  );
  // Loading older matches must not move the keyboard to another task.
  const active = selectedId && pickable.some(c => c.id === selectedId) ? selectedId : pickable[0]?.id;
  const more = results && results.choices.length > limit;
  const list = useRef<HTMLDivElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const rowsRef = useRef<HTMLDivElement>(null);
  // The keyboard stays in the filter or the list while ↑↓ move the active row,
  // so VoiceOver hears that row through aria-activedescendant.
  const uid = useId();
  const rowId = (id: string) => `${uid}-${encodeURIComponent(id)}`;
  const activeId = active === undefined ? undefined : rowId(active);
  // Under the button, so it never covers what is above the button; a long list
  // scrolls in the room below. Above only when that room is too short.
  const [top, setTop] = useState(open.anchor.bottom + 6);
  const [rowsHeight, setRowsHeight] = useState(MAX_ROWS_HEIGHT);
  useLayoutEffect(() => {
    const height = list.current?.getBoundingClientRect().height ?? 0;
    const rows = rowsRef.current?.offsetHeight ?? 0;
    const overflow = open.anchor.bottom + 6 + height - (window.innerHeight - 8);
    if (overflow > 0) {
      if (rows - overflow >= MIN_ROWS_HEIGHT) setRowsHeight(rows - overflow);
      else setTop(Math.max(8, open.anchor.top - 6 - height));
    }
    (field.current ?? rowsRef.current)?.focus();
  }, []);
  // The current choice is in view when the list opens, and the keyboard's or
  // filter's row stays in view; a row the pointer is on is already visible.
  const reveal = useRef(true);
  useEffect(() => {
    if (!reveal.current || active === undefined) return;
    reveal.current = false;
    list.current?.querySelector(`[data-choice="${CSS.escape(active)}"]`)?.scrollIntoView({ block: "nearest" });
  }, [active, query]);
  const choose = (choice: Choice | undefined, alternate = false) => {
    if (!choice) return;
    if (choice.available && !choice.available()) {
      setRemoved(ids => [...ids, choice.id]);
      field.current?.focus();
      return;
    }
    // The opener has the keyboard before the pick runs, so a dialog the pick
    // opens returns to it, and a pick that moves the keyboard still wins.
    const back = returnTo;
    close();
    if (back?.isConnected) back.focus();
    if (alternate && choice.alt) choice.alt();
    else choice.pick();
  };
  const keys = (event: KeyboardEvent) => {
    if (composingKey(event)) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const ids = pickable.map(c => c.id);
      if (ids.length === 0) return;
      // Tab can focus an option directly. Arrows resume list navigation.
      if (event.target instanceof HTMLButtonElement) (field.current ?? rowsRef.current)?.focus();
      const step = event.key === "ArrowDown" ? 1 : -1;
      reveal.current = true;
      const index = active === undefined ? (step > 0 ? -1 : ids.length) : ids.indexOf(active);
      const next = index + step;
      if (more && (next < 0 || next === ids.length)) {
        // Wrap upward to the last result, or step into the next page.
        const at = next < 0 ? results.choices.length - 1 : limit;
        setLimit(at + RESULT_PAGE);
        setActive(results.choices[at]!.id);
      } else {
        setActive(ids[(next + ids.length) % ids.length]);
      }
    } else if (event.key === "Enter") {
      if (event.target instanceof HTMLButtonElement && !event.target.matches("[role=option]")) return;
      event.preventDefault();
      const choice = pickable.find((c) => c.id === active);
      choose(choice, event.metaKey);
    } else if (event.key === "Escape") {
      event.preventDefault();
      close();
    }
  };
  // Starts at the button's left edge, as a menu does; ends at its right edge
  // when that would leave the window.
  const left = open.anchor.left + open.width <= window.innerWidth - 8
    ? open.anchor.left
    : Math.max(8, open.anchor.right - open.width);
  return (
    <div class={`chooser${open.palette ? " palette" : ""}`} style={{ left, top, width: open.width }} onKeyDown={keys} ref={list}>
      {filters ? (
        <label class="chooser-filter">
          <Icon name="magnifier" size={open.palette ? 13 : 11} />
          <input ref={field} value={query} placeholder={open.filterPrompt} onInput={(e) => {
            reveal.current = true;
            setActive(undefined);
            setQuery(e.currentTarget.value);
            setLimit(RESULT_PAGE);
          }}
            role="combobox" aria-expanded aria-controls={`${uid}-rows`} aria-activedescendant={activeId} aria-label={open.filterPrompt} />
          {open.palette ? <span class="palette-key">esc</span> : null}
        </label>
      ) : null}
      <div class="chooser-rows" ref={rowsRef} style={{ maxHeight: rowsHeight }} id={`${uid}-rows`} role="listbox" tabIndex={-1}
        onScroll={({ currentTarget: rows }) => {
          if (more && rows.scrollTop + rows.clientHeight >= rows.scrollHeight - 1) setLimit(limit + RESULT_PAGE);
        }}
        aria-activedescendant={filters ? undefined : activeId}>
        {shown.map((section, index) => (
          <div key={section.title ?? index}>
            {section.title ? <div class="chooser-section">{section.title}</div> : index > 0 ? <div class="chooser-rule" /> : null}
            {section.choices.map((choice) => {
              const row = `chooser-row${choice.id === active ? " active" : ""}${choice.plate ? " plate" : ""}${choice.description ? " described" : ""}${choice.dimmed ? " dimmed" : ""}`;
              const check = <span class="chooser-check" style={{ opacity: choice.selected ? 1 : 0 }}><Icon name="checkmark" size={10} /></span>;
              const body = choice.plate ? (
                <>
                  <span class="chooser-stack">
                    <span class="chooser-title plate-word">{choice.title}</span>
                    {choice.note ? <span class="plate-note">{choice.note}</span> : null}
                  </span>
                  <span class="spacer" />
                  {check}
                </>
              ) : (
                <>
                  {choice.leading ?? null}
                  {choice.provider ? <ProviderMark provider={choice.provider} size={6} /> : null}
                  {choice.description ? (
                    <span class="chooser-stack">
                      <span class="chooser-title">{choice.title}</span>
                      <span class="chooser-description">{choice.description}</span>
                    </span>
                  ) : <span class={`chooser-title${choice.mono ? " mono" : ""}${choice.recommended ? " recommended" : ""}`}>{choice.title}</span>}
                  {choice.note ? <span class="chooser-note">{choice.note}</span> : null}
                  {choice.tag ? <span class="chooser-tag">{choice.tag}</span> : null}
                  <span class="spacer" />
                  {choice.detail ? <span class="chooser-detail">{choice.detail}</span> : null}
                  {choice.trailing ?? null}
                  {choice.shortcut ? <span class="palette-key">{choice.shortcut}</span> : null}
                  {open.palette ? null : check}
                </>
              );
              return (
                <button
                  type="button"
                  key={choice.id}
                  role="option"
                  id={rowId(choice.id)}
                  aria-selected={choice.selected === true}
                  data-choice={choice.id}
                  disabled={choice.enabled === false}
                  class={choice.plate ? `${row} auto-plate` : row}
                  onFocus={() => setActive(choice.id)}
                  onMouseEnter={() => {
                    if (choice.enabled !== false && !document.activeElement?.matches("[role=option]")) setActive(choice.id);
                  }}
                  onClick={() => choose(choice)}
                >
                  {body}
                </button>
              );
            })}
          </div>
        ))}
        {shown.length === 0 && !searchingOlder
          ? <div class="chooser-empty">{query ? "No matches" : open.emptyMessage}</div> : null}
      </div>
      {searchingOlder ? (
        <div class="chooser-empty" role="status">
          {extra.error ? <>Couldn’t search older tasks{" "}
            <Button tactile="ghost" onClick={() => {
              started.current = false;
              setExtra({});
              field.current?.focus();
              loadOlder();
            }}>Retry</Button>
          </> : "Searching older tasks…"}
        </div>
      ) : null}
      {open.footer ? <div class="chooser-foot">{open.footer}</div> : null}
      {open.palette ? (
        <div class="palette-foot" aria-hidden="true">
          <span>↑↓</span><span>↩ open</span>
          {pickable.some((c) => c.alt) ? <span>⌘↩ open in Split View</span> : null}
        </div>
      ) : null}
    </div>
  );
}
