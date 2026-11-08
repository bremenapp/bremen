// Bremen's mark (the canvas's Bremen board): a B cut into four different parts,
// two bars, a half circle and a rounded block, drawn in a 64-point box. The app
// shows it where an app shows its mark: first run, the new task screen and
// dialogs, and small at a task's top right, where it opens the panel.
const PARTS = [
  "M14 7h8a2 2 0 0 1 2 2v19a2 2 0 0 1-2 2h-8a2 2 0 0 1-2-2V9a2 2 0 0 1 2-2z",
  "M27 7h7a11.5 11.5 0 0 1 0 23h-7z",
  "M14 33h8a2 2 0 0 1 2 2v20a2 2 0 0 1-2 2h-8a2 2 0 0 1-2-2V35a2 2 0 0 1 2-2z",
  "M27 33h17a8 8 0 0 1 8 8v8a8 8 0 0 1-8 8H27z",
];

// One part in reading order, or the whole B.
export function ProductMark({ part, fill = "url(#bremen-brass)" }: { part?: number; fill?: string }) {
  return (
    <svg viewBox="0 0 64 64" aria-hidden="true">
      <defs>
        {/* Polished brass, the Bremen statue's donkey legs rubbed gold by visitors;
            deeper on the light appearance's porcelain tile. */}
        <linearGradient id="bremen-brass" x1="0" y1="0" x2="1" y2="1">
          <stop offset="0" style={{ stopColor: "var(--brass-stop-0)" }} />
          <stop offset="0.5" style={{ stopColor: "var(--brass-stop-1)" }} />
          <stop offset="1" style={{ stopColor: "var(--brass-stop-2)" }} />
        </linearGradient>
      </defs>
      {PARTS.map((d, i) => (part === undefined || part === i ? <path key={i} class={`mark-part p${i}`} d={d} fill={fill} /> : null))}
    </svg>
  );
}

// The mark on its tile, as on the app icon in the current appearance.
export function ProductBadge({ size = 32 }: { size?: number }) {
  return (
    <span class="product-badge" style={{ width: size, height: size, borderRadius: size * 0.25, padding: size * 0.16 }}>
      <ProductMark />
    </span>
  );
}
