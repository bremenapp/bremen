// Text folded to a number of lines when it runs longer. Folded, Show more sits
// at the end of the last line over a fade, so the toggle costs no line of its
// own; opened, Show less follows the text.
import type { ComponentChildren } from "preact";
import { useLayoutEffect, useRef, useState } from "preact/hooks";

export function Folded({ lines, ground = "var(--sheet)", onToggle, children }: {
  lines: number;
  // What the text sits on, for the fade under Show more.
  ground?: string;
  // Told before the height changes, so a scrolling list can keep its place.
  onToggle?: () => void;
  children: ComponentChildren;
}) {
  const [open, setOpen] = useState(false);
  const [long, setLong] = useState(false);
  const body = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const element = body.current;
    if (!element || open) return;
    const measure = () => setLong(element.scrollHeight > element.clientHeight + 1);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [open, children]);
  const toggle = () => {
    onToggle?.();
    setOpen(!open);
  };
  return (
    <div class="folded">
      <div ref={body} class="folded-body" style={open ? undefined : { WebkitLineClamp: lines, lineClamp: lines }}>
        {children}
      </div>
      {long && !open ? (
        <span class="folded-more" style={{ "--ground": ground }}>
          <button type="button" class="tactile ghost" onClick={toggle}>Show more</button>
        </span>
      ) : null}
      {open ? <button type="button" class="tactile ghost folded-less" onClick={toggle}>Show less</button> : null}
    </div>
  );
}
