// The terminal under the panel: the task's own shell in its work folder, drawn
// by xterm.js. Only the user reads and types here; nothing reaches the Lead or
// a role. The screen remounts per task and redraws what the core kept.
// xterm.js is not in the page's first script: `loadXterm` fetches it once,
// soon after start or when a terminal opens first. Its small stylesheet stays
// in the page's own.
import type { Terminal, ITheme } from "@xterm/xterm";
import type { SearchAddon, ISearchOptions } from "@xterm/addon-search";
import "@xterm/xterm/css/xterm.css";
import { useEffect, useRef, useState } from "preact/hooks";
import type { TaskView } from "../../app/taskView";
import { useStore } from "../../app/store";
import { TerminalLink } from "../../app/terminal";
import type { TerminalState } from "../../native/types";
import { Button, CopyButton, Glyph, IconAction } from "../../ui/common";
import { toggleTerminal } from "../../app/pane";
import { composingKey } from "../../ui/sendsOnReturn";
import { finders, type FindAction } from "../thread/FindBar";

let xterm: Promise<[typeof import("@xterm/xterm"), typeof import("@xterm/addon-fit"), typeof import("@xterm/addon-search")]> | null = null;
function loadXterm() {
  // A failed load is tried again next time.
  xterm ??= Promise.all([import("@xterm/xterm"), import("@xterm/addon-fit"), import("@xterm/addon-search")])
    .catch((error) => { xterm = null; throw error; });
  return xterm;
}

// Matches take the conversation find's brass at the strengths screens.css
// gives ::highlight(find) and (find-now), mixed into the sheet, since xterm
// wants #RRGGBB.
function mix(a: string, b: string, amount: number): string {
  const channel = (hex: string, at: number) => parseInt(hex.slice(1 + at * 2, 3 + at * 2), 16);
  return "#" + [0, 1, 2].map((at) => Math.round(channel(a, at) * amount + channel(b, at) * (1 - amount)).toString(16).padStart(2, "0")).join("");
}
function searchOptions(): ISearchOptions {
  const root = getComputedStyle(document.documentElement);
  const sheet = root.getPropertyValue("--sheet").trim();
  const brass = root.getPropertyValue("--turn").trim();
  return {
    decorations: {
      matchBackground: mix(brass, sheet, 0.28), activeMatchBackground: mix(brass, sheet, 0.75),
      matchOverviewRuler: brass, activeMatchColorOverviewRuler: brass,
    },
  };
}

// Product decision: xterm.js loads two seconds after the page starts, off the
// path to its first frame, so a terminal opened later does not wait for it.
export function prefetchXterm(): void {
  setTimeout(() => void loadXterm().catch(() => {}), 2000);
}

const encoder = new TextEncoder();
const dark = typeof matchMedia === "function" ? matchMedia("(prefers-color-scheme: dark)") : null;

// Product decision: ink on the sheet, the app's own red, green and brass for the
// ANSI colors, and no blinking cursor, so an idle terminal draws nothing. Text
// keeps 4.5:1 against the sheet: xterm darkens or lightens a color that falls
// short, and panel.css draws dim text in the default color (xterm halves the
// floor for dim).
function theme(): ITheme {
  const root = getComputedStyle(document.documentElement);
  const token = (name: string) => root.getPropertyValue(name).trim();
  const ink = token("--ink");
  const night = dark?.matches === true;
  const ansi = night
    ? { black: "#5A5B5F", yellow: "#D9B26B", blue: "#6AA0F0", magenta: "#A371F7", cyan: "#5BBFC7", white: "#ECECEA" }
    : { black: "#18191C", yellow: "#A2742A", blue: "#2F6FBF", magenta: "#7A5AC8", cyan: "#2A8A93", white: "#8A8B8E" };
  const red = token("--red");
  const green = token("--added");
  return {
    background: token("--sheet"),
    foreground: ink,
    cursor: ink,
    cursorAccent: token("--sheet"),
    selectionBackground: `${ink}33`,
    red,
    green,
    ...ansi,
    brightBlack: night ? "#8A8B8E" : "#6B7079",
    brightRed: red,
    brightGreen: green,
    brightYellow: ansi.yellow,
    brightBlue: ansi.blue,
    brightMagenta: ansi.magenta,
    brightCyan: ansi.cyan,
    brightWhite: night ? "#FFFFFF" : "#5C5C5C",
  };
}

export function TerminalView({ view, below }: { view: TaskView; below: boolean }) {
  const task = view.id;
  const branch = useStore(view.store, (s) => s.workspace?.branch ?? "");
  const session = useStore(view.store, (s) => s.control?.session ?? null);
  // The view reattaches under a new session when the window shows again; the
  // shell and its screen carry on.
  const current = useRef(session);
  current.current = session;
  const has = session !== null;
  const host = useRef<HTMLDivElement>(null);
  const link = useRef<TerminalLink | null>(null);
  const [state, setState] = useState<TerminalState | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [truncated, setTruncated] = useState(false);
  const [loadAttempt, setLoadAttempt] = useState(0);
  const pane = useRef<HTMLElement>(null);
  const searcher = useRef<{ term: Terminal; search: SearchAddon } | null>(null);
  const field = useRef<HTMLInputElement>(null);
  const [finding, setFinding] = useState(false);
  const [query, setQuery] = useState("");
  const [count, setCount] = useState({ current: -1, total: 0 });
  const look = (text: string, step: 1 | -1, incremental = false) => {
    const found = searcher.current;
    if (!found) return;
    if (!text) { found.search.clearDecorations(); setCount({ current: -1, total: 0 }); return; }
    const options = { ...searchOptions(), incremental };
    if (step > 0) found.search.findNext(text, options); else found.search.findPrevious(text, options);
  };
  const closeFind = () => {
    searcher.current?.search.clearDecorations();
    setFinding(false);
    searcher.current?.term.focus();
  };
  // Edit › Find while the keyboard is in this terminal searches its screen and
  // scrollback instead of the conversation.
  const finder = useRef<(action: FindAction) => void>(() => {});
  finder.current = (action) => {
    if (action === "selection") {
      const selected = searcher.current?.term.getSelection().trim();
      if (selected) { setQuery(selected); look(selected, 1); }
      action = "show";
    }
    if (action === "show" || !finding) {
      setFinding(true);
      requestAnimationFrame(() => { field.current?.focus(); field.current?.select(); });
      return;
    }
    look(query, action === "previous" ? -1 : 1);
  };
  useEffect(() => {
    const entry = { focused: () => false, keyboard: () => pane.current?.contains(document.activeElement) === true, act: (action: FindAction) => finder.current(action) };
    finders.add(entry);
    return () => void finders.delete(entry);
  }, []);
  useEffect(() => {
    const element = host.current;
    if (!element || !has) return;
    setState(null);
    setError(null);
    setTruncated(false);
    let gone = false;
    let term: Terminal | null = null;
    let observer: ResizeObserver | null = null;
    const repaint = () => { if (term) term.options.theme = theme(); };
    void (async () => {
      const mono = getComputedStyle(document.documentElement).getPropertyValue("--mono").trim();
      // xterm measures its cell once, so the font must be ready first.
      const font = document.fonts.load(`12px ${mono}`).catch(() => []);
      const [[{ Terminal }, { FitAddon }, { SearchAddon }]] = await Promise.all([loadXterm(), font]);
      const session = current.current;
      if (gone || session === null) return;
      term = new Terminal({
        // Shell prompts draw their icons from a Nerd Font. The user's own one
        // fills those glyphs before the Korean font, whose private-use glyphs
        // differ, while the system mono font keeps the cell size.
        fontFamily: mono.replace(/^(ui-monospace, "SF Mono", Menlo),/, '$1, "MesloLGS NF", "Symbols Nerd Font Mono",'),
        fontSize: 12,
        lineHeight: 1.4,
        cursorBlink: false,
        minimumContrastRatio: 4.5,
        scrollback: 5000,
        theme: theme(),
        // The search addon lights its matches through xterm's decoration API,
        // which xterm still marks proposed.
        allowProposedApi: true,
      });
      const fit = new FitAddon();
      term.loadAddon(fit);
      const search = new SearchAddon();
      term.loadAddon(search);
      search.onDidChangeResults(({ resultIndex, resultCount }) => setCount({ current: resultIndex, total: resultCount }));
      searcher.current = { term, search };
      term.open(element);
      fit.fit();
      const shown = term;
      const next = new TerminalLink(task, session, {
        write: (bytes, done) => shown.write(bytes, done),
        reset: lost => { shown.reset(); setTruncated(lost); },
        show: (value, message) => { setState(value); setError(message); },
      }, { columns: shown.cols, rows: shown.rows }, undefined, undefined,
        (linked) => view.store.state.connected && view.store.state.control?.session === linked);
      shown.onData((text) => next.input(encoder.encode(text)));
      shown.onBinary((text) => next.input(Uint8Array.from(text, c => c.charCodeAt(0))));
      let frame = 0;
      observer = new ResizeObserver(() => {
        cancelAnimationFrame(frame);
        frame = requestAnimationFrame(() => {
          if (gone || element.clientWidth === 0) return;
          fit.fit();
          void next.resize({ columns: shown.cols, rows: shown.rows });
        });
      });
      observer.observe(element);
      dark?.addEventListener("change", repaint);
      shown.focus();
      link.current = next;
      void next.start();
    })().catch(reason => {
      if (!gone) setError("Couldn't load the terminal. " + (reason instanceof Error ? reason.message : String(reason)));
    });
    return () => {
      gone = true;
      link.current?.stop();
      link.current = null;
      observer?.disconnect();
      dark?.removeEventListener("change", repaint);
      searcher.current = null;
      term?.dispose();
    };
  }, [task, has, loadAttempt]);
  useEffect(() => {
    if (session !== null) link.current?.rejoin(session);
  }, [session]);
  const ended = state !== null && !state.running;
  return (
    <section class={`terminal-pane${below ? " below" : ""}`} aria-label="Terminal" ref={pane}>
      <div class="terminal-head">
        <Glyph kind="terminal" size={14} />
        <span class="terminal-title">Terminal</span>
        {branch ? <span class="terminal-branch">{branch}</span> : null}
        <span class="terminal-private" data-tip="The team never sees this terminal">Only you</span>
        <IconAction icon="xmark" title="Hide terminal ⌃`" onClick={() => toggleTerminal(view.panel)} />
      </div>
      {finding ? (
        <div class="find-bar" role="search">
          <input
            ref={field}
            type="search"
            placeholder="Find in terminal"
            spellcheck={false}
            value={query}
            onInput={(event) => { setQuery(event.currentTarget.value); look(event.currentTarget.value, 1, true); }}
            onKeyDown={(event) => {
              if (composingKey(event)) return;
              if (event.key === "Enter") { event.preventDefault(); look(query, event.shiftKey ? -1 : 1); }
              else if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); closeFind(); }
            }}
          />
          <span class="find-count" role="status">
            {query ? (count.total ? `${count.current >= 0 ? `${count.current + 1} of ` : ""}${count.total}` : "No results") : ""}
          </span>
        </div>
      ) : null}
      {truncated && (
        <div class="terminal-note" role="status">
          <span class="terminal-note-text">Some earlier output was dropped.</span>
          <IconAction icon="xmark" title="Dismiss" onClick={() => setTruncated(false)} />
        </div>
      )}
      <div class="terminal-screen" ref={host} />
      {ended || error !== null ? (
        <div class="terminal-note">
          <span class="terminal-note-text selectable">{error ?? state?.error ?? endLine(state)}</span>
          <CopyButton text={() => error ?? state?.error ?? endLine(state)} />
          <Button tactile="ghost" class="terminal-action" onClick={() => {
            if (link.current) void link.current.recover();
            else setLoadAttempt(n => n + 1);
          }}>
            {error !== null && !ended ? "Try again" : "Restart"}
          </Button>
        </div>
      ) : null}
    </section>
  );
}

function endLine(state: TerminalState | null): string {
  if (state?.signal != null) return `Shell stopped by signal ${state.signal}`;
  if (state?.exit_code != null) return `Shell exited with code ${state.exit_code}`;
  return "Shell exited";
}
