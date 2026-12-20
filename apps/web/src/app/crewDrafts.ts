// Keep the latest role edit across screen changes. Only an acknowledgement
// for this exact draft may remove it. A failed edit waits for user action.
import type { ExecutionSnapshot, RoleDefinition, RoleOverride, RoleRevision } from "../native/types";
import { Store } from "./store";

type Edit = { role: RoleRevision; definition: RoleDefinition }
  | { team: ExecutionSnapshot; member: number; custom: RoleOverride };
type Draft = { edit: Edit; error?: string };

export function crewEditKey(id: number, member?: number): string {
  return member === undefined ? `role:${id}` : `team:${id}:${member}`;
}

export class CrewDrafts {
  readonly store = new Store<{ drafts: Map<string, Draft> }>({ drafts: new Map() });
  private timers = new Map<string, ReturnType<typeof setTimeout>>();
  constructor(private readonly drain: () => void) {}

  editRole(role: RoleRevision, patch: Partial<RoleDefinition>): void {
    const pending = this.store.state.drafts.get(crewEditKey(role.reference.id))?.edit;
    const base = pending && "role" in pending ? pending : { role, definition: role.definition };
    this.change({ ...base, definition: { ...base.definition, ...patch } });
  }

  editMember(team: ExecutionSnapshot, member: number, patch: RoleOverride | null): void {
    const pending = this.store.state.drafts.get(crewEditKey(team.reference.id, member))?.edit;
    const base = pending && "team" in pending ? pending : {
      team, member, custom: team.config.roles.find(r => r.definition?.id === member)?.custom,
    };
    this.change({ ...base, custom: patch === null ? {} : { ...base.custom, ...patch } });
  }

  change(edit: Edit): void {
    const key = "team" in edit ? crewEditKey(edit.team.reference.id, edit.member) : crewEditKey(edit.role.reference.id);
    this.store.set({ drafts: new Map(this.store.state.drafts).set(key, { edit }) });
    clearTimeout(this.timers.get(key));
    // Product decision: save after a short pause in typing.
    this.timers.set(key, setTimeout(() => this.flush(key), 700));
  }

  flush(key: string): void {
    clearTimeout(this.timers.get(key));
    this.timers.delete(key);
    this.drain();
  }

  retry(key: string): void {
    const draft = this.store.state.drafts.get(key);
    if (draft?.error === undefined) return;
    this.change(draft.edit);
    this.flush(key);
  }

  next(): [string, Draft] | undefined {
    return [...this.store.state.drafts].find(([key, { edit, error }]) =>
      !this.timers.has(key) && error === undefined && (!("definition" in edit) || !!edit.definition.name.trim()));
  }

  finish(key: string, draft: Draft, result: RoleRevision | ExecutionSnapshot | string): void {
    const drafts = new Map(this.store.state.drafts);
    if (drafts.get(key) === draft) {
      if (typeof result === "string") drafts.set(key, { ...draft, error: result });
      else drafts.delete(key);
    }
    // Advance only revisions acknowledged by our own write. Edits to
    // different members of the same team share a revision.
    const sent = draft.edit;
    if (typeof result !== "string") for (const [id, pending] of drafts) {
      const e = pending.edit;
      if ("team" in e && "team" in sent && "config" in result && e.team.reference.id === sent.team.reference.id
          && e.team.reference.revision === sent.team.reference.revision) {
        drafts.set(id, { ...pending, edit: { ...e, team: result } });
      } else if (id === key && "role" in e && "definition" in result) {
        drafts.set(id, { ...pending, edit: { ...e, role: result } });
      }
    }
    this.store.set({ drafts });
  }

  discard(key: string): void {
    const drafts = new Map(this.store.state.drafts);
    drafts.delete(key);
    this.store.set({ drafts });
    this.flush(key);
  }
}
