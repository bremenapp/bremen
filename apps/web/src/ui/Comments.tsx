// A comment for the Lead that waits to be sent, and the box that writes one:
// on a diff's lines, on a row of the plan, or as the reason for a rewind.
// `label` says what it points at.
import { useEffect, useRef, useState } from "preact/hooks";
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
export function CommentEditor({ initial = "", label, save, cancel, placeholder = "Comment for the Lead", action = initial ? "Save" : "Add Comment", blocked = false }: {
  initial?: string; label: string; save: (text: string) => void; cancel: () => void; placeholder?: string; action?: string; blocked?: boolean;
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
      <div class="comment-card-head"><span class="comment-card-label">{label}</span></div>
      <textarea ref={field} class="text-field comment-card-field" rows={2} value={text} placeholder={placeholder}
        onInput={(event) => setText(event.currentTarget.value)}
        onKeyDown={(event) => { if (event.key === "Escape") { event.preventDefault(); cancel(); } }} />
      <div class="dialog-buttons">
        <button type="button" class="dialog-button secondary" onClick={cancel}>Cancel</button>
        <button type="button" class="dialog-button primary" disabled={!ready || blocked} onClick={submit}>{action}</button>
      </div>
    </div>
  );
}
