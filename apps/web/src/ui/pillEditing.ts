// Keeps a picked path whole while the text is edited: the caret never stops
// inside it, and a deletion that would cut into it removes all of it.
//
// Deletions are caught at beforeinput, not keydown. With an input method such
// as Korean active, WebKit hands Backspace to the input method, which answers
// with a deleteBackward: command. WebKit then sends keydown with keyCode 229
// and runs the deletion after it, whatever the keydown handler does. The
// deletion's beforeinput comes first on every input source, and cancelling it
// cancels the deletion. The caret is moved out of a pill on selectionchange,
// since WebKit sends no click for a press in a field that already has focus.
import { caretOutside, rangeAround, type MentionRange } from "../app/mention";
import { composing } from "./sendsOnReturn";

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
  const from = rangeAround(ranges, start)?.start ?? start;
  const to = rangeAround(ranges, end)?.end ?? end;
  return from === start && to === end ? null : { start: from, end: to };
}

// `ranges` reads the pills in the field's current text.
export function pillEditing(field: HTMLTextAreaElement, ranges: () => readonly MentionRange[]): () => void {
  // Where the caret was, so one moved into a pill leaves on the side it came from.
  let last = field.selectionStart;
  // Every caret move ends here, whether it came from a click, an arrow key
  // the input method took, or an edit. WebKit sends no click for a press on
  // text that is already focused, so a click handler would miss it.
  const selectionchange = () => {
    const caret = field.selectionStart;
    if (caret !== field.selectionEnd || composing(field)) return;
    last = caretOutside(ranges(), caret, last);
    if (last !== caret) field.setSelectionRange(last, last);
  };
  const beforeinput = (event: InputEvent) => {
    if (!event.inputType.startsWith("delete") || event.isComposing || composing(field)) return;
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
    last = take.start;
  };
  field.addEventListener("selectionchange", selectionchange);
  field.addEventListener("beforeinput", beforeinput);
  return () => {
    field.removeEventListener("selectionchange", selectionchange);
    field.removeEventListener("beforeinput", beforeinput);
  };
}
