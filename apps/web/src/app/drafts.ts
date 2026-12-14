// Unsent input belongs to a task across pane changes. Keep its receipt until
// the host confirms delivery, and each sheet draft while its request stands.
import type { ControlSnapshot } from "../native/types";
import type { TaskAttachment } from "./model";
import { SheetDraft, sheetKeys } from "./sheet";

import { reviews, removeComments, type ReviewComment, type PlanComment } from "./review";

interface Draft {
  text: string;
  attachments: TaskAttachment[];
  explained?: number;
  receipt?: { text: string; reply: number | null; to: number | null; id: string };
  comments?: ReviewComment[];
  plan?: PlanComment[];
}

let stopSavingReviews: (() => void) | undefined;

export class TaskDrafts {
  private entries = new Map<number, Draft>();
  private prefix = "";

  open(directory: string, reset = false): number[] {
    stopSavingReviews?.();
    this.prefix = "draft:" + JSON.stringify(directory) + ":";
    this.entries.clear();
    try {
      for (let i = localStorage.length - 1; i >= 0; i--) {
        const key = localStorage.key(i);
        if (!key?.startsWith(this.prefix)) continue;
        if (reset) {
          localStorage.removeItem(key);
          continue;
        }
        const id = Number(key.slice(this.prefix.length));
        try {
          const entry = JSON.parse(localStorage.getItem(key)!) as Draft;
          if (Number.isSafeInteger(id) && typeof entry.text === "string" && Array.isArray(entry.attachments)) this.entries.set(id, entry);
        } catch {
          // One damaged entry must not hide the others.
        }
      }
    } catch {
      // Storage unavailable. Drafts still survive pane changes.
    }
    const entries = [...this.entries.values()];
    reviews.set({ comments: entries.flatMap(e => e.comments ?? []), plan: entries.flatMap(e => e.plan ?? []) });
    stopSavingReviews = reviews.subscribe(() => {
      const { comments, plan } = reviews.state;
      const ids = new Set([...comments, ...plan].map(c => c.task));
      for (const [id, e] of this.entries) if (e.comments?.length || e.plan?.length) ids.add(id);
      for (const id of ids) this.save(id, { comments: comments.filter(c => c.task === id), plan: plan.filter(c => c.task === id) });
    });
    return [...this.entries.keys()].filter(id => this.text(id).trim());
  }

  private save(id: number, change: Partial<Draft>): void {
    const entry = { text: "", attachments: [], ...this.entries.get(id), ...change };
    const keep = entry.explained || entry.text || entry.attachments.length || entry.receipt || entry.comments?.length || entry.plan?.length;
    if (keep) this.entries.set(id, entry);
    else this.entries.delete(id);
    if (!this.prefix) return;
    try {
      if (keep) localStorage.setItem(this.prefix + id, JSON.stringify(entry));
      else localStorage.removeItem(this.prefix + id);
    } catch {
      // Quota exhausted. Keep working in memory.
    }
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
  clearSent(id: number, sent: string, attachments: boolean): void {
    this.save(id, { text: this.text(id) === sent ? "" : this.text(id), ...(attachments ? { attachments: [] } : {}) });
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
  messageReceipt(id: number, text: string, reply: number | null, to: number | null = null): { text: string; reply: number | null; to: number | null; id: string } {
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
    const { comments, plan } = reviews.state;
    removeComments([...comments, ...plan].filter(c => c.task === id).map(c => c.id));
    this.entries.delete(id);
    this.sheetDrafts.delete(id);
    this.save(id, { receipt: undefined });
  }
}
