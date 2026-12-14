// Unsent input belongs to a task across pane changes. Keep its receipt until
// the host confirms delivery, and each sheet draft while its request stands.
import type { ControlSnapshot } from "../native/types";
import type { TaskAttachment } from "./model";
import { forgetReviews, restoreReviews } from "./review";
import { SheetDraft, sheetKeys } from "./sheet";
import { openTaskStorage, readTaskState, writeTaskState } from "./taskStorage";
import { forgetViewed, resetViewed } from "./viewed";

export interface Receipt {
  text: string;
  reply: number | null;
  to: number | null;
  id: string;
  queue?: boolean;
}

interface Draft {
  text: string;
  attachments: TaskAttachment[];
  explained?: number;
  receipt?: Receipt;
  pending?: Receipt[];
  separateInput?: boolean;
  roles?: Record<string, string>;
}

export class TaskDrafts {
  private entries = new Map<number, Draft>();

  open(directory: string, reset = false, onError?: () => void): number[] {
    const ids = openTaskStorage(directory, reset, onError);
    this.entries.clear();
    this.sheetDrafts.clear();
    for (const id of ids) {
      const saved = readTaskState<Draft>(`draft:${id}`);
      if (typeof saved?.text !== "string" || !Array.isArray(saved.attachments)) continue;
      // Older versions kept the last send in the box until confirmation.
      if (!saved.separateInput && saved.pending?.some(p => p.text === saved.text)) saved.text = "";
      this.entries.set(id, saved);
    }
    restoreReviews();
    resetViewed();
    return ids.filter(id => this.hasInput(id));
  }

  private save(id: number, change: Partial<Draft>): void {
    const entry = { text: "", attachments: [], ...this.entries.get(id), ...change, separateInput: true };
    const keep = entry.roles || entry.explained || entry.text || entry.attachments.length || entry.receipt || entry.pending?.length;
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
  role(id: number, entry: string): string {
    return this.entries.get(id)?.roles?.[entry] ?? "";
  }
  rememberRole(id: number, entry: string, text: string): void {
    const roles = { ...this.entries.get(id)?.roles };
    if (text) roles[entry] = text;
    else delete roles[entry];
    this.save(id, { roles: Object.keys(roles).length ? roles : undefined });
  }
  attachments(id: number): TaskAttachment[] {
    return this.entries.get(id)?.attachments ?? [];
  }
  hasInput(id: number): boolean {
    return !!(this.text(id).trim() || this.entries.get(id)?.pending?.length);
  }
  remember(id: number, draft: string): void {
    this.save(id, { text: draft });
  }
  // A sent message leaves the draft, and its attachments with it.
  clearSent(id: number, sent: string, attachments: readonly TaskAttachment[], delivery?: string): void {
    this.save(id, {
      ...this.delivered(id, delivery),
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
  messageReceipt(id: number, text: string, reply: number | null, to: number | null = null, queue?: boolean): Receipt {
    const entry = this.entries.get(id);
    const saved = entry?.receipt;
    if (queue === undefined && saved?.text === text && saved.to === to) return saved;
    const receipt = { text, reply, to, id: crypto.randomUUID().toUpperCase(), ...(queue === undefined ? {} : { queue }) };
    if (queue === undefined) this.save(id, { receipt });
    else this.save(id, { pending: [...(entry?.pending ?? []), receipt], text: "" });
    return receipt;
  }

  retry(id: number) {
    const item = this.entries.get(id)?.pending?.[0];
    return item ? { ...item, error: "Delivery not confirmed", uncertain: true } : null;
  }

  private delivered(id: number, delivery?: string): Partial<Draft> {
    const entry = this.entries.get(id);
    return delivery && entry?.receipt?.id !== delivery
      ? { pending: entry?.pending?.filter(item => item.id !== delivery) }
      : { receipt: undefined };
  }
  messageDelivered(id: number, delivery?: string): void {
    this.save(id, this.delivered(id, delivery));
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
