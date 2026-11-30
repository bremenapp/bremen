// A comment for the Lead that waits to be sent, and the box that writes one:
// on a diff's lines, on a row of the plan, or as the reason for a rewind.
// A card's `label` says what it points at; the box sits where it points.
import { useEffect, useRef, useState } from "preact/hooks";
import { Icon } from "./common";
import { sendsOnReturn } from "./sendsOnReturn";

export function CommentCard({ label, text, edit, remove }: { label: string; text: string; edit: () => void; remove: () => void }) {
  return (
    <div class="comment-card">
      <div class="comment-card-head">
        <span class="comment-card-label">{label}</span>
        <span class="spacer" />
        <button type="button" class="comment-card-action" onClick={edit}>Edit</button>
        <button type="button" class="comment-card-action" onClick={remove}>Delete</button>
      </div>
      <div class="comment-card-text">{text}</div>
    </div>
  );
}

// Return adds the comment, Shift-Return starts a new line and Escape cancels.
// `blocked`: the words cannot go yet; they stay in the box until they can.
// `info`: a quiet fact at the box's foot, such as which role wrote the line.
// Product decision: the box is ringed in ink like a focused field, its button
// at the foot names Return; Cancel stays as quiet text.
export function CommentEditor({ initial = "", label, info, save, cancel, placeholder = "Comment for the Lead", action = initial ? "Save" : "Add comment", blocked = false }: {
  initial?: string; label?: string; info?: string; save: (text: string) => void; cancel: () => void; placeholder?: string; action?: string; blocked?: boolean;
}) {
  const [text, setText] = useState(initial);
  const field = useRef<HTMLTextAreaElement>(null);
  const ready = text.trim() !== "";
  // Reads the field itself: a Hangul syllable committed by Return is not in `text` yet.
  const submit = () => {
    const value = field.current?.value.trim() ?? "";
    if (value && !blocked) save(value);
  };
  const latest = useRef(submit);
  latest.current = submit;
  useEffect(() => {
    const element = field.current;
    if (!element) return;
    element.focus();
    return sendsOnReturn(element, () => latest.current());
  }, []);
  return (
    <div class="comment-card editing">
      {label ? <div class="comment-card-head"><span class="comment-card-label">{label}</span></div> : null}
      <textarea ref={field} class="comment-card-field" rows={1} value={text} placeholder={placeholder} aria-label={label ?? placeholder}
        onInput={(event) => setText(event.currentTarget.value)}
        onKeyDown={(event) => { if (event.key === "Escape") { event.preventDefault(); cancel(); } }} />
      <div class="comment-card-foot">
        {info ? <span class="comment-card-info">{info}</span> : null}
        <span class="spacer" />
        <button type="button" class="comment-card-action" onClick={cancel}>Cancel</button>
        <button type="button" class="comment-card-add" disabled={!ready || blocked} onClick={submit}>
          {action}<Icon name="return" size={10} />
        </button>
      </div>
    </div>
  );
}
