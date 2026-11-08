// The whole conversation as Markdown, for ⌘A and ⌘C in the thread: the words
// each row shows, from the task's saved items rather than the drawn rows.
import { byLead, leadWords } from "../../app/thread";
import type { ThreadItem } from "../../native/types";
import { attachedMessage } from "./rows";

// `lead` names who signs the Lead's words: a role working alone signs its own.
export function conversationMarkdown(items: readonly Pick<ThreadItem, "value" | "summary_text">[], lead: string): string {
  const parts: string[] = [];
  // Lead entries in a row keep the one name above them all, as on screen.
  let named = false;
  for (const { value, summary_text: summary } of items) {
    if ("user" in value) {
      const message = attachedMessage(value.user.text);
      parts.push("**You**", ...[message.body.trim(), ...message.files.map((file) => `- ${file.name}`)].filter(Boolean));
    } else if (byLead(value)) {
      const words = leadWords(value);
      if (words.length && !named) parts.push(`**${lead}**`);
      named ||= words.length > 0;
      parts.push(...words);
      continue;
    } else if ("branch" in value) {
      const branch = value.branch._0;
      const ask = branch.title.split("\n").find((line) => line !== "");
      parts.push(ask && ask !== branch.role ? `**${branch.role}**: ${ask}` : `**${branch.role}**`);
      const report = branch.endReason === "error" ? branch.summary : summary ?? branch.summary;
      if (report?.trim()) parts.push(report.trim());
    } else {
      const [line] = Object.values(value) as { text: string }[];
      if (line?.text.trim()) parts.push(line.text.trim());
    }
    named = false;
  }
  return parts.join("\n\n");
}
