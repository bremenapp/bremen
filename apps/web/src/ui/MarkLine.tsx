// A problem as one line: the red mark and a short name, then the platform's or
// the system's own words in quiet mono. When the words run past the line or
// break across lines, the name opens them in place. `children` are the one
// action that fixes it, at the line's end.
//
// Product decision: only the mark and the name are red; Bremen does not reword
// the words, so they read as the CLI, Git or the store reported them.
import type { ComponentChildren } from "preact";
import { useId, useLayoutEffect, useRef, useState } from "preact/hooks";
import { Chevron, ProblemMark } from "./common";

export function MarkLine({ title, text, children }: { title: string; text: string; children?: ComponentChildren }) {
  const [open, setOpen] = useState(false);
  const [long, setLong] = useState(false);
  const words = useRef<HTMLSpanElement>(null);
  const id = useId();
  useLayoutEffect(() => {
    const element = words.current;
    if (!element || open) return;
    // One line shows; more lines or a cut-off end can open.
    const measure = () => setLong(text.includes("\n") || element.scrollWidth > element.clientWidth + 1);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [open, text]);
  const opens = long || open;
  return (
    <div class={`mark-line${open ? " open" : ""}`}>
      <ProblemMark />
      {/* Always an enabled button, so a line that changes width never drops focus. */}
      <button type="button" class="mark-title" aria-disabled={!opens} aria-expanded={opens ? open : undefined}
        aria-controls={opens ? id : undefined} aria-description={opens ? "Shows the full error" : undefined}
        onClick={() => { if (opens) setOpen(!open); }}>
        <span class="mark-name">{title}</span>{opens ? <Chevron open={open} /> : null}
      </button>
      {text ? <span ref={words} id={id} class="mark-text selectable">{text}</span> : null}
      {children ? <span class="mark-actions">{children}</span> : null}
    </div>
  );
}
