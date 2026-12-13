// Which accounts need a fresh reading. All panes share the same deadlines,
// including requests that the host has not acknowledged yet.
import type { ProviderConnectionInfo, ProviderUsage, UsageAccount } from "../native/types";
import type { AppState } from "./model";
import { observedAt, usageFresh } from "./format";

const usageKey = (provider: string, account: string) => `${provider}/${account}`;

// Metadata from the latest host response, shared by model menus and usage marks.
export const providers = {
  connections: [] as readonly ProviderConnectionInfo[],
  info(id: string): ProviderConnectionInfo | undefined {
    return this.connections.find((c) => c.provider === id || c.usage_provider === id);
  },
  usage(id: string): string {
    return this.info(id)?.usage_provider ?? id;
  },
  name(id: string): string {
    return this.info(id)?.display_name ?? id;
  },
  order(id: string): number {
    return this.info(id)?.model_menu_order ?? Number.MAX_SAFE_INTEGER;
  },
};

export class UsageReads {
  private usageRequested = new Map<string, number>();

  refreshing(state: AppState): Set<string> {
    return new Set([
      ...(state.home?.usage_refreshing ?? []).map((a) => usageKey(a.provider, a.account)), ...state.usageAsked,
    ]);
  }
  private accounts(state: AppState): UsageAccount[] {
    const seen = new Map<string, UsageAccount>();
    for (const client of state.home?.clients ?? []) {
      if (!client.account) continue;
      const account = { provider: providers.usage(client.provider), account: client.account };
      seen.set(usageKey(account.provider, account.account), account);
    }
    return [...seen.values()];
  }
  scheduled(state: AppState): ProviderUsage[] {
    const accounts = new Set(this.accounts(state).map((a) => usageKey(a.provider, a.account)));
    return (state.home?.usage ?? []).filter((usage) => accounts.has(usageKey(usage.provider, usage.account)));
  }
  private usageDue(key: string, observed: number | null, now: number): number {
    const last = Math.max(observed ?? -Infinity, this.usageRequested.get(key) ?? -Infinity);
    return Math.max(now, last + usageFresh);
  }
  next(state: AppState): number | null {
    if (!state.visible || !state.active) return null;
    const now = Date.now();
    const refreshing = this.refreshing(state);
    const dues = this.accounts(state)
      .filter((a) => !refreshing.has(usageKey(a.provider, a.account)))
      .map((a) => this.usageDue(usageKey(a.provider, a.account), observedAt(this.savedUsage(state, a)), now));
    if (dues.length === 0) return null;
    return performance.now() + (Math.min(...dues) - now);
  }
  private savedUsage(state: AppState, account: UsageAccount): ProviderUsage | undefined {
    return state.home?.usage.find((u) => u.provider === account.provider && u.account === account.account);
  }
  due(state: AppState, usages: readonly ProviderUsage[], force: boolean): Map<string, UsageAccount> {
    const due = new Map<string, UsageAccount>();
    const now = Date.now();
    const read = new Set((state.home?.usage ?? []).map((u) => usageKey(u.provider, u.account)));
    const keys = new Map<string, UsageAccount>();
    for (const usage of usages) keys.set(usageKey(usage.provider, usage.account), usage);
    for (const account of this.accounts(state)) {
      const key = usageKey(account.provider, account.account);
      if (!read.has(key) && !keys.has(key)) keys.set(key, account);
    }
    const refreshing = this.refreshing(state);
    for (const [key, account] of keys) {
      if (refreshing.has(key)) continue;
      const observed = observedAt(usages.find((u) => usageKey(u.provider, u.account) === key));
      if (!force && this.usageDue(key, observed, now) > now) continue;
      this.usageRequested.set(key, now);
      due.set(key, account);
    }
    return due;
  }
}
