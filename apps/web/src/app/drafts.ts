// Unsent input belongs to a task across pane changes. Keep its receipt until
// the host confirms delivery, and each sheet draft while its request stands.
import type { ControlSnapshot } from "../native/types";
import type { TaskAttachment } from "./model";
import { forgetReviews, restoreReviews } from "./review";
import { SheetDraft, sheetKeys } from "./sheet";
import { openTaskStorage, readTaskState, writeTaskState } from "./taskStorage";
import { forgetViewed, resetViewed } from "./viewed";

interface Draft {
  text: string;
  attachments: TaskAttachment[];
  explained?: number;
  receipt?: { text: string; reply: number | null; to: number | null; id: string };
}

export class TaskDrafts {
  private entries = new Map<number, Draft>();

  open(directory: string, reset = false, onError?: () => void): number[] {
    const ids = openTaskStorage(directory, reset, onError);
    this.entries.clear();
    this.sheetDrafts.clear();
    for (const id of ids) {
      const saved = readTaskState<Draft>(`draft:${id}`);
      if (typeof saved?.text === "string" && Array.isArray(saved.attachments)) this.entries.set(id, saved);
    }
    restoreReviews();
    resetViewed();
    return ids.filter(id => this.text(id).trim());
  }

  private save(id: number, change: Partial<Draft>): void {
    const entry = { text: "", attachments: [], ...this.entries.get(id), ...change };
    const keep = entry.explained || entry.text || entry.attachments.length || entry.receipt;
    if (keep) this.entries.set(id, entry);
    else this.entries.delete(id);
    writeTaskState(`draft:${id}`, keep ? entry : null);
  }

  // What the user chose and wrote on each task's sheet, while its request stands.
  private sheetDrafts = new Map<number, Map<string, SheetDraft>>();
  explainedRewind(id: number): number | null {
    return this.entries.get(id)?.explained ?? null;
  }
  rewindExplained(id: number, explained: number): void {
    this.save(id, { explained });
  }
  text(id: number): string {
    return this.entries.get(id)?.text ?? "";
  }
  attachments(id: number): TaskAttachment[] {
    return this.entries.get(id)?.attachments ?? [];
  }
  remember(id: number, draft: string): void {
    this.save(id, { text: draft });
  }
  // A sent message leaves the draft, and its attachments with it.
  clearSent(id: number, sent: string, attachments: readonly TaskAttachment[]): void {
    this.save(id, {
      receipt: undefined,
      text: this.text(id) === sent ? "" : this.text(id),
      attachments: this.attachments(id).filter(item => !attachments.some(sentItem => sentItem.id === item.id)),
    });
  }
  attach(owner: number, item: TaskAttachment): TaskAttachment[] {
    const list = [...this.attachments(owner), item];
    this.save(owner, { attachments: list });
    return list;
  }
  removeAttachment(task: number, id: string): TaskAttachment[] {
    const list = this.attachments(task).filter((a) => a.id !== id);
    this.save(task, { attachments: list });
    return list;
  }
  // A failed response may follow a committed answer. Keep its original
  // question and identity even after a refresh shows the next workflow state.
  messageReceipt(id: number, text: string, reply: number | null, to: number | null = null): NonNullable<Draft["receipt"]> {
    const saved = this.entries.get(id)?.receipt;
    if (saved?.text !== text || saved.to !== to) {
      this.save(id, { receipt: { text, reply, to, id: crypto.randomUUID().toUpperCase() } });
    }
    return this.entries.get(id)?.receipt!;
  }
  messageDelivered(id: number): void {
    this.save(id, { receipt: undefined });
  }

  // The draft of a task's sheet for one request (app/sheet.ts sheetKey).
  sheet(task: number, key: string): SheetDraft {
    let drafts = this.sheetDrafts.get(task);
    if (!drafts) this.sheetDrafts.set(task, (drafts = new Map()));
    let draft = drafts.get(key);
    if (!draft) drafts.set(key, (draft = new SheetDraft(key)));
    return draft;
  }
  // A request that is answered, withdrawn or replaced takes its draft along;
  // one waiting behind another keeps it.
  dropStaleSheet(task: number, control: ControlSnapshot): void {
    const drafts = this.sheetDrafts.get(task);
    if (!drafts) return;
    const standing = new Set(sheetKeys(control));
    for (const key of drafts.keys()) if (!standing.has(key)) drafts.delete(key);
  }

  forget(id: number): void {
    forgetReviews(id);
    forgetViewed(id);
    this.entries.delete(id);
    this.sheetDrafts.delete(id);
    writeTaskState(`draft:${id}`, null);
  }
}
