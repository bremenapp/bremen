// Unsent input belongs to a task across pane changes. Keep its receipt until
// the host confirms delivery, and each sheet draft while its request stands.
import type { ControlSnapshot } from "../native/types";
import type { TaskAttachment } from "./model";
import { forgetReviews, hasReview, restoreReviews, reviewMessage, reviews, taskReview } from "./review";
import { SheetDraft, sheetKeys } from "./sheet";
import { openTaskStorage, readTaskState, validItems, writeTaskState } from "./taskStorage";
import { forgetViewed, resetViewed } from "./viewed";

export interface Receipt {
  text: string;
  reply: number | null;
  to: number | null;
  id: string;
  purpose?: "review" | "rewind";
  queue?: boolean;
  input?: { text: string; attachments: readonly TaskAttachment[] };
  failure?: { error: string; uncertain: boolean };
}

export interface QueueEdit {
  id: number;
  expectedText: string;
  text: string;
}

export interface RewindDraft {
  checkpoint: number;
  text: string;
}

interface Draft {
  rewind?: RewindDraft;
  queueEdit?: QueueEdit;
  text: string;
  attachments: TaskAttachment[];
  explained?: number;
  receipt?: Receipt; // Legacy single recipient.
  direct?: Receipt[];
  pending?: Receipt[];
  separateInput?: boolean;
  roles?: Record<string, string>;
}

export function attachment(a: TaskAttachment): boolean {
  return typeof a?.id === "string" && typeof a.name === "string" && typeof a.path === "string";
}

function receipt(r: Receipt): boolean {
  return typeof r?.id === "string" && !!r.id && typeof r.text === "string"
    && (r.reply === null || Number.isSafeInteger(r.reply)) && (r.to === null || Number.isSafeInteger(r.to))
    && (r.purpose === undefined || r.purpose === "review" || r.purpose === "rewind")
    && (r.queue === undefined || typeof r.queue === "boolean")
    && (r.input === undefined || (typeof r.input?.text === "string" && Array.isArray(r.input.attachments) && r.input.attachments.every(attachment)))
    && (r.failure === undefined || (typeof r.failure?.error === "string" && typeof r.failure.uncertain === "boolean"));
}

export class TaskDrafts {
  constructor(private readonly onChange?: (id: number) => void) {}
  // Only the host can distinguish a purged task from a recoverable one.
  private candidates = new Set<number>();
  private entries = new Map<number, Draft>();

  open(directory: string, reset = false, onError?: () => void, onDamage?: () => void, seen: readonly number[] = []): number[] {
    this.candidates = new Set(reset ? [] : seen);
    const reviewTasks: number[] = [];
    const ids = openTaskStorage(directory, reset, onError, this.candidates, reviewTasks);
    for (const id of ids) this.candidates.add(id);
    this.entries.clear();
    this.sheetDrafts.clear();
    let damaged = false;
    const report = () => { damaged = true; };
    for (const id of ids) {
      const saved = readTaskState<Draft>(`draft:${id}`);
      if (!saved || typeof saved !== "object" || Array.isArray(saved)) {
        damaged = true;
        continue;
      }
      // Repair only the in-memory copy. One bad field must not hide other drafts.
      if (typeof saved.text !== "string") { saved.text = ""; damaged = true; }
      saved.attachments = validItems(saved.attachments, attachment, report);
      if (saved.roles !== undefined) {
        if (!saved.roles || typeof saved.roles !== "object" || Array.isArray(saved.roles)) {
          delete saved.roles;
          damaged = true;
        } else {
          for (const [key, value] of Object.entries(saved.roles)) {
            if (typeof value !== "string") { delete saved.roles[key]; damaged = true; }
          }
        }
      }
      if (saved.rewind !== undefined && (!Number.isSafeInteger(saved.rewind?.checkpoint) || typeof saved.rewind.text !== "string")) {
        delete saved.rewind;
        damaged = true;
      }
      const edit = saved.queueEdit;
      if (edit !== undefined && (!Number.isSafeInteger(edit?.id) || typeof edit.expectedText !== "string" || typeof edit.text !== "string")) {
        delete saved.queueEdit;
        damaged = true;
      }
      if (saved.pending !== undefined) {
        saved.pending = validItems(saved.pending, receipt, report);
      }
      if (saved.direct !== undefined) saved.direct = validItems(saved.direct, receipt, report);
      if (saved.receipt !== undefined && !receipt(saved.receipt)) { delete saved.receipt; damaged = true; }
      // Older versions kept the last send in the box until confirmation.
      if (!saved.separateInput && saved.pending?.some(p => p.text === saved.text)) saved.text = "";
      if (saved.receipt) {
        saved.direct = [saved.receipt];
        delete saved.receipt;
      }
      // Older role sends stayed in the box. Keep a newer draft separate.
      for (const item of saved.direct ?? []) {
        if (item.to === null) continue;
        const key = `branch-${item.to}`;
        if (saved.roles?.[key] === item.text) delete saved.roles[key];
        (saved.pending ??= []).push(item);
      }
      saved.direct = saved.direct?.filter(item => item.to === null);
      // Only a page restart loses the in-flight request. Changing panes does not.
      for (const item of saved.pending ?? []) item.failure ??= { error: "Delivery not confirmed", uncertain: true };
      this.entries.set(id, saved);
    }
    restoreReviews(report, task => this.onChange?.(task), reviewTasks);
    for (const item of [...reviews.state.comments, ...reviews.state.plan]) this.candidates.add(item.task);
    // Before receipts recorded their purpose, a review shared the Lead's slot.
    for (const [id, draft] of this.entries) {
      const old = draft.direct?.find(r => !r.purpose);
      if (!old || !hasReview(id) || draft.direct?.some(r => r.purpose === "review")) continue;
      const { comments, plan } = taskReview(id);
      if (old.text === reviewMessage(comments, plan)) old.purpose = "review";
    }
    if (damaged) onDamage?.();
    resetViewed();
    return [...this.candidates].filter(id => this.hasInput(id));
  }

  private save(id: number, change: Partial<Draft>): void {
    const entry = { text: "", attachments: [], ...this.entries.get(id), ...change, separateInput: true };
    const keep = entry.rewind || entry.queueEdit || entry.roles || entry.explained || entry.text || entry.attachments.length || entry.direct?.length || entry.pending?.length;
    if (keep) this.entries.set(id, entry);
    else this.entries.delete(id);
    writeTaskState(`draft:${id}`, keep ? entry : null);
    if ("rewind" in change || "queueEdit" in change || "roles" in change || "pending" in change) this.onChange?.(id);
  }

  queueEdit(id: number): QueueEdit | null {
    return this.entries.get(id)?.queueEdit ?? null;
  }
  editQueued(id: number, edit: QueueEdit | null): void {
    this.save(id, { queueEdit: edit ?? undefined });
  }

  // What the user chose and wrote on each task's sheet, while its request stands.
  private sheetDrafts = new Map<number, Map<string, SheetDraft>>();
  rewind(id: number): RewindDraft | null {
    return this.entries.get(id)?.rewind ?? null;
  }
  writeRewind(id: number, rewind?: RewindDraft): void {
    this.save(id, { rewind });
  }
  recoverRewind(id: number, draft: RewindDraft): void {
    if (this.rewind(id) !== draft) return;
    this.save(id, { text: [this.text(id), draft.text].filter(Boolean).join("\n\n"), rewind: undefined });
  }
  explainedRewind(id: number): number | null {
    return this.entries.get(id)?.explained ?? null;
  }
  rewindExplained(id: number, explained: number, reason: string): void {
    const current = this.rewind(id);
    this.save(id, { explained, rewind: current?.checkpoint === explained && current.text.trim() === reason.trim() ? undefined : current ?? undefined });
  }
  text(id: number): string {
    return this.entries.get(id)?.text ?? "";
  }
  roleEntries(id: number): readonly string[] {
    return Object.entries(this.entries.get(id)?.roles ?? {}).filter(([, text]) => text.trim()).map(([entry]) => entry);
  }
  role(id: number, entry: string): string {
    return this.entries.get(id)?.roles?.[entry] ?? "";
  }
  rememberRole(id: number, entry: string, text: string): void {
    this.save(id, { roles: this.updatedRoles(id, entry, text) });
  }
  private updatedRoles(id: number, entry: string, text: string) {
    const roles = { ...this.entries.get(id)?.roles };
    if (text) roles[entry] = text;
    else delete roles[entry];
    return Object.keys(roles).length ? roles : undefined;
  }
  attachments(id: number): TaskAttachment[] {
    return this.entries.get(id)?.attachments ?? [];
  }
  destinations(id: number) {
    const entry = this.entries.get(id);
    return {
      lead: !!(this.text(id).trim() || this.attachments(id).length),
      queue: !!entry?.queueEdit,
      roles: this.roleEntries(id),
      outgoing: this.outgoing(id),
      review: hasReview(id),
      rewind: !!entry?.rewind?.text.trim(),
    };
  }
  hasInput(id: number): boolean {
    const { lead, queue, roles, review, rewind, outgoing } = this.destinations(id);
    return !!(lead || queue || roles.length || review || rewind || outgoing.length);
  }
  restoreMessage(id: number, text: string, attachments: TaskAttachment[]): void {
    this.save(id, { text, attachments });
  }
  remember(id: number, draft: string): void {
    this.save(id, { text: draft });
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
  messageReceipt(id: number, text: string, reply: number | null, options: {
    to?: number; queue?: boolean; input?: Receipt["input"]; role?: string | null; purpose?: Receipt["purpose"];
  } = {}): Receipt {
    const { to = null, queue, input, role, purpose } = options;
    const entry = this.entries.get(id);
    const direct = entry?.direct ?? [];
    // A handoff or answer must not replace an unconfirmed review or rewind.
    const same = (item: Receipt) => item.to === to && item.purpose === purpose;
    const saved = direct.find(item => same(item) && item.text === text);
    if (queue === undefined && saved) return saved;
    const receipt: Receipt = input && saved ? { ...saved } : { text, reply, to, id: crypto.randomUUID().toUpperCase() };
    if (queue === undefined) {
      if (purpose) receipt.purpose = purpose;
      this.save(id, { direct: [...direct.filter(item => !same(item)), receipt] });
    } else {
      receipt.queue = queue;
      if (input) receipt.input = input;
      const change: Partial<Draft> = {
        direct: direct.filter(item => item.id !== receipt.id),
        pending: [...(entry?.pending ?? []), receipt],
      };
      if (to === null) {
        if (this.text(id) === (input?.text ?? text)) change.text = "";
        if (input) change.attachments = this.attachments(id).filter(a => !input.attachments.some(sent => sent.id === a.id));
      } else if (role && this.role(id, role) === text) {
        change.roles = this.updatedRoles(id, role, "");
      }
      this.save(id, change);
    }
    return receipt;
  }

  outgoing(id: number): readonly Receipt[] {
    return this.entries.get(id)?.pending ?? [];
  }

  deliveryStatus(id: number, delivery: string, failure?: Receipt["failure"]): void {
    const pending = this.entries.get(id)?.pending;
    if (pending?.some(item => item.id === delivery)) {
      this.save(id, { pending: pending.map(item => item.id === delivery ? { ...item, failure } : item) });
    }
  }

  restoreRejected(id: number, delivery: string): boolean {
    const item = this.outgoing(id).find(r => r.id === delivery);
    if (item?.to !== null || item.failure?.uncertain !== false || this.text(id) || this.attachments(id).length) return false;
    this.messageDelivered(id, delivery, true);
    return true;
  }

  messageDelivered(id: number, delivery: string, restore = false): void {
    const entry = this.entries.get(id);
    const sent = restore && entry?.pending?.find(item => item.id === delivery);
    this.save(id, {
      direct: entry?.direct?.filter(item => item.id !== delivery),
      pending: entry?.pending?.filter(item => item.id !== delivery),
      ...(sent ? {
        text: [sent.input?.text ?? sent.text, this.text(id)].filter(Boolean).join("\n\n"),
        attachments: [...(sent.input?.attachments ?? []), ...this.attachments(id)],
      } : {}),
    });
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

  trash(id: number): void {
    // Approval forms belong to live requests, never to a restored task.
    this.sheetDrafts.delete(id);
    this.candidates.add(id);
  }

  purgeCandidates(): ReadonlySet<number> {
    return this.candidates;
  }

  forget(id: number): void {
    this.candidates.delete(id);
    forgetReviews(id);
    forgetViewed(id);
    this.entries.delete(id);
    this.sheetDrafts.delete(id);
    writeTaskState(`draft:${id}`, null);
  }
}
