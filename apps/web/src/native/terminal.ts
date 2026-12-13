import { bool, int, isTrue, obj, optional, str, type Infer } from "./schema";

// User-only PTY contract. Opening a terminal lazily starts one login shell in
// its task/Chat workspace. Detaching the task or hiding the window keeps it.
// Archive, Trash, Delete, workspace restore/move and app exit stop its session.
// Shell exit is retained until an explicit restart; app restart retains neither
// shell nor output. id changes after restart. A request with an old id or a
// cursor past the output fails with stale_terminal; rejoin with terminal_open.
// Bytes never enter task history, provider input, Lead or role tools.
export const TerminalState = obj({
  id: str,
  running: bool,
  exit_code: optional(int),
  signal: optional(int),
  error: optional(str),
});
export type TerminalState = Infer<typeof TerminalState>;
export const TerminalReadReply = obj({
  state: TerminalState,
  // At most 64 KiB of raw PTY bytes as base64, including escape sequences and
  // split UTF-8. Feed the decoded Uint8Array to xterm.write and request again
  // only after its callback. Keep one read in flight. Read on the terminal
  // change notice while attached; hidden terminals drain into a 512 KiB ring
  // independently. There is no unbounded event backlog.
  offset: int,
  next_offset: int,
  bytes: str,
  // Older bytes were discarded; reset the emulator before applying this chunk.
  // The retained suffix need not begin at an escape sequence/UTF-8 boundary.
  truncated: bool,
});
export type TerminalReadReply = Infer<typeof TerminalReadReply>;
// Partial writes acknowledge only bytes accepted by the PTY. Keep one write in
// flight and retry its unaccepted suffix; never resend an acknowledged prefix.
// Each write accepts at most 64 KiB. onData uses UTF-8; onBinary uses byte values.
export const TerminalWriteReply = obj({ written: int });
export type TerminalWriteReply = Infer<typeof TerminalWriteReply>;

// Explicitly ends the shell/session and releases its buffered output. Hiding
// the terminal pane must not call this. A later open starts a fresh shell.
export const TerminalCloseReply = obj({ closed: isTrue });
