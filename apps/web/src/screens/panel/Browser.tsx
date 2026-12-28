// The project's browser in a task's column (E33, E34): its controls, a line
// saying whose browser it is and which role uses it, then the page. The page
// is the shell's web view, laid over the box this column keeps for it; the
// page reaches none of Bremen's commands. While a layer of this page overlaps
// the box, the box shows a picture of the browser and the web view hides.
// In split view a project's browser shows in one pane: the focused one.
import { useLayoutEffect, useRef, useState } from "preact/hooks";
import { basename } from "../../app/format";
import { browsers, browserFor, DESKTOP_WIDTH, overlapped, watchLayers } from "../../app/browser";
import { useStore } from "../../app/store";
import type { TaskView } from "../../app/taskView";
import { rowTitle } from "../../app/text";
import { native, type BrowserState } from "../../native/host";
import { RoleTile } from "../../ui/RoleTile";
import { Button, Glyph, Icon } from "../../ui/common";
import { composingKey } from "../../ui/sendsOnReturn";

export function BrowserColumn({ view }: { view: TaskView }) {
  const model = view.app;
  const project = useStore(model.store, (s) => model.taskRow(view.id, s)?.project);
  const state = useStore(browsers, () => browserFor(project));
  // Another pane of the same folder may show it; the focused pane wins.
  const focused = useStore(model.store, s => {
    const pane = s.panes[s.focus];
    return pane && model.taskRow(pane.id, s)?.project === project ? pane : undefined;
  });
  const focusedOpen = useStore((focused ?? view).panel, s => s.browser);
  const elsewhere = focused && focused !== view && focusedOpen;
  if (state === null) return <div class="browser-column"><p class="browser-away">Opening the browser…</p></div>;
  if (state.detached) {
    return <div class="browser-column"><p class="browser-away">Showing in its own window. Close that window to bring it back here.</p></div>;
  }
  if (elsewhere) return <div class="browser-column"><p class="browser-away">Showing in the other pane</p></div>;
  return <BrowserView view={view} state={state} />;
}

function BrowserView({ view, state }: { view: TaskView; state: BrowserState }) {
  const model = view.app;
  const label = state.label;
  const crew = useStore(view.store, (s) => s.taskCrew);
  const actingTitle = useStore(model.store, (s) => {
    const task = state.acting?.task;
    if (task === undefined || task === view.id) return null;
    const row = model.taskRow(task, s);
    return row ? rowTitle(row) : null;
  });
  const [typed, setTyped] = useState<string | null>(null);
  const [width, setWidth] = useState(0);
  const page = useRef<HTMLDivElement>(null);
  const picture = useRef<HTMLImageElement>(null);
  usePlace(label, page, picture, setWidth);
  const symbol = state.acting ? crew?.members.find((m) => m.name === state.acting?.role)?.symbol : undefined;
  const zoom = width > 0 ? Math.round(Math.min(1, width / DESKTOP_WIDTH) * 100) : 100;
  let line: string;
  if (state.acting) line = actingTitle ? `${state.acting.role} · in “${actingTitle}”` : `${state.acting.role} is using it`;
  else if (state.paused) line = "Roles stopped";
  else line = state.notice;
  const go = (action: "back" | "forward" | "reload") => void native.browserGo(label, action).catch((error) => model.failed(error));
  return (
    <div class="browser-column">
      <header class="browser-bar">
        <Button tactile="ghost" class="browser-icon" tip="Back" aria-label="Back" onClick={() => go("back")}><Icon name="chevronLeft" size={12} /></Button>
        <Button tactile="ghost" class="browser-icon" tip="Forward" aria-label="Forward" onClick={() => go("forward")}><Icon name="chevronRight" size={12} /></Button>
        <Button tactile="ghost" class="browser-icon" tip="Reload" aria-label="Reload" onClick={() => go("reload")}><Icon name="refresh" size={12} /></Button>
        <label class="browser-address">
          <input value={typed ?? state.url} placeholder="Enter an address" spellcheck={false} aria-label="Address"
            onFocus={(event) => { setTyped(state.url); event.currentTarget.select(); }}
            onBlur={() => setTyped(null)}
            onInput={(event) => setTyped(event.currentTarget.value)}
            onKeyDown={(event) => {
              if (composingKey(event)) return;
              if (event.key === "Enter") {
                event.preventDefault();
                void native.browserGo(label, "address", typed ?? "").catch((error) => model.failed(error));
                event.currentTarget.blur();
              } else if (event.key === "Escape") {
                event.preventDefault();
                event.currentTarget.blur();
              }
            }} />
          <span class="browser-zoom" data-tip="The page is drawn as wide as roles see it, then shrunk to fit">{zoom}%</span>
        </label>
        <Button tactile="ghost" class={`browser-point${state.picking ? " on" : ""}`} aria-pressed={state.picking}
          tip="Point at something and add a note for Lead"
          onClick={() => void native.browserPoint(label, !state.picking).catch((error) => model.failed(error))}>
          <Icon name="magnifier" size={12} />Point
        </Button>
        <Button tactile="ghost" class={`browser-roles${state.paused ? " paused" : ""}`}
          tip={state.paused ? "Let roles use the browser" : "Stop roles in the browser"}
          aria-label={state.paused ? "Let roles use the browser" : "Stop roles in the browser"}
          onClick={() => void native.browserPause(label, !state.paused).catch((error) => model.failed(error))}>
          {symbol ? <RoleTile symbol={symbol} size={12} bare /> : null}
          <Icon name={state.paused ? "play" : "stop"} size={10} />
        </Button>
        <Button tactile="ghost" class="browser-icon" tip="Pop out to its own window" aria-label="Pop out to its own window"
          onClick={() => void native.browserDetach(label).catch((error) => model.failed(error))}>
          <Icon name="external" size={12} />
        </Button>
        <Button tactile="ghost" class="browser-icon" tip="Close browser" aria-label="Close browser"
          onClick={() => view.panel.set({ browser: false })}>
          <Icon name="xmark" size={10} />
        </Button>
      </header>
      <div class="browser-line">
        <Glyph kind="folder" size={14} />
        <span class="browser-owner">{basename(state.project)}’s browser · shared by its tasks</span>
        <span class="browser-acting">
          {state.acting && symbol ? <RoleTile symbol={symbol} size={12} bare /> : null}
          {line}
        </span>
      </div>
      <div class="browser-page" ref={page}>
        <img class="browser-picture" ref={picture} alt="" hidden />
      </div>
    </div>
  );
}

// Keeps the shell's web view over the page box: placed again when the box
// moves or resizes, hidden behind a picture of itself while a layer of the
// page overlaps it, and put out of sight when the column closes.
function usePlace(label: string, page: { current: HTMLDivElement | null }, picture: { current: HTMLImageElement | null },
  setWidth: (width: number) => void) {
  useLayoutEffect(() => {
    const box = page.current;
    const image = picture.current;
    if (!box || !image) return;
    let pending: { key: string } | null = null;
    let placed = "";
    let shown: string | null = null;
    const clearPicture = () => {
      image.hidden = true;
      image.removeAttribute("src");
      if (shown) URL.revokeObjectURL(shown);
      shown = null;
    };
    const place = () => {
      const r = box.getBoundingClientRect();
      setWidth(r.width);
      const rect = [r.left, r.top, r.width, r.height] as const;
      const covered = overlapped(r);
      const key = covered ? "covered" : rect.join();
      if (key === (pending?.key ?? placed)) return;
      // A menu can close and reopen before the first picture arrives.
      const request = { key };
      pending = request;
      placed = "";
      void (async () => {
        if (covered) {
          clearPicture();
          try {
            const bytes = await native.browserPicture(label);
            if (pending !== request) return;
            if (bytes) {
              shown = URL.createObjectURL(new Blob([bytes], { type: "image/jpeg" }));
              image.src = shown;
              await image.decode();
              if (pending === request) image.hidden = false;
            }
          } catch {
            // A missing picture must not leave the web view over the menu.
            if (pending === request) clearPicture();
          }
        }
        if (pending !== request) return;
        await native.browserPlace(label, rect, covered);
        if (pending !== request) return;
        placed = key;
        pending = null;
        if (!covered) clearPicture();
      })().catch(() => {
        // Leave the same bounds eligible for the next layout.
        if (pending === request) pending = null;
      });
    };
    // A pane taking over the browser places it after the old pane parks it.
    const frame = requestAnimationFrame(place);
    const observer = new ResizeObserver(place);
    observer.observe(box);
    window.addEventListener("resize", place);
    const unsubscribe = watchLayers(place);
    return () => {
      pending = null;
      cancelAnimationFrame(frame);
      observer.disconnect();
      window.removeEventListener("resize", place);
      unsubscribe();
      clearPicture();
      // Clearing browsing data may already have destroyed the web view.
      void native.browserPlace(label, null, false).catch(() => {});
    };
  }, [label]);
}
