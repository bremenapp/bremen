// Text folded to a number of lines when it runs longer. Folded, a chevron sits
// at the end of the last line over a fade, so the toggle costs no line of its
// own; opened, the turned chevron follows the text.
//
// Product decision: the toggle is a chevron, not words, so a folded report
// keeps its own language to the line's end; VoiceOver reads Show more or Show
// less with the expanded state, and it is a real button for the keyboard.
import type { ComponentChildren } from "preact";
import { useLayoutEffect, useRef, useState } from "preact/hooks";
import { Icon } from "./common";

export function Folded({ lines, ground = "var(--sheet)", onToggle, children }: {
  lines: number;
  // What the text sits on, for the fade under the chevron.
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
  const button = (
    <button type="button" class={`tactile ghost folded-toggle${open ? " open" : ""}`}
      aria-label={open ? "Show less" : "Show more"} aria-expanded={open} onClick={toggle}>
      <Icon name="chevronDown" size={10} />
    </button>
  );
  return (
    <div class="folded">
      <div ref={body} class="folded-body" style={open ? undefined : { WebkitLineClamp: lines, lineClamp: lines }}>
        {children}
      </div>
      {long && !open ? <span class="folded-more" style={{ "--ground": ground }}>{button}</span> : null}
      {open ? button : null}
    </div>
  );
}
