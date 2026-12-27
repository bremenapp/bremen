// The terminal's link to the core's shell: reads in order on the core's
// notice, partial writes, a shell's end and Restart.
import assert from "node:assert/strict";
import { test } from "node:test";
import { newPanel, toggleTerminal } from "../src/app/pane";
import { terminalChanged, TerminalLink, type TerminalScreen } from "../src/app/terminal";
import { NativeFailure } from "../src/native/host";
import type { NativeRequest } from "../src/native/requests";

type Body = Record<string, unknown> & { op: string };
const state = (id: string, running = true, exit_code: number | null = null) =>
  ({ id, running, exit_code, signal: null, error: null });
const settle = () => new Promise((resolve) => setTimeout(resolve, 30));

function fake(reply: (body: Body) => unknown) {
  const sent: Body[] = [];
  const send = (async (request: NativeRequest<unknown>) => {
    const body = request.body as Body;
    sent.push(body);
    const value = reply(body);
    if (value instanceof Error) throw value;
    // Read replies carry their bytes as base64, as the core sends them.
    const read = value as { bytes?: unknown };
    if (body.op === "terminal_read" && Array.isArray(read.bytes)) {
      return { ...read, bytes: btoa(String.fromCharCode(...(read.bytes as number[]))) };
    }
    return value;
  }) as never;
  return { sent, send };
}
function screen() {
  const drawn: number[][] = [];
  const gaps: boolean[] = [];
  let shown: unknown = null;
  const value: TerminalScreen = {
    write: (bytes, done) => { drawn.push([...bytes]); done(); },
    reset: truncated => { gaps.push(truncated); },
    show: (s, e) => { shown = e ?? s; },
  };
  return { value, drawn, gaps, resets: () => gaps.length, shown: () => shown };
}

test("reads from the start, then from where the last read ended", async () => {
  const output = [[104, 105], [], []];
  const { sent, send } = fake((body) => {
    if (body.op === "terminal_open") return state("a");
    const bytes = output.shift() ?? [];
    const offset = body.offset as number;
    return { state: state("a"), offset, next_offset: offset + bytes.length, bytes, truncated: false };
  });
  const view = screen();
  const link = new TerminalLink(1, "s", view.value, { columns: 80, rows: 24 }, send, () => false);
  await link.start();
  await settle();
  link.stop();
  const reads = sent.filter((b) => b.op === "terminal_read").map((b) => b.offset);
  assert.deepEqual(reads.slice(0, 2), [0, 2]);
  assert.deepEqual(view.drawn, [[104, 105]]);
});

test("sends only the rest of a partial write", async () => {
  let first = true;
  const { sent, send } = fake((body) => {
    if (body.op === "terminal_open") return state("a");
    if (body.op === "terminal_write") {
      const written = first ? 1 : (body.bytes as number[]).length;
      first = false;
      return { written };
    }
    return { state: state("a"), offset: 0, next_offset: 0, bytes: [], truncated: false };
  });
  const link = new TerminalLink(1, "s", screen().value, { columns: 80, rows: 24 }, send, () => false);
  await link.start();
  link.input([1, 2, 3]);
  await settle();
  link.stop();
  assert.deepEqual(sent.filter((b) => b.op === "terminal_write").map((b) => b.bytes), [[1, 2, 3], [2, 3]]);
});

test("a late write failure cannot block or discard input to the restarted shell", async () => {
  let shell = state("a");
  let fail!: (error: Error) => void;
  const oldWrite = new Promise<never>((_, reject) => { fail = reject; });
  const { sent, send } = fake((body) => {
    if (body.op === "terminal_open") return shell;
    if (body.op === "terminal_restart") return shell = state("b");
    if (body.op === "terminal_write") return body.terminal_id === "a" ? oldWrite : { written: 1 };
    return { state: shell, next_offset: 0, bytes: [] };
  });
  const view = screen();
  const link = new TerminalLink(1, "s", view.value, { columns: 80, rows: 24 }, send, () => false);
  await link.start();
  link.input([1]);
  shell = state("a", false);
  link.changed();
  await settle();
  await link.recover();
  link.input([2]);
  const writes = () => sent.filter(b => b.op === "terminal_write").map(b => [b.terminal_id, b.bytes]);
  const beforeFailure = writes();
  fail(new Error("old shell closed"));
  await settle();
  link.input([3]);
  link.stop();
  assert.deepEqual(beforeFailure, [["a", [1]], ["b", [2]]]);
  assert.deepEqual(writes(), [...beforeFailure, ["b", [3]]]);
  assert.deepEqual(view.shown(), state("b"));
});

test("a late resize cannot switch the screen back to the previous shell", async () => {
  let finish!: (value: ReturnType<typeof state>) => void;
  let ended = false;
  const resize = new Promise<ReturnType<typeof state>>(resolve => { finish = resolve; });
  const { send } = fake((body) => {
    if (body.op === "terminal_open") return state("a");
    if (body.op === "terminal_resize") return resize;
    if (body.op === "terminal_restart") return state("b");
    return { state: state(String(body.terminal_id), !ended || body.terminal_id === "b"), next_offset: 0, bytes: [] };
  });
  const view = screen();
  const link = new TerminalLink(1, "s", view.value, { columns: 80, rows: 24 }, send, () => false);
  await link.start();
  const resizing = link.resize({ columns: 100, rows: 24 });
  ended = true;
  link.changed();
  await settle();
  await link.recover();
  finish(state("a"));
  await resizing;
  link.stop();
  assert.deepEqual(view.shown(), state("b"));
  assert.equal(view.resets(), 2);
});

test("an ended shell stops reading and Restart starts a new one from the top", async () => {
  let shell = state("a", false, 1);
  const { sent, send } = fake((body) => {
    if (body.op === "terminal_open") return shell;
    if (body.op === "terminal_restart") {
      shell = state("b");
      return shell;
    }
    return { state: shell, offset: body.offset, next_offset: body.offset, bytes: [], truncated: false };
  });
  const view = screen();
  const link = new TerminalLink(1, "s", view.value, { columns: 80, rows: 24 }, send, () => false);
  await link.start();
  await settle();
  assert.equal(sent.filter((b) => b.op === "terminal_read").length, 1);
  link.input([97]);
  assert.equal(sent.filter((b) => b.op === "terminal_write").length, 0, "no input to an ended shell");
  await link.recover();
  await settle();
  link.stop();
  assert.deepEqual(view.gaps, [false, false], "a restart is not lost output");
  assert.deepEqual(sent.filter((b) => b.op === "terminal_restart").map((b) => b.terminal_id), ["a"]);
  assert.ok(sent.some((b) => b.op === "terminal_read" && b.terminal_id === "b" && b.offset === 0));
});

// The core's stale_terminal flag decides a rejoin; the message is only shown.
function rejoin(failure: NativeFailure) {
  let opens = 0;
  const { send } = fake((body) => {
    if (body.op === "terminal_open") {
      opens += 1;
      return state(opens === 1 ? "a" : "b");
    }
    if (body.terminal_id === "a") return failure;
    return { state: state("b"), offset: 0, next_offset: 0, bytes: [], truncated: false };
  });
  const view = screen();
  const link = new TerminalLink(1, "s", view.value, { columns: 80, rows: 24 }, send, () => false);
  return { link, view, opens: () => opens };
}

test("a shell restarted elsewhere is rejoined once", async () => {
  const { link, view, opens } = rejoin(new NativeFailure("Any wording", { staleTerminal: true }));
  await link.start();
  await settle();
  link.stop();
  assert.equal(opens(), 2);
  assert.deepEqual(view.shown(), state("b"));
});

test("an error without the stale flag is shown, whatever it says", async () => {
  const { link, view, opens } = rejoin(new NativeFailure("The terminal restarted. Reopen it before continuing."));
  await link.start();
  await settle();
  link.stop();
  assert.equal(opens(), 1);
  assert.equal(view.shown(), "The terminal restarted. Reopen it before continuing.");
});

test("dropped output resets the screen before the rest is drawn", async () => {
  let reads = 0;
  const { send } = fake((body) => {
    if (body.op === "terminal_open") return state("a");
    reads += 1;
    return reads === 1
      ? { state: state("a"), offset: 100, next_offset: 101, bytes: [120], truncated: true }
      : { state: state("a"), offset: 101, next_offset: 101, bytes: [], truncated: false };
  });
  const view = screen();
  const link = new TerminalLink(1, "s", view.value, { columns: 80, rows: 24 }, send, () => false);
  await link.start();
  await settle();
  link.stop();
  assert.equal(view.resets(), 2);
  assert.deepEqual(view.gaps, [false, true]);
  assert.deepEqual(view.drawn, [[120]]);
});

test("a pane moving to another task shows its terminal only where it was shown", () => {
  const first = newPanel();
  toggleTerminal(first);
  assert.equal(newPanel(first.state, false).state.terminal, false);
  assert.equal(newPanel(first.state, true).state.terminal, true);
  assert.equal(newPanel(first.state, false).state.open, first.state.open);
});

test("a detached view pauses reads, and a reattached one goes on with the same shell and screen", async () => {
  let attached = true;
  let output = [[104], [105]];
  const { sent, send } = fake((body) => {
    if (body.op === "terminal_open") return state("a");
    if (body.session === "old" && !attached) return new NativeFailure("The task view changed. Reload it.");
    const bytes = output.shift() ?? [];
    const offset = body.offset as number;
    return { state: state("a"), offset, next_offset: offset + bytes.length, bytes, truncated: false };
  });
  const view = screen();
  // The view's session; the link reads only while it matches its own.
  let viewSession = "old";
  const link = new TerminalLink(1, "old", view.value, { columns: 80, rows: 24 }, send, () => false,
    (session) => attached && session === viewSession);
  await link.start();
  await settle();
  attached = false;
  const before = sent.length;
  await new Promise((resolve) => setTimeout(resolve, 150));
  assert.equal(sent.length, before, "no read while the view is detached");
  // Reattached under a new session before the screen rejoins: no read goes out under the old one.
  attached = true;
  viewSession = "new";
  await new Promise((resolve) => setTimeout(resolve, 150));
  assert.equal(sent.length, before, "no read under the old session");
  output = [[106]];
  link.rejoin("new");
  await settle();
  link.stop();
  assert.equal(view.resets(), 1, "the screen keeps what it drew");
  assert.notEqual(typeof view.shown(), "string", "no error shows");
  assert.deepEqual(view.drawn, [[104], [105], [106]]);
  const reads = sent.filter((b) => b.op === "terminal_read");
  assert.equal(reads.at(-1)?.session, "new");
  assert.equal(reads.find((b) => b.session === "new")?.offset, 2);
});

test("after reading to the end, the next read waits for the core's notice", async () => {
  const output = [[104], [], [105], []];
  const { sent, send } = fake((body) => {
    if (body.op === "terminal_open") return state("a");
    const bytes = output.shift() ?? [];
    const offset = body.offset as number;
    return { state: state("a"), offset, next_offset: offset + bytes.length, bytes, truncated: false };
  });
  const view = screen();
  const link = new TerminalLink(1, "s", view.value, { columns: 80, rows: 24 }, send, () => false);
  await link.start();
  await new Promise((resolve) => setTimeout(resolve, 150));
  const reads = () => sent.filter((b) => b.op === "terminal_read").length;
  assert.equal(reads(), 2, "no polling once the output is read");
  terminalChanged();
  await settle();
  link.stop();
  assert.equal(reads(), 4);
  assert.deepEqual(view.drawn, [[104], [105]]);
});

test("a notice that arrives during a read reads once more after it", async () => {
  const gate = { release: () => {} };
  let reads = 0;
  const { send } = fake((body) => {
    if (body.op === "terminal_open") return state("a");
    reads += 1;
    const offset = body.offset as number;
    return { state: state("a"), offset, next_offset: offset, bytes: [], truncated: false };
  });
  const slow = (async (request: NativeRequest<unknown>) => {
    if ((request.body as Body).op === "terminal_read" && reads === 0) {
      await new Promise<void>((resolve) => { gate.release = resolve; });
    }
    return (send as (request: NativeRequest<unknown>) => Promise<unknown>)(request);
  }) as never;
  const link = new TerminalLink(1, "s", screen().value, { columns: 80, rows: 24 }, slow, () => false);
  await link.start();
  terminalChanged();
  gate.release();
  await settle();
  link.stop();
  assert.equal(reads, 2);
});

test("a late open cannot replace a reattached shell", async () => {
  let finish!: (value: ReturnType<typeof state>) => void;
  const old = new Promise<ReturnType<typeof state>>(resolve => { finish = resolve; });
  const { send } = fake(b => b.op === "terminal_open" ? (b.session === "old" ? old : state("b"))
    : { state: state("b"), next_offset: 0, bytes: [] });
  const view = screen();
  const link = new TerminalLink(1, "old", view.value, { columns: 80, rows: 24 }, send);
  const opening = link.start();
  link.rejoin("new");
  await new Promise<void>(resolve => setImmediate(resolve));
  finish(state("a"));
  await opening;
  link.stop();
  assert.equal(view.resets(), 1);
  assert.deepEqual(view.shown(), state("b"));
});

test("a failed read and resize from the old view leave the reattached screen reading", async () => {
  let fail!: (error: Error) => void;
  const old = new Promise<never>((_, reject) => { fail = reject; });
  const { sent, send } = fake(b => {
    if (b.op === "terminal_open") return state("a");
    if (b.session === "old") return old;
    return { state: state("a"), next_offset: 0, bytes: [] };
  });
  const view = screen();
  const link = new TerminalLink(1, "old", view.value, { columns: 80, rows: 24 }, send);
  await link.start();
  const resizing = link.resize({ columns: 120, rows: 30 });
  link.rejoin("new");
  await new Promise<void>(resolve => setImmediate(resolve));
  fail(new Error("old view closed"));
  await resizing;
  await new Promise<void>(resolve => setImmediate(resolve));
  link.stop();
  assert.deepEqual(sent.filter(b => b.op === "terminal_read").map(b => b.session), ["old", "new"]);
  assert.deepEqual(view.shown(), state("a"));
});

test("a shell opening during a resize receives only the final size", async () => {
  let finish!: (value: ReturnType<typeof state>) => void;
  const opening = new Promise<ReturnType<typeof state>>(resolve => { finish = resolve; });
  const { sent, send } = fake(b => {
    if (b.op === "terminal_open") return opening;
    if (b.op === "terminal_resize") return state("a");
    return { state: state("a"), next_offset: 0, bytes: [] };
  });
  const link = new TerminalLink(1, "s", screen().value, { columns: 80, rows: 24 }, send);
  const started = link.start();
  await link.resize({ columns: 100, rows: 26 });
  await link.resize({ columns: 120, rows: 30 });
  finish(state("a"));
  await started;
  await link.resize({ columns: 120, rows: 30 });
  link.stop();
  assert.deepEqual(sent.filter(b => b.op === "terminal_resize").map(b => [b.terminal_id, b.columns, b.rows]), [["a", 120, 30]]);
});

test("terminal output refreshes only the affected panes unless the notice covers every task", async () => {
  const { sent, send } = fake(b => b.op === "terminal_open" ? state("a") : { state: state("a"), next_offset: 0, bytes: [] });
  const panes = [1, 2].map(id => new TerminalLink(id, "s", screen().value, { columns: 80, rows: 24 }, send, () => false));
  await Promise.all(panes.map(link => link.start()));
  await new Promise<void>(resolve => setImmediate(resolve));
  sent.length = 0;
  terminalChanged([2]);
  await new Promise<void>(resolve => setImmediate(resolve));
  terminalChanged(null);
  panes.forEach(link => link.stop());
  assert.deepEqual(sent.map(b => b.task_id), [2, 1, 2]);
});

test("a rejected write from the old view cannot discard new input or replay old keys", async () => {
  let fail!: (error: Error) => void;
  const old = new Promise<never>((_, reject) => { fail = reject; });
  const { sent, send } = fake(b => {
    if (b.op === "terminal_open") return state("a");
    if (b.op === "terminal_write") return b.session === "old" ? old : { written: 1 };
    return { state: state("a"), next_offset: 0, bytes: [] };
  });
  const view = screen();
  const link = new TerminalLink(1, "old", view.value, { columns: 80, rows: 24 }, send);
  await link.start();
  link.input([1]);
  link.rejoin("new");
  await new Promise<void>(resolve => setImmediate(resolve));
  link.input([2]);
  fail(new Error("old view closed"));
  await new Promise<void>(resolve => setImmediate(resolve));
  link.stop();
  assert.deepEqual(sent.filter(b => b.op === "terminal_write").map(b => [b.session, b.bytes]), [["old", [1]], ["new", [2]]]);
  assert.deepEqual(view.shown(), state("a"));
});

test("keys typed before the first open go to that shell once, in order", async () => {
  const { sent, send } = fake(b => b.op === "terminal_open" ? state("a")
    : b.op === "terminal_write" ? { written: (b.bytes as number[]).length }
    : { state: state("a"), next_offset: 0, bytes: [] });
  const link = new TerminalLink(1, "s", screen().value, { columns: 80, rows: 24 }, send);
  const opening = link.start();
  link.input([65]);
  link.input([66, 67]);
  assert.equal(sent.length, 1);
  await opening;
  link.input([68]);
  await settle();
  link.stop();
  assert.deepEqual(sent.filter(b => b.op === "terminal_write").flatMap(b => b.bytes), [65, 66, 67, 68]);
});

test("an early command never follows the view to a different session", async () => {
  const { sent, send } = fake(b => b.op === "terminal_open" ? state(String(b.session))
    : { state: state("new"), next_offset: 0, bytes: [] });
  const link = new TerminalLink(1, "old", screen().value, { columns: 80, rows: 24 }, send);
  const opening = link.start();
  link.input([65, 13]);
  link.rejoin("new");
  await opening;
  await settle();
  link.stop();
  assert.ok(!sent.some(b => b.op === "terminal_write"));
});

test("Retry reconnects to the running shell at the last offset without replaying input", async () => {
  let reads = 0;
  const { sent, send } = fake(b => {
    if (b.op === "terminal_open") return state("a");
    if (++reads === 2) return new Error("read failed");
    return { state: state("a"), bytes: reads === 1 ? [65] : [], next_offset: 1 };
  });
  const view = screen();
  const link = new TerminalLink(1, "s", view.value, { columns: 80, rows: 24 }, send);
  await link.start();
  await settle();
  assert.equal(view.shown(), "read failed");
  link.input([66]);
  await Promise.all([link.recover(), link.recover()]);
  await settle();
  link.stop();
  assert.deepEqual(sent.map(b => b.op), ["terminal_open", "terminal_read", "terminal_read", "terminal_open", "terminal_read"]);
  assert.equal(sent.at(-1)?.offset, 1);
  assert.equal(view.resets(), 1);
  assert.deepEqual(view.shown(), state("a"));
});

test("a stale read rejoins only once until a read succeeds or the user retries", async () => {
  const stale = new NativeFailure("stale", { staleTerminal: true });
  let reads = 0;
  const { sent, send } = fake(b => {
    if (b.op === "terminal_open") return state("a");
    if (++reads === 3 || reads >= 5) return { state: state("a"), bytes: [], next_offset: 0 };
    return stale;
  });
  const view = screen();
  const link = new TerminalLink(1, "s", view.value, { columns: 80, rows: 24 }, send);
  await link.start();
  await settle();
  link.changed();
  assert.equal(reads, 2);
  assert.equal(view.shown(), "stale");
  await link.recover();
  await settle();
  assert.equal(reads, 3);
  link.changed();
  await settle();
  link.stop();
  assert.equal(reads, 5);
  assert.equal(sent.filter(b => b.op === "terminal_open").length, 4);
  assert.deepEqual(view.shown(), state("a"));
});

test("a large paste adapts to short writes without losing bytes or overtaking a blocked write", async () => {
  const paste = Uint8Array.from({ length: 1024 * 1024 }, (_, i) => i % 251);
  const accepted = new Uint8Array(paste.length + 1);
  let offset = 0;
  let offered = 0;
  const { send } = fake(b => {
    if (b.op === "terminal_open") return state("a");
    if (b.op === "terminal_read") return { state: state("a"), next_offset: 0, bytes: [] };
    const bytes = b.bytes as number[];
    const written = offered ? Math.min(1024, bytes.length) : 0;
    offered += bytes.length;
    accepted.set(bytes.slice(0, written), offset);
    offset += written;
    return { written };
  });
  const link = new TerminalLink(1, "s", screen().value, { columns: 80, rows: 24 }, send);
  await link.start();
  link.input(paste);
  link.input([13]);
  await settle();
  link.stop();
  assert.equal(offset, accepted.length);
  assert.deepEqual(accepted.subarray(0, -1), paste);
  assert.equal(accepted.at(-1), 13);
  assert.ok(offered <= paste.length + 2 * 65536);
});

test("retry after a failed first open never sends the pending command", async () => {
  let first = true;
  const { sent, send } = fake(b => {
    if (first) { first = false; return new Error("open failed"); }
    if (b.op === "terminal_open") return state("a");
    return { state: state("a"), next_offset: 0, bytes: [] };
  });
  const link = new TerminalLink(1, "s", screen().value, { columns: 80, rows: 24 }, send);
  const opening = link.start();
  link.input([65, 13]);
  await opening;
  await link.recover();
  link.stop();
  assert.deepEqual(sent.map(b => b.op), ["terminal_open", "terminal_open", "terminal_read"]);
});
