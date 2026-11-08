// The thread's outline: a tick on the conversation's right edge for each
// message the user sent, drawn from the items on screen. Only loaded pages
// have ticks; an earlier page adds its ticks above when it joins.
import { memo } from "preact/compat";
import type { TrunkEntry } from "../../app/thread";
import { taskTitle } from "../../app/text";
import { attachedMessage } from "./rows";

// Product decision: the outline shows once the conversation is over three
// window heights and holds at least two messages from the user.
const SCREENS = 3;
const MESSAGES = 2;
// Product decision: a tip shows at most 80 characters of the first line.
const TIP_LENGTH = 80;
// Product decision: the message being read is the last one whose top has
// passed a third of the way down the window.
const READING_LINE = 1 / 3;

export interface Mark {
  readonly id: string;
  readonly line: string;
}

// The user's messages in order, each named by its first line, or by its first
// attached file when it has no words.
export function outlineMarks(items: readonly TrunkEntry[]): Mark[] {
  return items.flatMap((entry) => {
    if (!("user" in entry.value)) return [];
    const message = attachedMessage(entry.value.user.text);
    const line = taskTitle(message.body).trim() || message.files[0]?.name || "Message";
    return [{ id: entry.id, line: line.length > TIP_LENGTH ? `${line.slice(0, TIP_LENGTH - 1)}…` : line }];
  });
}

export function outlineShown(scrollHeight: number, clientHeight: number, marks: number): boolean {
  return marks >= MESSAGES && clientHeight > 0 && scrollHeight > clientHeight * SCREENS;
}

// The mark being read: the last whose top is above the reading line, the
// last mark at the end of the thread, else the first.
export function readingMark(tops: readonly number[], scrollTop: number, clientHeight: number, atEnd: boolean): number {
  if (tops.length === 0) return -1;
  if (atEnd) return tops.length - 1;
  const line = scrollTop + clientHeight * READING_LINE;
  return Math.max(tops.findLastIndex((top) => top <= line), 0);
}

export const Outline = memo(function Outline({ marks, reading, jump }: {
  marks: readonly Mark[]; reading: number; jump: (id: string) => void;
}) {
  return (
    <nav class="outline" aria-label="Messages">
      {marks.map((mark, index) => (
        <button key={mark.id} type="button" class="outline-mark" data-tip={mark.line} data-tip-side="left"
          aria-label={mark.line} aria-current={index === reading ? "location" : undefined}
          onClick={() => jump(mark.id)} />
      ))}
    </nav>
  );
});
