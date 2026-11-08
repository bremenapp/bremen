import assert from "node:assert/strict";
import { test } from "node:test";
import { NEAR_START, ThreadScroll, type Scroller } from "../src/screens/thread/scroll";

// A scroll view like WebKit's: no scroll anchoring, a clamped scrollTop, and
// a scroll event only when the position changes.
class FakeScroller implements Scroller {
  events = 0;
  private top = 0;
  constructor(public scrollHeight: number, public clientHeight = 600) {}
  get scrollTop(): number { return this.top; }
  set scrollTop(value: number) {
    const next = Math.max(0, Math.min(value, this.scrollHeight - this.clientHeight));
    if (next !== this.top) this.events++;
    this.top = next;
  }
  // The reader scrolls; their event follows.
  readerTo(view: ThreadScroll, top: number): boolean {
    this.scrollTop = top;
    return view.scrolled(this);
  }
  // Delivers the event a move queued, if any.
  deliver(view: ThreadScroll): boolean | null {
    if (this.events === 0) return null;
    this.events = 0;
    return view.scrolled(this);
  }
}

test("the spinner joining above keeps the rows still", () => {
  const view = new ThreadScroll();
  const element = new FakeScroller(4_000);
  assert.equal(element.readerTo(view, 120), true);
  assert.equal(view.following, false);
  // The first row sat at 0; the 28pt spinner pushed it to 28.
  element.scrollHeight += 28;
  view.settle(element, 28);
  assert.equal(element.scrollTop, 148);
  // That move is not the reader's scroll.
  assert.equal(element.deliver(view), false);
  // The page arrives in the same render the spinner leaves: the old first row
  // ends up below the 40 new rows (2_000pt) instead of the spinner.
  element.scrollHeight += 2_000 - 28;
  view.settle(element, 2_000 - 28);
  assert.equal(element.scrollTop, 2_120);
  assert.equal(element.deliver(view), false);
});

test("loading goes on while the reader is still near the start after a page", () => {
  const view = new ThreadScroll();
  // Short rows: one page is only 200pt.
  const element = new FakeScroller(1_000);
  element.readerTo(view, 10);
  assert.equal(view.wantsEarlier(element, true), true);
  element.scrollHeight += 200;
  view.settle(element, 200);
  element.deliver(view);
  assert.equal(element.scrollTop, 210);
  // Without a new scroll, the next page is still wanted.
  assert.equal(view.wantsEarlier(element, true), true);
  element.scrollHeight += 200;
  view.settle(element, 200);
  element.deliver(view);
  assert.ok(element.scrollTop >= NEAR_START);
  assert.equal(view.wantsEarlier(element, true), false);
  // Nothing earlier, nothing to ask for.
  element.readerTo(view, 0);
  assert.equal(view.wantsEarlier(element, false), false);
});

test("a thread shorter than the window asks for more even while following", () => {
  const view = new ThreadScroll();
  assert.equal(view.wantsEarlier(new FakeScroller(400), true), true);
  assert.equal(view.wantsEarlier(new FakeScroller(900), true), false);
});

test("a move that changes nothing leaves the reader's next scroll theirs", () => {
  const view = new ThreadScroll();
  const element = new FakeScroller(600);
  // Already at the end of a thread that fits: toEnd moves nothing and no event comes.
  view.toEnd(element);
  assert.equal(element.deliver(view), null);
  element.scrollHeight = 2_000;
  view.toEnd(element);
  element.deliver(view);
  // The reader scrolls up; it counts even though a move came before it.
  view.move(element, element.scrollTop);
  assert.equal(element.deliver(view), null);
  assert.equal(element.readerTo(view, 500), true);
  assert.equal(view.following, false);
});

test("a reader's scroll merged with a move into one event is still theirs", () => {
  const view = new ThreadScroll();
  const element = new FakeScroller(3_000);
  view.toEnd(element);
  element.scrollTop = 1_000;
  assert.equal(element.deliver(view), true);
  assert.equal(view.following, false);
});

test("reading up through every page to the start never moves the rows shown", () => {
  const view = new ThreadScroll();
  const total = 600;
  const page = 40;
  // Rows of varied, unrounded heights, as WebKit lays them out.
  const heights = Array.from({ length: total }, (_, i) => 24 + ((i * 37) % 90) + 0.5 * (i % 3));
  const sum = (from: number, to: number) => heights.slice(from, to).reduce((a, b) => a + b, 0);
  let loaded = total - page;
  const element = new FakeScroller(sum(loaded, total));
  view.toEnd(element);
  element.deliver(view);
  // The reader goes to the top. The row then shown first must stay put.
  element.readerTo(view, 0);
  let spinner = 0;
  let pages = 0;
  while (view.wantsEarlier(element, loaded > 0)) {
    const watched = loaded;
    const onScreen = () => spinner + sum(loaded, watched) - element.scrollTop;
    const seen = onScreen();
    // The spinner joins above the first row.
    spinner = 28;
    element.scrollHeight += 28;
    view.settle(element, 28);
    element.deliver(view);
    assert.equal(onScreen(), seen);
    // The page joins in the render the spinner leaves.
    const added = Math.min(page, loaded);
    loaded -= added;
    spinner = 0;
    element.scrollHeight += sum(loaded, loaded + added) - 28;
    view.settle(element, sum(loaded, loaded + added) - 28);
    element.deliver(view);
    assert.ok(Math.abs(onScreen() - seen) < 1e-6, `page ${pages}: moved ${onScreen() - seen}`);
    pages++;
    // The reader keeps reading up to the start of what is loaded.
    element.readerTo(view, 0);
  }
  assert.equal(loaded, 0);
  assert.equal(pages, total / page - 1);
});

test("a following view keeps to the end as live rows arrive", () => {
  const view = new ThreadScroll();
  const element = new FakeScroller(2_000);
  view.settle(element, 0);
  assert.equal(element.deliver(view), false);
  for (let i = 0; i < 10; i++) {
    element.scrollHeight += 80;
    view.settle(element, 0);
    assert.equal(element.deliver(view), false);
    assert.equal(element.scrollTop + element.clientHeight, element.scrollHeight);
    assert.equal(view.following, true);
  }
  // Scrolling away stops following; returning to the end resumes it.
  element.readerTo(view, 100);
  element.scrollHeight += 80;
  view.settle(element, 0);
  assert.equal(element.scrollTop, 100);
  element.readerTo(view, element.scrollHeight);
  assert.equal(view.following, true);
});

test("dropping the rows read back through waits until the rows that stay fill the window", () => {
  const view = new ThreadScroll();
  const element = new FakeScroller(4_000);
  // The latest page starts 3,000pt down: 1,000pt of it fill the 600pt window.
  assert.equal(view.fillsFrom(element, 3_000), true);
  // Starting 3,500pt down, it would be shorter than the window and ask again.
  assert.equal(view.fillsFrom(element, 3_500), false);
});
