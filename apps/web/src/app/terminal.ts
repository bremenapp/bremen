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
  reset(): void;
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
  private running = false;
  private stopped = false;
  private reading = false;
  private writing = false;
  private reopened = false;
  private queued: number[] = [];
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

  restart(): Promise<void> {
    return this.open(this.id);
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
    this.beforeRejoin = this.queued.length;
    this.session = session;
    if (this.stopped) return;
    this.reopened = false;
    void this.start();
  }

  input(bytes: readonly number[]): void {
    if (this.id === null || !this.running) return;
    for (const byte of bytes) this.queued.push(byte);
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
    if (id === null || !this.running) return;
    const session = this.session;
    const current = () => !this.stopped && session === this.session && id === this.id && size === this.size;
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
      this.queued = [];
      this.writing = false;
      this.screen.reset();
    }
    this.running = state.running;
    this.reopened = false;
    this.screen.show(state, null);
  }

  private later(ms: number): void {
    if (this.stopped) return;
    clearTimeout(this.timer);
    this.timer = setTimeout(() => void this.read(), ms);
  }

  private async read(): Promise<void> {
    const id = this.id;
    if (this.stopped || this.reading || id === null) return;
    if (!this.attached(this.session)) return this.later(HIDDEN_MS);
    const session = this.session;
    this.reading = true;
    this.noticed = false;
    // Bytes being drawn hand reading back from the draw's callback.
    let drawing = false;
    try {
      const reply = await this.send(requests.terminalRead(this.task, session, id, this.offset));
      if (this.stopped || id !== this.id || session !== this.session) return;
      this.running = reply.state.running;
      this.screen.show(reply.state, null);
      if (reply.truncated) this.screen.reset();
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
      if (id === this.id && session === this.session) this.fail(error);
    } finally {
      if (!drawing) {
        this.reading = false;
        // A restart during this read starts reading the new shell.
        if ((id !== this.id && this.id !== null) || this.noticed) void this.read();
      }
    }
  }

  // One write in flight per shell. A restart replaces the queue, so an old
  // reply must leave both the new input and its in-flight write alone.
  private async flush(): Promise<void> {
    const id = this.id;
    const queue = this.queued;
    if (this.stopped || this.writing || queue.length === 0 || id === null) return;
    const session = this.session;
    this.writing = true;
    let written: number | undefined;
    try {
      written = (await this.send(requests.terminalWrite(this.task, session, id, queue.slice(0, WRITE_LIMIT)))).written;
      if (queue !== this.queued) return;
      queue.splice(0, written);
    } catch (error) {
      if (queue !== this.queued) return;
      if (session === this.session) {
        this.queued = [];
        this.fail(error);
      } else {
        queue.splice(0, this.beforeRejoin);
      }
    }
    this.writing = false;
    if (this.queued.length > 0 && !this.stopped) {
      if (written === 0) setTimeout(() => void this.flush(), RETRY_MS);
      else void this.flush();
    }
  }

  // A failure the core flags stale_terminal (a shell restarted elsewhere or a
  // stale cursor) is rejoined once; anything else is shown as its message.
  private fail(error: unknown): void {
    if (this.stopped) return;
    const message = error instanceof Error ? error.message : String(error);
    const stale = error instanceof NativeFailure && error.detail.staleTerminal === true;
    if (stale && !this.reopened && this.id !== null) {
      this.reopened = true;
      this.id = null;
      void this.start();
      return;
    }
    this.running = false;
    this.screen.show(null, message);
  }
}
