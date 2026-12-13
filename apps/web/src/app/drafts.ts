// Unsent input belongs to a task across pane changes. Keep its receipt until
// the host confirms delivery, and each sheet draft while its request stands.
import type { ControlSnapshot } from "../native/types";
import type { TaskAttachment } from "./model";
import { SheetDraft, sheetKeys } from "./sheet";

export class TaskDrafts {
  private drafts = new Map<number, string>();
  private attachmentDrafts = new Map<number, TaskAttachment[]>();
  private messageReceipts = new Map<number, { text: string; reply: number | null; to: number | null; id: string }>();
  // What the user chose and wrote on each task's sheet, while its request stands.
  private sheetDrafts = new Map<number, Map<string, SheetDraft>>();
  text(id: number): string {
    return this.drafts.get(id) ?? "";
  }
  attachments(id: number): TaskAttachment[] {
    return this.attachmentDrafts.get(id) ?? [];
  }
  remember(id: number, draft: string): void {
    this.drafts.set(id, draft);
  }
  // A sent message leaves the draft, and its attachments with it.
  clearSent(id: number, sent: string, attachments: boolean): void {
    if (this.drafts.get(id) === sent) this.drafts.set(id, "");
    if (attachments) this.attachmentDrafts.delete(id);
  }
  attach(owner: number, item: TaskAttachment): TaskAttachment[] {
    const list = [...this.attachments(owner), item];
    this.attachmentDrafts.set(owner, list);
    return list;
  }
  removeAttachment(task: number, id: string): TaskAttachment[] {
    const list = (this.attachmentDrafts.get(task) ?? []).filter((a) => a.id !== id);
    this.attachmentDrafts.set(task, list);
    return list;
  }
  // A failed response may follow a committed answer. Keep its original
  // question and identity even after a refresh shows the next workflow state.
  messageReceipt(id: number, text: string, reply: number | null, to: number | null = null): { text: string; reply: number | null; to: number | null; id: string } {
    const saved = this.messageReceipts.get(id);
    if (saved?.text !== text || saved.to !== to) {
      this.messageReceipts.set(id, { text, reply, to, id: crypto.randomUUID().toUpperCase() });
    }
    return this.messageReceipts.get(id)!;
  }
  messageDelivered(id: number): void {
    this.messageReceipts.delete(id);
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
    this.drafts.delete(id);
    this.attachmentDrafts.delete(id);
    this.sheetDrafts.delete(id);
    this.messageReceipts.delete(id);
  }
}
