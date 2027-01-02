// Small pieces every screen shares: status marks, icons, buttons and tips.
import type { ComponentChildren, JSX } from "preact";
import { useEffect, useState } from "preact/hooks";
import { type AppModel } from "../app/model";
import { providers, usageKey } from "../app/usage";
import { useStore } from "../app/store";
import type { ProviderUsage, TaskPullRequest } from "../native/types";
import { native } from "../native/host";
import { modal, showDialog } from "./Modal";

// Status marks differ by shape, so they read in grayscale and with any color
// blindness. Work in progress: an arc that turns while it is shown. CSS turns
// it on the compositor, so a spinning arc costs no layout or script frames.
export function Spinner({ size = 10, color = "var(--ink)", pulse = false }: { size?: number; color?: string; pulse?: boolean }) {
  return (
    <svg class={`spinner${pulse ? " pulse" : ""}`} width={size} height={size} viewBox="0 0 20 20" role="img" aria-label="In progress">
      {/* 72% of the circle, 1.6pt at the drawn size. */}
      <circle cx="10" cy="10" r={10 - (1.6 * 20) / size / 2} fill="none" stroke={color}
        stroke-width={(1.6 * 20) / size} stroke-linecap="round" pathLength="100" stroke-dasharray="72 100" />
    </svg>
  );
}

// The user's turn: a filled amber dot.
export function TurnDot() {
  return <span class="turn-dot" />;
}

// A problem: a red triangle.
export function ProblemMark({ size = 11 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 16 16" aria-hidden="true" class="problem-mark">
      <path d="M8 1.6 15 14.2H1z" fill="var(--red)" stroke="var(--red)" stroke-width="1.2" stroke-linejoin="round" />
      <path d="M8 6v3.6" stroke="var(--sheet)" stroke-width="1.6" stroke-linecap="round" />
      <circle cx="8" cy="11.9" r="0.95" fill="var(--sheet)" />
    </svg>
  );
}

// SF-Symbol-like line icons drawn on a 16 grid.
const ICONS = {
  chevronRight: "M6 3.5 10.5 8 6 12.5",
  chevronDown: "M3.5 6 8 10.5 12.5 6",
  chevronLeft: "M10 3.5 5.5 8 10 12.5",
  xmark: "M4 4l8 8M12 4l-8 8",
  checkmark: "M3 8.5 6.5 12 13 4.5",
  plus: "M8 3v10M3 8h10",
  arrowUp: "M8 13V3.5M3.8 7.7 8 3.5l4.2 4.2",
  arrowRight: "M3 8h9.5M8.3 3.8 12.5 8l-4.2 4.2",
  // A list with a line being added: a queued message.
  queue: "M2.5 4h8M2.5 7.5h8M2.5 11h4.5M11.5 9v5M9 11.5h5",
  arrowSwap: "M2.5 5.5h11M10.5 2.5l3 3-3 3M13.5 10.5h-11M5.5 7.5l-3 3 3 3",
  ellipsis: "",
  pencil: "M3 13l.8-3.2L10.6 3l2.4 2.4-6.8 6.8z",
  clock: "",
  triangle: "M8 2 14.5 13.5h-13zM8 6.5v3M8 11.6v.1",
  doc: "M4 1.8h5l3 3v9.4H4zM9 1.8v3h3",
  gear: "",
  wifiSlash: "M2 6.2a9 9 0 0 1 12 0M4.2 8.6a6 6 0 0 1 7.6 0M6.4 11a3 3 0 0 1 3.2 0M2.5 2.5l11 11",
  pause: "",
  magnifier: "M7 2.5a4.5 4.5 0 1 1 0 9 4.5 4.5 0 0 1 0-9zM10.3 10.3l3.4 3.4",
  return: "M13 3v5.5H4M6.5 6 4 8.5 6.5 11",
  // A counterclockwise turn back: rewinding files to before a turn.
  rewind: "M3.5 6.2h6.2a3.1 3.1 0 0 1 0 6.2H6.5M6 3.5 3.3 6.2 6 8.9",
  refresh: "M13 8a5 5 0 1 1-1.5-3.6M13 2.5V5h-2.5",
  // A power symbol: Bremen closed.
  power: "M8 2.2v5.3M4.9 4.3a5 5 0 1 0 6.2 0",
  square: "M3.5 3.5h9v9h-9z",
  checkSquare: "M3.5 3.5h9v9h-9zM5.6 8.1l1.7 1.7 3.1-3.3",
  minusCircle: "M8 2a6 6 0 1 1 0 12A6 6 0 0 1 8 2zM5 8h6",
  copy: "M5.5 5.5h7.2v8.2H5.5zM3.3 10.5V2.3h7.2",
  // Opens outside Bremen, in another app.
  external: "M9.2 2.5h4.3v4.3M13.5 2.5 7.6 8.4M11.5 9.6v3.9h-9v-9h3.9",
  play: "",
  stop: "",
  // A meter with its needle two thirds up: a usage limit.
  gauge: "M2.6 11.5a5.6 5.6 0 1 1 10.8 0M8 8.6l2.6-2.4",
  archive: "M2.5 3.5h11v3h-11zM3.5 6.5v6h9v-6M6.5 9h3",
  trash: "M2.8 4.5h10.4M6.2 4.5V2.8h3.6v1.7M4.3 4.5l.7 8.7h6l.7-8.7",
  // Settings' sections and Appearance's choices.
  bell: "M4 11.5V7.4a4 4 0 0 1 8 0v4.1l1.2 1.3H2.8zM6.6 14a1.5 1.5 0 0 0 2.8 0",
  cube: "M8 1.8l5.5 3v6.4L8 14.2l-5.5-3V4.8zM2.5 4.8 8 7.8l5.5-3M8 7.8v6.4",
  console: "M2.5 3.5h11v9h-11zM5 6.4l2 1.6-2 1.6M8.6 10h2.6",
  sun: "M8 5.4a2.6 2.6 0 1 1 0 5.2 2.6 2.6 0 0 1 0-5.2zM8 1.6V3M8 13v1.4M1.6 8H3M13 8h1.4M3.5 3.5l1 1M11.5 11.5l1 1M3.5 12.5l1-1M11.5 4.5l1-1",
  moon: "M12.9 10A5.3 5.3 0 0 1 6 3.1a5.3 5.3 0 1 0 6.9 6.9z",
  display: "M2.5 3.5h11v7.5h-11zM6 13.5h4M8 11v2.5",
  // A pull request: open, merged into its base, or closed without a merge.
} as const;
export type IconName = keyof typeof ICONS;

// Product decision: every line icon and glyph draws a 1.2-point stroke at any size.
// The width for a drawing `size` points wide on a `grid`-unit view box.
export const lineWidth = (size: number, grid = 16) => (1.2 * grid) / size;

// Product decision: open is ink, merged GitHub's purple and closed red; in the
// sidebar a merged one is fog, done and out of the way (T1). Green is kept for
// a verified check.
const PR_PATHS: Record<"open" | "draft" | "merged" | "closed", string> = {
  draft: "M2.8 3.8v3.4M8.2 6.6v-.3M8.2 4.5v-.3M7.4 2.7l-.2-.1M5.6 2.3h-.3",
  merged: "M2.8 3.8v3.4M2.8 3.8Q2.8 6.2 6.7 6.2",
  closed: "M2.8 3.8v3.4M6.8 1.4l2.8 2.8M9.6 1.4 6.8 4.2",
  open: "M2.8 3.8v3.4M8.2 7.2V4.4Q8.2 2.3 6.2 2.3H5.2M6.4 1.1 5.2 2.3",
};
// Three rings: a merge's third sits beside the line, the others' at its foot.
const prRings = (merged: boolean): [number, number][] => [[2.8, 2.3], [2.8, 8.7], [8.2, merged ? 6.2 : 8.7]];
export function PullRequestGlyph({ state, size = 11 }: { state: TaskPullRequest["state"]; size?: number }) {
  const kind = state ?? "open";
  const tone = state === "merged" ? "var(--merged)" : state === "closed" ? "var(--red)" : "var(--ink)";
  return (
    <svg width={size} height={size} viewBox="0 0 11 11" aria-hidden="true" fill="none" stroke={tone}
      stroke-width={lineWidth(size, 11)} stroke-linecap="round" stroke-linejoin="round">
      {prRings(kind === "merged").map(([x, y]) => <circle key={`${x}${y}`} cx={x} cy={y} r={1.5} />)}
      <path d={PR_PATHS[kind]} />
    </svg>
  );
}
export function Icon({ name, size = 12, color = "currentColor" }: { name: IconName; size?: number; color?: string }) {
  const stroke = { fill: "none", stroke: color, "stroke-width": lineWidth(size), "stroke-linecap": "round" as const, "stroke-linejoin": "round" as const };
  let body: JSX.Element;
  switch (name) {
    case "ellipsis":
      body = <g fill={color}><circle cx="3" cy="8" r="1.3" /><circle cx="8" cy="8" r="1.3" /><circle cx="13" cy="8" r="1.3" /></g>;
      break;
    case "clock":
      body = <g {...stroke}><circle cx="8" cy="8" r="6" /><path d="M8 4.8V8l2.2 1.4" /></g>;
      break;
    case "gear": {
      // A gear outline with eight teeth, like the system's gearshape.
      const teeth = Array.from({ length: 16 }, (_, i) => {
        const angle = (i * Math.PI) / 8 - Math.PI / 16;
        const r = i % 2 === 0 ? 6.6 : 5.2;
        return `${8 + r * Math.cos(angle)},${8 + r * Math.sin(angle)}`;
      });
      const outline = teeth.flatMap((point, i) => {
        const angle = (i * Math.PI) / 8 + Math.PI / 16;
        const r = i % 2 === 0 ? 6.6 : 5.2;
        return [point, `${8 + r * Math.cos(angle)},${8 + r * Math.sin(angle)}`];
      });
      body = (
        <g {...stroke}>
          <polygon points={outline.join(" ")} />
          <circle cx="8" cy="8" r="2.1" />
        </g>
      );
      break;
    }
    case "play":
      body = <path d="M4.8 2.8v10.4L13 8z" fill={color} stroke={color} stroke-width="0.8" stroke-linejoin="round" />;
      break;
    case "stop":
      body = <rect x="3.5" y="3.5" width="9" height="9" rx="1.6" fill={color} />;
      break;
    case "pause":
      body = <g fill={color}><rect x="4" y="3" width="2.6" height="10" rx="0.6" /><rect x="9.4" y="3" width="2.6" height="10" rx="0.6" /></g>;
      break;
    case "gauge":
      body = <g><path d={ICONS.gauge} {...stroke} /><circle cx="8" cy="8.6" r="1.1" fill={color} /></g>;
      break;
    default:
      body = <path d={ICONS[name]} {...stroke} />;
  }
  return <svg class="icon" width={size} height={size} viewBox="0 0 16 16" aria-hidden="true">{body}</svg>;
}

// The app's own line icons, on a 16 grid.
export type GlyphKind = "plus" | "people" | "person" | "clock" | "folder" | "branch" | "panel" | "terminal" | "globe";
const GLYPHS: Record<GlyphKind, string> = {
  plus: "M8 3v10M3 8h10",
  people: "M6 3a2.4 2.4 0 1 1 0 4.8A2.4 2.4 0 0 1 6 3zM1.8 13C2.1 10.5 3.8 9.2 6 9.2s3.9 1.3 4.2 3.8M10.4 3.2a2.4 2.4 0 0 1 0 4.4M11.7 9.5c1.5.4 2.3 1.6 2.5 3.5",
  person: "M8 3a2.4 2.4 0 1 1 0 4.8A2.4 2.4 0 0 1 8 3zM3.8 13c.3-2.5 2-3.8 4.2-3.8s3.9 1.3 4.2 3.8",
  clock: "M8 2a6 6 0 1 1 0 12A6 6 0 0 1 8 2zM8 4.8V8l2.2 1.4",
  folder: "M2 4h4.2l1.5 1.6H14V13H2z",
  branch: "M4.5 1.9a1.6 1.6 0 1 1 0 3.2 1.6 1.6 0 0 1 0-3.2zM4.5 10.9a1.6 1.6 0 1 1 0 3.2 1.6 1.6 0 0 1 0-3.2zM11.5 3.9a1.6 1.6 0 1 1 0 3.2 1.6 1.6 0 0 1 0-3.2zM4.5 5.1v5.8M11.5 7.1c0 2.5-3 2.6-7 3.8",
  panel: "M4 3h8a2 2 0 0 1 2 2v6a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM10 3.4v9.2",
  terminal: "M4 3h8a2 2 0 0 1 2 2v6a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM5 6.6l1.9 1.4L5 9.4M8.6 10.2h2.4",
  globe: "M8 2a6 6 0 1 1 0 12A6 6 0 0 1 8 2zM2 8h12M8 2c-1.8 1.7-2.6 3.7-2.6 6s.8 4.3 2.6 6M8 2c1.8 1.7 2.6 3.7 2.6 6s-.8 4.3-2.6 6",
};
export function Glyph({ kind, size = 14 }: { kind: GlyphKind; size?: number }) {
  return (
    <svg class="glyph" width={size} height={size} viewBox="0 0 16 16" aria-hidden="true">
      <path d={GLYPHS[kind]} fill="none" stroke="currentColor" stroke-width={lineWidth(size)} stroke-linecap="round" stroke-linejoin="round" />
    </svg>
  );
}

export function Chevron({ open }: { open: boolean }) {
  return <span class={`chevron${open ? " open" : ""}`}><Icon name="chevronRight" size={9} /></span>;
}

// Brand keys come from the host. A new brand needs no UI provider-list change.
const PROVIDER_COLORS: Record<string, string[]> = {
  anthropic: ["var(--provider-anthropic)"],
  openai: ["var(--provider-openai)"],
  google: ["#4285F4", "#EA4335", "#FBBC04", "#34A853"],
};
export function providerColors(id: string): string[] {
  return PROVIDER_COLORS[providers.info(id)?.brand_key ?? ""] ?? ["var(--fog)"];
}
// Product decision: a platform's mark is one letter chosen by its brand key,
// not its display name, so Claude (C) and Codex (O, for OpenAI) never share
// one. Logo drawings will hang off this table too; an unlisted brand falls
// back to its name's first letter.
const PROVIDER_LETTERS: Record<string, string> = { anthropic: "C", openai: "O", google: "G" };
export function providerLetter(id: string): string {
  return PROVIDER_LETTERS[providers.info(id)?.brand_key ?? ""] ?? ([...providers.name(id)][0]?.toUpperCase() ?? "");
}
// Provider marks use the palette selected by host metadata.
export function ProviderMark({ provider, size = 6 }: { provider: string; size?: number }) {
  const colors = providerColors(provider);
  const background = colors.length > 1
    ? `conic-gradient(${colors.map((c, i) => `${c} ${(i / colors.length) * 100}% ${((i + 1) / colors.length) * 100}%`).join(", ")})`
    : colors[0];
  return <span class="provider-mark" style={{ width: size, height: size, background }} />;
}

// Every clickable thing answers the pointer the same way (E82): a soft fill on
// hover, a deeper one while pressed, and 40% when disabled, with `why` saying
// in its tip what turns it back on; nothing shrinks, as on macOS.
// row: rows, cards, chips and boxed buttons, fill only. ghost: text and icon
// buttons without their own box. solid: filled ink buttons.
export type Tactile = "row" | "ghost" | "solid" | "plain";
export function Button(props: JSX.ButtonHTMLAttributes<HTMLButtonElement> & { tactile?: Tactile; tip?: string; why?: string; children?: ComponentChildren }) {
  const { tactile = "row", tip: own, why, class: extra, children, ...rest } = props;
  const tip = rest.disabled && why ? why : own;
  // The tip describes the button to VoiceOver too, unless its name already says it.
  const describes = tip && tip !== rest["aria-label"] ? tip : undefined;
  return (
    <button type="button" class={`tactile ${tactile}${extra ? ` ${extra}` : ""}`} data-tip={tip || undefined}
      aria-description={describes} {...rest}>
      {children}
    </button>
  );
}

// The square button at the end of a message box.
// Product decision: only Send is solid ink. Stop is a soft button with an ink square.
export function SendButton({ stops = false, on }: { stops?: boolean; on: boolean }) {
  return (
    <span class={`send-button${stops ? " stops" : on ? " on" : ""}`}>
      {stops ? <span class="stop-square" /> : <Icon name="arrowUp" size={12} />}
    </span>
  );
}

// Beside a failure that has more to say than its first line: the same
// chevron and name as every other fold.
export function LogToggle({ open, toggle }: { open: boolean; toggle: () => void }) {
  return (
    <Button tactile="ghost" class="log-toggle" aria-expanded={open} onClick={toggle}>
      <Chevron open={open} />
      <span>Log</span>
    </Button>
  );
}

// An action shown by its symbol alone, for one whose symbol says what a press
// does at a glance (▶ resume, ■ stop, ↻ try again). The tip and the
// accessible name say it in words.
export function IconAction({ icon, title, disabled, why, onClick }: {
  icon: IconName; title: string; disabled?: boolean; why?: string; onClick: () => void;
}) {
  return (
    <Button tactile="ghost" class="icon-action" tip={title} why={why} aria-label={title} disabled={disabled} onClick={onClick}>
      <Icon name={icon} size={icon === "refresh" || icon === "rewind" ? 12 : 10} />
    </Button>
  );
}

// Reads the shown accounts' usage again now. While any of them is being read
// it turns into the progress arc.
export function UsageRefreshButton({ model, usages }: { model: AppModel; usages: readonly ProviderUsage[] }) {
  const reading = useStore(model.store, (s) => {
    const refreshing = model.usage.refreshing(s);
    return usages.some((u) => refreshing.has(usageKey(u.provider, u.account)));
  });
  return (
    <Button tactile="ghost" class="usage-refresh" disabled={reading || usages.length === 0} tip="Check usage now"
      aria-label={reading ? "Checking usage" : "Check usage now"} onClick={() => model.refreshUsage(usages, true)}>
      {reading ? <Spinner size={10} color="var(--fog)" /> : <Icon name="refresh" size={10.5} />}
    </Button>
  );
}

// The time now, redrawn every `interval` milliseconds while `on`.
export function useNow(interval: number, on = true): number {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    if (!on) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), interval);
    return () => clearInterval(timer);
  }, [interval, on]);
  return now;
}

// Markdown buttons are rendered as HTML. Give them and the component below
// the same feedback, only once macOS has answered.
const clearCopyFeedback = new WeakMap<HTMLButtonElement, () => void>();
export async function copyText(text: string, button?: HTMLButtonElement): Promise<void> {
  if (button) {
    if (button.hasAttribute("aria-busy")) return;
    clearCopyFeedback.get(button)?.();
    button.setAttribute("aria-busy", "true");
  }
  let copied = false;
  try {
    await native.copy(text);
    copied = true;
  } catch {
    if (!button && !modal.state.card) {
      void showDialog({
        title: "Copy failed", message: "Try copying the text again.",
        buttons: [{ id: "ok", label: "OK", kind: "primary", role: "default" }],
      });
    }
  }
  if (!button) return;
  button.removeAttribute("aria-busy");
  const tip = button.dataset.tip;
  const description = button.getAttribute("aria-description");
  button.dataset.copyResult = copied ? "success" : "failure";
  button.dataset.tip = copied ? "Copied" : "Copy failed";
  button.setAttribute("aria-description", button.dataset.tip);
  function reset() {
    if (!button) return;
    clearTimeout(timer);
    clearCopyFeedback.delete(button);
    delete button.dataset.copyResult;
    if (tip) button.dataset.tip = tip;
    else delete button.dataset.tip;
    if (description) button.setAttribute("aria-description", description);
    else button.removeAttribute("aria-description");
  }
  const timer = setTimeout(reset, 1500);
  clearCopyFeedback.set(button, reset);
}

// Copies text and shows a check for a moment. Every text the reader can copy
// has one. `reveal` shows it only while the pointer is over its `.copy-host`
// or focus is in it, for text that repeats down a list; `corner` sets it in
// the host's top right corner over the text.
// `children` show before the icon, as a command beside its copy mark; `class` sizes that wider button.
export function CopyButton({ text, tip = "Copy", label = tip, reveal = false, corner = false, class: extra, children }: {
  text: () => string; tip?: string; label?: string; reveal?: boolean; corner?: boolean; class?: string; children?: ComponentChildren;
}) {
  return (
    <Button tactile={children ? "row" : "ghost"} class={`copy-button${reveal ? " reveal" : ""}${corner ? " corner" : ""}${extra ? ` ${extra}` : ""}`}
      tip={tip} aria-label={label}
      onClick={(event) => { event.stopPropagation(); void copyText(text(), event.currentTarget); }}>
      {children}
      <Icon name="copy" size={children ? 11 : 12} />
    </Button>
  );
}

// Text with its copy button in the top right corner, shown over the text
// while the pointer is on it, so the text keeps its full width. `class`
// styles the block that holds them, which shows `text` unless it has children.
export function Copyable({ text, class: extra, children }: { text: string; class?: string; children?: ComponentChildren }) {
  return (
    <div class={`copy-host${extra ? ` ${extra}` : ""}`}>
      {children ?? text}
      {text ? <CopyButton text={() => text} reveal corner /> : null}
    </div>
  );
}
