// Keeps the page's console errors and warnings and its uncaught errors, so a
// role can read them. It runs in the page's own world, where they happen; the
// page can change what it holds, and the role reads it as page data.
(() => {
  if (window.__bremenConsole) return;
  // Product decision: the latest 100 entries, each up to 2,000 characters.
  const kept = (window.__bremenConsole = []);
  const keep = (level, parts) => {
    const message = parts
      .map((part) => {
        if (part instanceof Error) return `${part}${part.stack ? `\n${part.stack}` : ""}`;
        if (typeof part === "string") return part;
        try {
          return JSON.stringify(part);
        } catch {
          return String(part);
        }
      })
      .join(" ")
      .slice(0, 2000);
    kept.push(`${level}: ${message}`);
    if (kept.length > 100) kept.shift();
  };
  for (const level of ["error", "warn"]) {
    const original = console[level];
    console[level] = function (...parts) {
      keep(level, parts);
      return original.apply(this, parts);
    };
  }
  addEventListener("error", (event) => {
    keep("uncaught", [event.error ?? `${event.message} (${event.filename}:${event.lineno})`]);
  });
  addEventListener("unhandledrejection", (event) => keep("unhandled rejection", [event.reason]));
})();
