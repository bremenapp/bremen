// One task's terminal while it is on screen: it opens or rejoins the core's
// shell, reads its bytes in order, and sends keys and size. Leaving the screen
// stops reading only; the shell and its output stay with the core until the
// task ends. Reads and writes name the shell by id and reads carry a byte
// offset, so a restarted shell starts over.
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

// Product decision: reads follow output at once, poll every 16ms for a second
// after the last key or output, then every 100ms, and every 500ms while the
// window is hidden. The core buffers what arrives in between.
const BUSY_MS = 16;
const IDLE_MS = 100;
const HIDDEN_MS = 500;
const BUSY_FOR_MS = 1000;
// The core accepts at most 64 KiB per write.
const WRITE_LIMIT = 65536;

export class TerminalLink {
  private id: string | null = null;
  private offset = 0;
  private running = false;
  private stopped = false;
  private reading = false;
  private writing = false;
  private reopened = false;
  private queued: number[] = [];
  private lastActive = 0;
  private timer: ReturnType<typeof setTimeout> | undefined;

  constructor(
    private readonly task: number,
    private readonly session: string,
    private readonly screen: TerminalScreen,
    private size: TerminalSize,
    private readonly send: Call = call,
    private readonly hidden: () => boolean = () => typeof document !== "undefined" && document.hidden,
  ) {}

  async start(): Promise<void> {
    try {
      this.adopt(await this.send(requests.terminalOpen(this.task, this.session, this.size.columns, this.size.rows)));
      void this.read();
    } catch (error) {
      this.fail(error);
    }
  }

  stop(): void {
    this.stopped = true;
    clearTimeout(this.timer);
  }

  input(bytes: readonly number[]): void {
    if (this.id === null || !this.running) return;
    for (const byte of bytes) this.queued.push(byte);
    this.lastActive = Date.now();
    void this.flush();
    this.later(BUSY_MS);
  }

  async resize(size: TerminalSize): Promise<void> {
    if (size.columns === this.size.columns && size.rows === this.size.rows) return;
    this.size = size;
    const id = this.id;
    if (id === null || !this.running) return;
    try {
      this.adopt(await this.send(requests.terminalResize(this.task, this.session, id, size.columns, size.rows)));
    } catch (error) {
      this.fail(error);
    }
  }

  async restart(): Promise<void> {
    const id = this.id;
    if (id === null) return this.start();
    try {
      this.adopt(await this.send(requests.terminalRestart(this.task, this.session, id, this.size.columns, this.size.rows)));
      void this.read();
    } catch (error) {
      this.fail(error);
    }
  }

  // A new id is a new shell: its output starts over.
  private adopt(state: TerminalState): void {
    if (state.id !== this.id) {
      this.id = state.id;
      this.offset = 0;
      this.queued = [];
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

  private delay(): number {
    if (this.hidden()) return HIDDEN_MS;
    return Date.now() - this.lastActive < BUSY_FOR_MS ? BUSY_MS : IDLE_MS;
  }

  private async read(): Promise<void> {
    const id = this.id;
    if (this.stopped || this.reading || id === null) return;
    this.reading = true;
    // Bytes being drawn hand reading back from the draw's callback.
    let drawing = false;
    try {
      const reply = await this.send(requests.terminalRead(this.task, this.session, id, this.offset));
      if (this.stopped || id !== this.id) return;
      this.running = reply.state.running;
      this.screen.show(reply.state, null);
      if (reply.truncated) this.screen.reset();
      this.offset = reply.next_offset;
      if (reply.bytes.length > 0) {
        this.lastActive = Date.now();
        drawing = true;
        this.screen.write(Uint8Array.from(reply.bytes), () => {
          this.reading = false;
          void this.read();
        });
        return;
      }
      // An exited shell has nothing more to say until Restart.
      if (reply.state.running) this.later(this.delay());
    } catch (error) {
      if (id === this.id) this.fail(error);
    } finally {
      if (!drawing) {
        this.reading = false;
        // A restart during this read starts reading the new shell.
        if (id !== this.id && this.id !== null) void this.read();
      }
    }
  }

  // One write in flight; a partial write sends only the rest.
  private async flush(): Promise<void> {
    const id = this.id;
    if (this.writing || this.queued.length === 0 || id === null) return;
    this.writing = true;
    let written = 0;
    try {
      written = (await this.send(requests.terminalWrite(this.task, this.session, id, this.queued.slice(0, WRITE_LIMIT)))).written;
      if (id === this.id) this.queued.splice(0, written);
    } catch (error) {
      this.queued = [];
      this.fail(error);
    }
    this.writing = false;
    if (this.queued.length > 0 && !this.stopped) {
      if (written === 0) setTimeout(() => void this.flush(), BUSY_MS);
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
