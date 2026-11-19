// Which thread items are drawn. A long task keeps only the items near the
// view in the page; spacers stand in for the rest, sized from heights the
// items had when they were drawn, or from their average before that.

// Product decision: items within 600pt above or below the view are drawn,
// so scrolling meets drawn rows. A task first draws only its last screen and
// widens a few frames later.
export const OVERSCAN = 600;

// Before any item of the task is measured.
const FIRST_GUESS = 400;

// Items [start, end) of the thread.
export interface Span {
  readonly start: number;
  readonly end: number;
}

// Each item's height with the gap after it, by entry ID, for the column width
// they were measured at.
export class RowHeights {
  private heights = new Map<string, number>();
  private sum = 0;
  private width = 0;

  // A new column width changes every row's height.
  fit(width: number): void {
    if (width === this.width) return;
    this.width = width;
    this.heights.clear();
    this.sum = 0;
  }

  set(id: string, height: number): void {
    this.sum += height - (this.heights.get(id) ?? 0);
    this.heights.set(id, height);
  }

  get(id: string): number {
    return this.heights.get(id) ?? (this.heights.size ? this.sum / this.heights.size : FIRST_GUESS);
  }

  // Where each item starts, from the first item's top; the last value is the end.
  tops(ids: readonly string[]): number[] {
    const tops = [0];
    for (const id of ids) tops.push(tops.at(-1)! + this.get(id));
    return tops;
  }
}

// The items that reach into [from, to), at least one. `tops` comes from `RowHeights.tops`.
export function spanOf(tops: readonly number[], from: number, to: number): Span {
  const count = tops.length - 1;
  if (count <= 0) return { start: 0, end: 0 };
  let start = 0;
  while (start < count - 1 && tops[start + 1]! <= from) start++;
  let end = start + 1;
  while (end < count && tops[end]! < to) end++;
  return { start, end };
}

// The last items that fill `height`, for a thread opening at its end.
export function lastSpan(tops: readonly number[], height: number): Span {
  const count = tops.length - 1;
  return spanOf(tops, tops[count]! - height, tops[count]!);
}

export function union(a: Span, b: Span): Span {
  return { start: Math.min(a.start, b.start), end: Math.max(a.end, b.end) };
}

export function sameSpan(a: Span, b: Span): boolean {
  return a.start === b.start && a.end === b.end;
}

// Tab past the last drawn row, or Shift-Tab past the first, draws this many
// more rows on that side, so the keyboard reaches every loaded item.
// Product decision: four rows at a time.
export const TAB_ROWS = 4;
export function tabSpan(span: Span, total: number, back: boolean): Span | null {
  if (back) return span.start > 0 ? { start: Math.max(span.start - TAB_ROWS, 0), end: span.end } : null;
  return span.end < total ? { start: span.start, end: Math.min(span.end + TAB_ROWS, total) } : null;
}

// After Tab drew more rows: move to the control found in them, draw further
// when they hold none, or leave the thread once the loaded items end.
export function tabNext(span: Span, total: number, back: boolean, found: boolean): "focus" | "leave" | Span {
  if (found) return "focus";
  return tabSpan(span, total, back) ?? "leave";
}
