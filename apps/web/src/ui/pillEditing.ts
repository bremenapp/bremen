// Keeps a picked path whole while the text is edited: ← and → step over it,
// and a deletion that would cut into it removes all of it.
//
// Deletions are caught at beforeinput, not keydown. With an input method such
// as Korean active, WebKit hands Backspace to the input method, which answers
// with a deleteBackward: command. WebKit then sends keydown with keyCode 229
// and runs the deletion after it, whatever the keydown handler does. The
// deletion's beforeinput comes first on every input source, and cancelling it
// cancels the deletion.
import type { MentionRange } from "../app/mention";
import { composing, composingKey } from "./sendsOnReturn";

const BACKWARD = new Set(["deleteContentBackward", "deleteWordBackward"]);
const FORWARD = new Set(["deleteContentForward", "deleteWordForward"]);

// The text a deletion should take so it cuts no pill, or null to leave it
// alone. A deletion at a pill's edge takes the pill; a selection that ends
// inside one grows to cover it.
export function pillDeletion(ranges: readonly MentionRange[], start: number, end: number, inputType: string):
  { start: number; end: number } | null {
  const back = BACKWARD.has(inputType);
  if (!back && !FORWARD.has(inputType)) return null;
  if (start === end) {
    const range = ranges.find((r) => (back ? r.end : r.start) === start);
    return range ? { start: range.start, end: range.end } : null;
  }
  const from = ranges.find((r) => start > r.start && start < r.end)?.start ?? start;
  const to = ranges.find((r) => end > r.start && end < r.end)?.end ?? end;
  return from === start && to === end ? null : { start: from, end: to };
}

// `ranges` reads the pills in the field's current text; `moved` hears where a
// step over a pill left the caret.
export function pillEditing(field: HTMLTextAreaElement, ranges: () => readonly MentionRange[],
  moved: (caret: number) => void): () => void {
  const keydown = (event: KeyboardEvent) => {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    if (event.defaultPrevented || composingKey(event) || event.shiftKey || event.metaKey || event.ctrlKey || event.altKey) return;
    const caret = field.selectionStart;
    if (caret !== field.selectionEnd) return;
    const back = event.key === "ArrowLeft";
    const range = ranges().find((r) => (back ? r.end : r.start) === caret);
    if (!range) return;
    const to = back ? range.start : range.end;
    field.setSelectionRange(to, to);
    moved(to);
    event.preventDefault();
  };
  const beforeinput = (event: InputEvent) => {
    if (event.isComposing || composing(field)) return;
    const take = pillDeletion(ranges(), field.selectionStart, field.selectionEnd, event.inputType);
    if (!take) return;
    event.preventDefault();
    // Deleted as an edit, so Undo brings the pill back.
    field.setSelectionRange(take.start, take.end);
    if (!field.ownerDocument.execCommand("delete")) {
      field.value = field.value.slice(0, take.start) + field.value.slice(take.end);
      field.setSelectionRange(take.start, take.start);
      field.dispatchEvent(new Event("input", { bubbles: true }));
    }
    moved(take.start);
  };
  field.addEventListener("keydown", keydown);
  field.addEventListener("beforeinput", beforeinput);
  return () => {
    field.removeEventListener("keydown", keydown);
    field.removeEventListener("beforeinput", beforeinput);
  };
}
