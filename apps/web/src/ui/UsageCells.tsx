// One usage window as a row of cells, the one look usage has everywhere: the
// sidebar, its popover and the limit sheet. Product decision: a cell per tenth,
// lit in the provider's colour at full strength, a partly reached cell dimmer;
// at or past the saved cap (or a used-up window) the lit cells touching the cap
// are red.
// At or past the saved cap, or used up.
export function usageOver(used: number | null, cap: number | null): boolean {
  return used !== null && used >= Math.min(100, cap ?? 100);
}

export function UsageCells({ used, cap, tint, cells = 10, height = 5 }: {
  used: number | null; cap: number | null; tint: string; cells?: number; height?: number;
}) {
  const percent = used ?? 0;
  const lit = cells * Math.min(1, Math.max(0, percent / 100));
  const over = usageOver(used, cap);
  return (
    <div class="gauge-row" style={{ height }}>
      {Array.from({ length: cells }, (_, i) => {
        const amount = Math.min(1, Math.max(0, lit - i));
        // Include the lit cell touching the cap, even when the cap falls inside the last cell.
        const reachedCap = cap === null || i + amount >= cells * (cap / 100);
        const red = over && (percent >= 100 || reachedCap);
        const fill = amount > 0 ? (red ? "var(--red)" : tint) : "var(--gauge)";
        const opacity = amount > 0 ? 0.35 + 0.65 * amount : 1;
        return <span key={i} class="gauge-cell" style={{ background: fill, opacity }} />;
      })}
    </div>
  );
}
