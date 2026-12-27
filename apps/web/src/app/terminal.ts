// One task's terminal while it is on screen: it opens or rejoins the core's
// shell, reads its bytes in order when the core says output or state changed,
// and sends keys and size. Leaving the screen
// stops reading only; the shell and its output stay with the core until the
// task ends. Reads and writes name the shell by id and reads carry a byte
// offset, so a restarted shell starts over. While the task's view is detached
// (the window hidden) reads wait, and a view reattached under a new session
// rejoins the same shell where the screen stopped reading.
import { call, NativeFailure } from "../native/host";
import { requests } from "../native/requests";
import type { TerminalState } from "../native/types";

export interface TerminalScreen {
  // Draws bytes and calls done once they are drawn; the next read waits for it.
  write(bytes: Uint8Array, done: () => void): void;
  // A new shell starts clean. A gap in this shell's output needs a notice.
  reset(truncated: boolean): void;
  show(state: TerminalState | null, error: string | null): void;
}
export type TerminalSize = { readonly columns: number; readonly rows: number };
type Call = typeof call;

// Product decision: read when the core's terminal notice arrives. A notice
// while the window is hidden reads once after 500ms, and a detached view tries
// again every 500ms. The core buffers what arrives in between. A write the PTY
// refused is retried after 16ms.
const HIDDEN_MS = 500;
const RETRY_MS = 16;
// The core accepts at most 64 KiB per write.
const WRITE_LIMIT = 65536;

// Only the terminals named by the notice need to read. Null covers every task.
const links = new Set<TerminalLink>();
export function terminalChanged(tasks: readonly number[] | null = null): void {
  for (const link of links) if (tasks === null || tasks.includes(link.task)) link.changed();
}

function decode(base64: string): Uint8Array {
  const text = atob(base64);
  const bytes = new Uint8Array(text.length);
  for (let i = 0; i < text.length; i++) bytes[i] = text.charCodeAt(i);
  return bytes;
}

export class TerminalLink {
  private id: string | null = null;
  private offset = 0;
  // Only the first open can accept keystrokes without a shell id.
  private phase: "initial" | "opening" | "running" | "ended" | "failed" = "initial";
  private stopped = false;
  private reading = false;
  private writing = false;
  private reopened = false;
  // Keep a paste in its original buffer and advance only its unaccepted suffix.
  private queued: Uint8Array[] = [];
  private writeLimit = WRITE_LIMIT;
  // If an old write fails, keep keys typed after the view rejoined.
  private beforeRejoin = 0;
  // A notice arrived during a read; read once more after it.
  private noticed = false;
  private timer: ReturnType<typeof setTimeout> | undefined;

  constructor(
    readonly task: number,
    private session: string,
    private readonly screen: TerminalScreen,
    private size: TerminalSize,
    private readonly send: Call = call,
    private readonly hidden: () => boolean = () => typeof document !== "undefined" && document.hidden,
    // Whether the task's view is attached under this session; reads wait otherwise.
    private readonly attached: (session: string) => boolean = () => true,
  ) {}

  start(): Promise<void> {
    links.add(this);
    return this.open(null);
  }

  async recover(): Promise<void> {
    if (this.stopped || (this.phase !== "failed" && this.phase !== "ended")) return;
    // A failed request says nothing about whether the shell exited.
    const restart = this.phase === "ended" ? this.id : null;
    this.phase = "opening";
    this.reopened = false;
    await this.open(restart);
  }

  private async open(id: string | null): Promise<void> {
    const session = this.session;
    const { columns, rows } = this.size;
    try {
      const state = await this.send(id === null
        ? requests.terminalOpen(this.task, session, columns, rows)
        : requests.terminalRestart(this.task, session, id, columns, rows));
      if (this.stopped || session !== this.session) return;
      this.adopt(state);
      void this.flush();
      // The pane may have changed size before the shell had an id.
      if (columns !== this.size.columns || rows !== this.size.rows) void this.sendSize();
      if (this.reading) this.noticed = true;
      else void this.read();
    } catch (error) {
      if (session === this.session) this.fail(error);
    }
  }

  stop(): void {
    this.stopped = true;
    this.discardInput();
    links.delete(this);
    clearTimeout(this.timer);
  }

  changed(): void {
    if (this.reading) this.noticed = true;
    else if (this.hidden()) this.later(HIDDEN_MS);
    else {
      clearTimeout(this.timer);
      void this.read();
    }
  }

  // The task's view reattached under a new session. The core keeps the shell,
  // so opening it again returns the same id and reading goes on from the
  // offset; the screen keeps what it drew.
  rejoin(session: string): void {
    if (session === this.session) return;
    if (this.phase === "initial") this.queued = [];
    this.phase = "opening";
    this.beforeRejoin = this.queued.length;
    this.session = session;
    if (this.stopped) return;
    this.reopened = false;
    void this.start();
  }

  input(bytes: Uint8Array | readonly number[]): void {
    if (this.stopped || (this.phase !== "initial" && this.phase !== "running")) return;
    if (!bytes.length) return;
    this.queued.push(bytes instanceof Uint8Array ? bytes : Uint8Array.from(bytes));
    void this.flush();
  }

  async resize(size: TerminalSize): Promise<void> {
    if (size.columns === this.size.columns && size.rows === this.size.rows) return;
    this.size = size;
    return this.sendSize();
  }

  private async sendSize(): Promise<void> {
    const size = this.size;
    const id = this.id;
    if (id === null || this.phase !== "running") return;
    const session = this.session;
    const current = () => !this.stopped && this.phase === "running" && session === this.session && id === this.id && size === this.size;
    try {
      const state = await this.send(requests.terminalResize(this.task, session, id, size.columns, size.rows));
      if (current()) this.adopt(state);
    } catch (error) {
      if (current()) this.fail(error);
    }
  }

  // A new id is a new shell: its output starts over.
  private adopt(state: TerminalState): void {
    if (state.id !== this.id) {
      this.id = state.id;
      this.offset = 0;
      if (this.phase !== "initial") this.discardInput();
      this.screen.reset(false);
    }
    this.phase = state.running ? "running" : "ended";
    if (!state.running) this.discardInput();
    this.screen.show(state, null);
  }

  private later(ms: number): void {
    if (this.stopped) return;
    clearTimeout(this.timer);
    this.timer = setTimeout(() => void this.read(), ms);
  }

  private canRead(): boolean {
    return this.phase === "running" || this.phase === "ended";
  }

  private async read(): Promise<void> {
    const id = this.id;
    if (this.stopped || !this.canRead() || this.reading || id === null) return;
    if (!this.attached(this.session)) return this.later(HIDDEN_MS);
    const session = this.session;
    this.reading = true;
    this.noticed = false;
    // Bytes being drawn hand reading back from the draw's callback.
    let drawing = false;
    try {
      const reply = await this.send(requests.terminalRead(this.task, session, id, this.offset));
      if (this.stopped || id !== this.id || session !== this.session || !this.canRead()) return;
      // Opening or resizing can succeed even when every read is stale.
      this.reopened = false;
      this.adopt(reply.state);
      if (reply.truncated) this.screen.reset(true);
      this.offset = reply.next_offset;
      if (reply.bytes.length > 0) {
        drawing = true;
        this.screen.write(decode(reply.bytes), () => {
          this.reading = false;
          void this.read();
        });
        return;
      }
    } catch (error) {
      // A read under the session before a reattach fails with that view.
      if (id === this.id && session === this.session && this.canRead()) this.fail(error);
    } finally {
      if (!drawing) {
        this.reading = false;
        // A restart during this read starts reading the new shell.
        if ((id !== this.id && this.id !== null) || this.noticed) void this.read();
      }
    }
  }

  private discardInput(): void {
    this.queued = [];
    this.writeLimit = WRITE_LIMIT;
    this.writing = false;
  }

  // One write in flight per shell. A restart replaces the queue, so an old
  // reply must leave both the new input and its in-flight write alone.
  private async flush(): Promise<void> {
    const id = this.id;
    const queue = this.queued;
    const chunk = queue[0];
    if (this.stopped || this.phase !== "running" || this.writing || !chunk || id === null) return;
    const session = this.session;
    this.writing = true;
    try {
      const bytes = Array.from(chunk.subarray(0, this.writeLimit));
      const { written } = await this.send(requests.terminalWrite(this.task, session, id, bytes));
      if (queue !== this.queued) return;
      if (written === 0) {
        setTimeout(() => {
          if (queue !== this.queued) return;
          this.writing = false;
          void this.flush();
        }, RETRY_MS);
        return;
      }
      if (written === chunk.length) {
        queue.shift();
        this.writeLimit = WRITE_LIMIT;
      } else {
        queue[0] = chunk.subarray(written);
        // Product decision: match short writes down to 1 KiB so one free
        // byte cannot turn a large paste into one request per byte.
        if (written < bytes.length) this.writeLimit = Math.max(1024, written);
      }
    } catch (error) {
      if (queue !== this.queued) return;
      if (session === this.session) return this.fail(error);
      queue.splice(0, this.beforeRejoin);
      this.writeLimit = WRITE_LIMIT;
    }
    this.writing = false;
    if (queue.length) void this.flush();
  }

  // A failure the core flags stale_terminal (a shell restarted elsewhere or a
  // stale cursor) is rejoined once; anything else is shown as its message.
  private fail(error: unknown): void {
    if (this.stopped) return;
    const message = error instanceof Error ? error.message : String(error);
    const stale = error instanceof NativeFailure && error.detail.staleTerminal === true;
    this.discardInput();
    if (stale && !this.reopened && this.id !== null) {
      this.phase = "opening";
      this.reopened = true;
      this.id = null;
      void this.start();
      return;
    }
    if (stale) this.id = null;
    this.phase = "failed";
    this.screen.show(null, message);
  }
}
