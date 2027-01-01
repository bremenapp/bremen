// How times, counts and names read on screen.
import type { ModelIdentity, ProviderUsage } from "../native/types";

// Count the final message, including any attachment metadata, as Rust does.
export function messageExcess(text: string, limit: number): number {
  return Math.max(0, new TextEncoder().encode(text).length - limit);
}

export function messageLimitError(text: string, limit: number | undefined, subject = "Message"): string | null {
  const excess = limit == null ? 0 : messageExcess(text, limit);
  return excess ? `${subject} is ${counted(excess, "byte")} over the limit. Shorten it before sending.` : null;
}

// `total` small units as "1h 4m", or "1h" when the small unit is zero.
function twoUnits(total: number, perBig: number, bigUnit: string, smallUnit: string): string {
  const big = `${Math.floor(total / perBig)}${bigUnit}`, small = total % perBig;
  return small === 0 ? big : `${big} ${small}${smallUnit}`;
}

// "3:07" for a running clock, "1h 4m" past an hour.
export function clock(ms: number): string {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  if (seconds < 3600) return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
  return twoUnits(Math.floor(seconds / 60), 60, "h", "m");
}

// "4d 13h", "1h 48m", "12m": how long until a window resets.
export function countdown(ms: number, now = Date.now()): string {
  const minutes = Math.max(0, Math.floor((ms - now) / 60000));
  if (minutes >= 1440) return twoUnits(Math.floor(minutes / 60), 24, "d", "h");
  if (minutes >= 60) return twoUnits(minutes, 60, "h", "m");
  return minutes > 0 ? `${minutes}m` : "<1m";
}

// "23:52" today, "yesterday 23:52", otherwise "Dec 3 23:52": when something
// happened, in local time.
export function dayTime(ms: number, now = Date.now()): string {
  const at = new Date(ms), today = new Date(now);
  const time = `${String(at.getHours()).padStart(2, "0")}:${String(at.getMinutes()).padStart(2, "0")}`;
  const midnight = (d: Date) => new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
  const days = Math.round((midnight(today) - midnight(at)) / 86_400_000);
  if (days <= 0) return time;
  if (days === 1) return `yesterday ${time}`;
  return `${at.toLocaleDateString("en-US", { month: "short", day: "numeric" })} ${time}`;
}

// "just now", "2m ago", "3h ago", "4d ago": how long since something happened.
export function ago(ms: number, now = Date.now()): string {
  const minutes = Math.floor((now - ms) / 60_000);
  if (minutes < 1) return "just now";
  if (minutes < 60) return `${minutes}m ago`;
  const hours = Math.floor(minutes / 60);
  return hours < 24 ? `${hours}h ago` : `${Math.floor(hours / 24)}d ago`;
}

export function seconds(value: number): string {
  return value < 60 ? `${value}s` : twoUnits(value, 60, "m", "s");
}

// "1 call", "3 calls".
export function counted(n: number, noun: string): string {
  return `${n} ${noun}${n === 1 ? "" : "s"}`;
}

// "17s", "11m 40s", "3h 52m": how long a role has worked in all.
export function duration(ms: number): string {
  return ms < 3_600_000 ? seconds(Math.floor(ms / 1000)) : clock(ms);
}

// A task's working time: a running report advances from when it was measured,
// since it is not resent on every clock tick.
export function activeMs(totals: { active_ms: number; measured_ms: number; running: boolean }, now: number): number {
  return totals.running ? totals.active_ms + now - totals.measured_ms : totals.active_ms;
}

// Disk sizes as Finder shows them, in decimal units: 14.2 GB, 380 MB, 12 KB.
export function byteSize(bytes: number): string {
  if (bytes >= 1e9) return `${(bytes / 1e9).toFixed(1)} GB`;
  if (bytes >= 1e6) return `${Math.round(bytes / 1e6)} MB`;
  return `${Math.max(1, Math.round(bytes / 1e3))} KB`;
}

export function tokenCount(count: number): string {
  return count >= 1_000_000 ? `${(count / 1_000_000).toFixed(1)}M` : count >= 1000 ? `${Math.floor(count / 1000)}k` : `${count}`;
}

// The CLI's ID as people say it: claude-opus-5-5 is Opus 5.5, gpt-6.1-sol is GPT-6.1 Sol.
export function modelTitle(id: string): string {
  const parts = id.split("-").filter((part) => part !== "");
  const capitalized = (word: string) => word.charAt(0).toUpperCase() + word.slice(1).toLowerCase();
  if (parts[0] === "claude" && parts.length > 2) return `${capitalized(parts[1]!)} ${parts.slice(2).join(".")}`;
  if (parts[0] === "gpt" && parts.length > 2) return `GPT-${parts[1]} ${parts.slice(2).map(capitalized).join(" ")}`;
  return id;
}
export function sameModel(a: ModelIdentity | null | undefined, b: ModelIdentity | null | undefined): boolean {
  return !!a && !!b && a.provider === b.provider && a.account === b.account && a.product === b.product && a.model === b.model;
}

// Short labels everywhere: 5h, 7d, and the model for a model's own window (Fable 7d).
export function usageWindowLabel(window: ProviderUsage["windows"][number]): string {
  const span = spanLabel(window.duration_minutes ?? null, window.window);
  return window.scope ? `${window.scope} ${span}` : span;
}
export function spanLabel(minutes: number | null, fallback: string): string {
  // Claude reports its usage credits as a window without a duration.
  if (!minutes || minutes <= 0) return fallback === "extra_usage" ? "Credits" : fallback;
  return minutes % 1440 === 0 ? `${minutes / 1440}d` : `${Math.max(1, Math.floor(minutes / 60))}h`;
}

// "14:05" today, "Tue 14:05" otherwise, as the native stamps.
export function stamp(ms: number): string {
  const date = new Date(ms);
  const time = `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
  if (date.toDateString() === new Date().toDateString()) return time;
  return `${date.toLocaleDateString("en-US", { weekday: "short" })} ${time}`;
}

// Each word's first letter up, the rest down.
export function capitalized(text: string): string {
  return text.toLowerCase().replace(/\b\w/g, (c) => c.toUpperCase());
}
// An effort level as every model chip and "model · effort" line writes it:
// lower case, "high", "xhigh".
export function effortTitle(level: string): string {
  return level.toLowerCase();
}

// "Nov 7": a day without the time.
const DAY = new Intl.DateTimeFormat("en-US", { month: "short", day: "numeric" });
export function day(ms: number): string {
  return DAY.format(ms);
}

// How old a usage reading may be before the active app reads it again.
// Older readings are shown faded with their age; a run always reads fresh.
// Product decision: 5 minutes.
export const usageFresh = 5 * 60 * 1000;
// When a provider's usage was last read: its newest window's reading.
export function observedAt(usage: { readonly windows: readonly { readonly observed_ms: number }[] } | undefined): number | null {
  if (!usage || usage.windows.length === 0) return null;
  return Math.max(...usage.windows.map((w) => w.observed_ms));
}
// A reading is still current at exactly five minutes.
export function usageStaleAt(observed: number): number {
  return observed + usageFresh + 1;
}
export function usageStale(observed: number | null | undefined): boolean {
  return observed == null || Date.now() >= usageStaleAt(observed);
}
export function usageAge(observed: number): string {
  const delta = Date.now() - observed;
  if (delta < 60_000) return "Read just now";
  const minutes = Math.round(delta / 60_000);
  if (minutes < 60) return `Read ${minutes} minute${minutes === 1 ? "" : "s"} ago`;
  const hours = Math.round(minutes / 60);
  if (hours < 24) return `Read ${hours} hour${hours === 1 ? "" : "s"} ago`;
  const days = Math.round(hours / 24);
  return `Read ${days} day${days === 1 ? "" : "s"} ago`;
}

export function basename(path: string): string {
  const trimmed = path.replace(/\/+$/, "");
  return trimmed.slice(trimmed.lastIndexOf("/") + 1);
}
// The folder part of a path, "" for a name alone.
export function dirname(path: string): string {
  const trimmed = path.replace(/\/+$/, "");
  return trimmed.slice(0, Math.max(0, trimmed.lastIndexOf("/")));
}

// A listening socket as a person opens it: any-address and loopback listeners
// are localhost, other IPv6 addresses take brackets, and one port on several
// local addresses shows once.
export function serverEndpoints(endpoints: readonly { address: string; port: number }[]): string {
  const local = new Set(["", "*", "0.0.0.0", "::", "127.0.0.1", "::1"]);
  const shown = endpoints.map(({ address, port }) =>
    local.has(address) ? `localhost:${port}` : address.includes(":") ? `[${address}]:${port}` : `${address}:${port}`);
  return [...new Set(shown)].join(", ");
}

// At or past the saved cap, or used up.
export function usageOver(used: number | null, cap: number | null): boolean {
  return used !== null && used >= Math.min(100, cap ?? 100);
}
