// The island: one black shape at the window's top center. Quiet, it is the B
// on a task's screen. It grows with another task that needs the user or just
// finished, shrinks back after a finish, and a press goes to that task.
// Answers stay on the sheet.
import { useEffect, useState } from "preact/hooks";
import type { AppModel } from "../app/model";
import { useStore } from "../app/store";
import { rowTitle } from "../app/text";
import type { TaskNotificationState } from "../native/types";
import { Icon, TurnDot } from "../ui/common";
import { ProductMark } from "../ui/ProductMark";
import { RoleTile } from "../ui/RoleTile";

// Product decision: the header title stops 14pt short of the island, at any width.
export const ISLAND_CLEARANCE = 14;
// Product decision: a finish stays six seconds.
const FINISH_SHOWN = 6000;

export function Island({ model, quiet }: { model: AppModel; quiet: boolean }) {
  const home = useStore(model.store, (s) => s.home);
  const selected = useStore(model.store, (s) => s.selected);
  const [seen, setSeen] = useState<ReadonlySet<number>>(new Set());
  // The pill or the quiet mark, whichever is shown.
  const [shape, setShape] = useState<HTMLElement | null>(null);
  const rows = (home?.notification_tasks ?? []).filter((row) => {
    if (row.id === selected) return false;
    // A failure calls; a task the user stopped keeps only its dot in the sidebar.
    switch (row.status?.kind) {
      case "response_needed": return true;
      case "stopped": return row.status.reason === "error";
      case "done": return !seen.has(row.id);
      default: return false;
    }
  });
  // What needs the user comes before a finish.
  const first = rows.find((row) => row.status?.kind !== "done") ?? rows[0];
  useEffect(() => {
    if (!first || first.status?.kind !== "done") return;
    const id = first.id;
    const timer = setTimeout(() => setSeen((ids) => new Set(ids).add(id)), FINISH_SHOWN);
    return () => clearTimeout(timer);
  }, [first?.id, first?.status?.kind]);
  // Where the island starts, from the window's left edge, for the header title.
  // Measured when the shape appears or changes size, not on every redraw.
  useEffect(() => {
    const place = () => {
      const width = shape ? shape.getBoundingClientRect().width : 0;
      document.documentElement.style.setProperty("--island-half", `${width / 2 + ISLAND_CLEARANCE}px`);
    };
    place();
    if (!shape) return;
    const observer = new ResizeObserver(place);
    observer.observe(shape);
    return () => observer.disconnect();
  }, [shape]);
  const open = (row: TaskNotificationState) => {
    setSeen((ids) => new Set(ids).add(row.id));
    model.openNotificationTask(row.id);
  };
  if (first) {
    const done = first.status?.kind === "done";
    const note = done ? "Finished" : first.status?.kind === "stopped" ? "Failed"
      : first.status?.reason === "limit" ? "At its limit" : `${first.requesting_role?.name ?? "Lead"} asks`;
    return (
      <div class="island-layer">
        <button type="button" ref={setShape} class={`island pill${done ? " done" : ""}`} onClick={() => open(first)}>
          {done ? <span class="island-check"><Icon name="checkmark" size={10} weight={1.2} /></span>
            : <RoleTile symbol={first.requesting_role?.symbol ?? "compass"} size={20} solid />}
          <span class="island-title">{rowTitle(first)}</span>
          <span class="island-note">{note}</span>
          {rows.length > 1 ? <span class="island-note">+{rows.length - 1}</span> : null}
          {done ? null : <TurnDot size={6} />}
        </button>
      </div>
    );
  }
  if (!quiet) return null;
  return (
    <div class="island-layer">
      <div ref={setShape} class="island quiet" aria-label="Bremen"><span class="island-mark"><ProductMark fill="var(--brass-fill)" /></span></div>
    </div>
  );
}
