// Where the thread's view goes. WebKit has no scroll anchoring, so anything
// that grows above the rows the reader sees (the loading spinner, an earlier
// page) moves them unless the view moves by the same amount.

export interface Scroller {
  scrollTop: number;
  readonly scrollHeight: number;
  readonly clientHeight: number;
}

// Scrolling within this distance of the start asks for the page before it,
// and of the end of a window short of the latest item, for the page after it.
export const NEAR_START = 300;

export class ThreadScroll {
  // Whether the view keeps to the end as rows arrive.
  following = true;
  // Where the last move put the view, until its scroll event arrives.
  private moved: number | null = null;

  // Moves the view; the scroll event that follows is not the reader's. A move
  // that changes nothing sends no event, so it leaves nothing to wait for.
  move(element: Scroller, top: number): void {
    const from = element.scrollTop;
    element.scrollTop = top;
    this.moved = element.scrollTop === from ? null : element.scrollTop;
  }

  toEnd(element: Scroller): void {
    this.move(element, element.scrollHeight);
  }

  // After a render: keep the end in view, or move by as much as the row at
  // the top of the view moved, so it stays where it was.
  settle(element: Scroller, shift: number): void {
    if (this.following) this.toEnd(element);
    else if (shift !== 0) this.move(element, element.scrollTop + shift);
  }

  // A scroll event. Returns true when the reader moved the view; only that
  // decides whether the view follows the end. The end of a window that stops
  // short of the latest item is not the thread's end.
  scrolled(element: Scroller, hasLater = false): boolean {
    const ours = this.moved !== null && Math.abs(element.scrollTop - this.moved) < 1;
    this.moved = null;
    if (!ours) this.following = !hasLater && atEnd(element);
    return !ours;
  }

  // Whether to ask for the page before the first row: the thread is shorter
  // than the window, or the reader is still near its start.
  wantsEarlier(element: Scroller, hasEarlier: boolean): boolean {
    if (!hasEarlier) return false;
    return element.scrollHeight <= element.clientHeight || (!this.following && element.scrollTop < NEAR_START);
  }

  // Whether to ask for the page after the last row, in a window that stops
  // short of the latest item.
  wantsLater(element: Scroller, hasLater: boolean): boolean {
    return hasLater && element.scrollHeight - element.scrollTop - element.clientHeight < NEAR_START;
  }

  // Whether the rows from `top` down still fill the window, so dropping
  // those above would not make `wantsEarlier` ask for them again.
  fillsFrom(element: Scroller, top: number): boolean {
    return element.scrollHeight - top > element.clientHeight;
  }
}

export function atEnd(element: Scroller): boolean {
  return element.scrollTop + element.clientHeight >= element.scrollHeight - 2;
}
