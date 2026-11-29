// Role marks are ink outlines distinguished by shape, never by color. Paths are
// the canvas symbols in their 16×16 coordinate space.
import type { JSX } from "preact";
import type { RoleSymbol } from "../native/types";
import { ProductMark } from "./ProductMark";

const OUTLINES: Record<RoleSymbol, string> = {
  compass: "M8 1.7a6.3 6.3 0 1 1 0 12.6A6.3 6.3 0 0 1 8 1.7z",
  magnifying_glass: "M7 2.6a4.4 4.4 0 1 1 0 8.8 4.4 4.4 0 0 1 0-8.8zM10.3 10.3l3.5 3.5",
  layers: "M8 1.8l5.8 3-5.8 3-5.8-3L8 1.8zM2.2 8 8 11l5.8-3M2.2 11.2 8 14.2l5.8-3",
  nodes: "M3.8 2.2a1.8 1.8 0 1 1 0 3.6 1.8 1.8 0 0 1 0-3.6zM12.2 2.2a1.8 1.8 0 1 1 0 3.6 1.8 1.8 0 0 1 0-3.6zM8 10.4a1.8 1.8 0 1 1 0 3.6 1.8 1.8 0 0 1 0-3.6zM5.6 4h4.8M4.7 5.6l2.4 4.9M11.3 5.6l-2.4 4.9",
  code: "M5.3 4.6 1.9 8l3.4 3.4M10.7 4.6 14.1 8l-3.4 3.4M9.2 3 6.8 13",
  shield_check: "M8 1.7l5.2 2v4.1c0 3-2.3 5.2-5.2 6.4-2.9-1.2-5.2-3.4-5.2-6.4V3.7zM5.6 8.1l1.7 1.7 3.2-3.4",
  cursor: "M3.6 2.2v10.4l2.7-2.5 2 4.2 1.9-.9-2-4.1h3.7z",
  sparkles: "M8 1.6C8.5 5 11 7.5 14.4 8 11 8.5 8.5 11 8 14.4 7.5 11 5 8.5 1.6 8 5 7.5 7.5 5 8 1.6z",
  pen: "M3 13l.9-3.4 6.7-6.7 2.5 2.5-6.7 6.7zM9.2 4.3l2.5 2.5",
  brush: "M13.6 2.4 8.6 7.4M9.4 8.8c.2 3-3.2 4.8-7 4.8 0 0 1-5 4.8-7z",
  eye: "M1.5 8S3.9 3.6 8 3.6 14.5 8 14.5 8 12.1 12.4 8 12.4 1.5 8 1.5 8zM8 6a2 2 0 1 1 0 4 2 2 0 0 1 0-4z",
  flask: "M6 2h4M6.8 2v4.2L3 12.6c-.5.9.1 1.9 1.1 1.9h7.8c1 0 1.6-1 1.1-1.9L9.2 6.2V2M4.8 10h6.4",
  book: "M2.5 3.5c2-.8 3.8-.6 5.5.8 1.7-1.4 3.5-1.6 5.5-.8v9c-2-.8-3.8-.6-5.5.8-1.7-1.4-3.5-1.6-5.5-.8zM8 4.3v9",
  bug: "M8 5a3 3 0 0 1 3 3v2a3 3 0 0 1-6 0V8a3 3 0 0 1 3-3zM6.5 5a1.5 1.5 0 0 1 3 0M2.5 8.5H5M11 8.5h2.5M3 5.5 5 7M13 5.5 11 7M3 12l2-1M13 12l-2-1",
  rocket: "M8 1.6c2.1 1.5 3.1 3.8 3.1 6.6v2.9H4.9V8.2c0-2.8 1-5.1 3.1-6.6zM4.9 8.8 2.7 11.2v2l2.2-1.2M11.1 8.8l2.2 2.4v2l-2.2-1.2M6.9 13.3 8 14.6l1.1-1.3",
};

export function RoleMark({ symbol, size = 14, color = "currentColor" }: {
  symbol: RoleSymbol; size?: number; color?: string;
}) {
  return (
    <svg width={size} height={size} viewBox="0 0 16 16" aria-hidden="true">
      <path d={OUTLINES[symbol]} fill="none" stroke={color} stroke-width={1.6} stroke-linecap="round" stroke-linejoin="round" />
      {/* The compass needle is the only filled part of a role mark. */}
      {symbol === "compass" ? <path d="M10.7 5.3 9.1 9.1 5.3 10.7 6.9 6.9z" fill={color} /> : null}
    </svg>
  );
}

// Two-ink drawings: a for the quiet ink, b for the light ink, cut for the tile.
function drawing(symbol: RoleSymbol): JSX.Element | null {
  const line = { fill: "none", "stroke-linecap": "round" as const, "stroke-linejoin": "round" as const };
  switch (symbol) {
    case "sparkles": // Quick: a bolt.
      return <path class="a" d="M9.6 1.4 3.4 9.2h4.1L6.4 14.6l6.2-7.8H8.5z" />;
    case "layers": // Product: a flag.
      return (
        <>
          <rect class="b" x="3.4" y="2.4" width="1.5" height="11.2" rx="0.75" />
          <path class="a" d="M4.9 3h7.4l-1.9 2.9 1.9 2.9H4.9z" />
        </>
      );
    case "pen": // Design: a nib.
      return (
        <>
          <rect class="b" x="5" y="1.8" width="6" height="2.3" rx="0.7" />
          <path class="a" d="M5.2 5h5.6l1.4 4L8 14.2 3.8 9z" />
          <circle class="cut" cx="8" cy="8.7" r="1.05" />
          <rect class="cut" x="7.6" y="9.6" width="0.8" height="3.4" rx="0.4" />
        </>
      );
    case "nodes":
      return (
        <>
          <path class="sb" {...line} stroke-width="1.1" d="M5.4 4.8l5.2 2.5M10.6 8.7l-5.2 2.5" />
          <circle class="a" cx="3.8" cy="4" r="2" />
          <circle class="a" cx="12.2" cy="8" r="2" />
          <circle class="b" cx="3.8" cy="12" r="2" />
        </>
      );
    case "code":
      return (
        <>
          <path class="sa" {...line} stroke-width="1.3" d="M5.4 4.4 1.9 8l3.5 3.6M10.6 4.4 14.1 8l-3.5 3.6" />
          <path class="sb" {...line} stroke-width="1.2" d="M9.1 3.2 6.9 12.8" />
        </>
      );
    case "magnifying_glass":
      return (
        <>
          <circle class="sa" cx="6.9" cy="6.9" r="3.7" fill="none" stroke-width="1.4" />
          <path class="sb" {...line} stroke-width="1.8" d="M9.7 9.7 13 13" />
        </>
      );
    case "rocket": // Deploy.
      return (
        <>
          <path class="b" d="M4.9 8.6 2.6 11.1v2.3l2.3-1.1zM11.1 8.6l2.3 2.5v2.3l-2.3-1.1zM6.7 12.4h2.6L8 14.8z" />
          <path class="a" d="M8 1.4c2.2 1.5 3.3 3.9 3.3 6.8v3.4H4.7V8.2c0-2.9 1.1-5.3 3.3-6.8z" />
          <circle class="cut" cx="8" cy="6.6" r="1.25" />
        </>
      );
    case "flask":
    case "book": // Research.
      return (
        <>
          <rect class="b" x="5.8" y="1.8" width="4.4" height="1.3" rx="0.65" />
          <path class="b" d="M6.7 3.1h2.6v3.4l3.4 5.7q.6 2-1.1 2H4.4q-1.7 0-1.1-2l3.4-5.7z" />
          <path class="a" d="M4.9 10h6.2l1.6 2.2q.6 2-1.1 2H4.4q-1.7 0-1.1-2z" />
        </>
      );
    default:
      return null;
  }
}

// A role's mark on its tile, as every screen shows a role: the object people
// link to the job in two inks on a 16 grid. The Lead is the B on ink. A symbol
// without a two-ink drawing shows its outline.
// Product decision: in conversations and lists, marks are not solid ink. Role
// marks draw in quiet gray with 1.1–1.8pt strokes, and the Lead mark is a brass
// B on a soft tile with the same edge as role tiles.
// A tile's corner for its size, shared by role and team tiles.
export function tileRadius(size: number): number {
  return size >= 28 ? 7 : size >= 22 ? 6 : 5;
}

// While a role works a thin arc travels around its tile; while the Lead
// thinks or works its B's four parts part and gather like a breath. One motion
// for whoever is working, and none for anyone else. With Reduce Motion both
// stop and a still piece of arc stays on the one working.
// A bare mark has no tile: the conversation draws marks this way, and the arc
// around it is a circle.
export function RoleTile({ symbol, size = 28, working = false, bare = false }: {
  symbol: RoleSymbol; size?: number; working?: boolean; bare?: boolean;
}) {
  const radius = bare ? size / 2 : tileRadius(size);
  const art = symbol === "compass" ? null : drawing(symbol);
  const lead = symbol === "compass";
  // Product decision: a bare B fills 90% of its square, a tiled one 70%.
  const mark = size * (bare ? 0.9 : 0.7);
  return (
    <span
      class={`role-tile${lead ? " lead" : ""}${working ? " working" : ""}${bare ? " bare" : ""}`}
      style={{ width: size, height: size, borderRadius: radius }}
      aria-hidden="true"
    >
      {working ? <WorkingArc size={size} radius={radius} breathing={lead} /> : null}
      {symbol === "compass" ? (
        <span style={{ width: mark, height: mark, display: "block" }}>
          <ProductMark fill="var(--role-lead-mark)" />
        </span>
      ) : art ? (
        <svg width={size} height={size} viewBox="0 0 16 16">{art}</svg>
      ) : (
        <RoleMark symbol={symbol} size={size * (bare ? 1 : 0.64)} color="var(--role-ink)" />
      )}
    </span>
  );
}

// The arc around a working tile, 4pt outside it. For the Lead it shows only
// when motion is reduced, in place of the breath.
export function WorkingArc({ size, radius, breathing }: { size: number; radius: number; breathing: boolean }) {
  const box = size + 8;
  return (
    <svg class={`working-arc${breathing ? " still-only" : ""}`} viewBox={`0 0 ${box} ${box}`} aria-hidden="true">
      <rect x="1" y="1" width={box - 2} height={box - 2} rx={radius + 3} pathLength="100" />
    </svg>
  );
}
