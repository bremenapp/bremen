// Page-owned task state belongs to the open data directory. SQLite owns
// delivered messages and review verdicts. Start Empty can reuse task ids.
let prefix = "";
let warn: (() => void) | undefined;

function unavailable(): void {
  const notify = warn;
  warn = undefined;
  notify?.();
}

export function openTaskStorage(directory: string, reset: boolean, onError?: () => void): number[] {
  prefix = "task:" + JSON.stringify(directory) + ":";
  warn = onError;
  const drafts: number[] = [];
  try {
    if (!globalThis.localStorage) return drafts;
    for (let i = localStorage.length - 1; i >= 0; i--) {
      const key = localStorage.key(i);
      // Older versions keyed Viewed marks only by task. Adopt them once.
      if (key && /^viewed:[0-9]+$/.test(key)) {
        const marks = localStorage.getItem(key);
        if (!reset && marks && !localStorage.getItem(prefix + key)) localStorage.setItem(prefix + key, marks);
        localStorage.removeItem(key);
        continue;
      }
      if (!key?.startsWith(prefix)) continue;
      const name = key.slice(prefix.length);
      if (reset) localStorage.removeItem(key);
      else if (/^draft:[0-9]+$/.test(name)) drafts.push(Number(name.slice(6)));
    }
  } catch {
    unavailable();
  }
  return drafts;
}

export function readTaskState<T>(key: string): T | null {
  if (!prefix) return null;
  try {
    return JSON.parse(globalThis.localStorage?.getItem(prefix + key) ?? "null") as T | null;
  } catch {
    unavailable();
    return null;
  }
}

export function writeTaskState(key: string, value: unknown): void {
  if (!prefix) return;
  try {
    if (value == null) globalThis.localStorage?.removeItem(prefix + key);
    else globalThis.localStorage?.setItem(prefix + key, JSON.stringify(value));
  } catch {
    unavailable();
  }
}
