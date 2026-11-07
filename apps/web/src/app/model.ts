// The page's app state and its link to the core. The shell keeps only the
// window and macOS services; what the screens show and when they read the core
// is decided here.
import { call, NativeFailure, shell, type Bootstrap } from "../native/host";
import { requests } from "../native/requests";
import type { HomeReply, ShutdownStatus } from "../native/types";
import { Store } from "./store";

export interface AppState {
  readonly home: HomeReply | null;
  readonly opened: boolean;
  // Set while quitting; no new work is admitted.
  readonly closing: boolean;
  readonly startupFailure: string | null;
  readonly error: string | null;
  // Requests that change state and must finish before quitting reads what runs.
  readonly busy: number;
  readonly visible: boolean;
  readonly active: boolean;
}

// Change scopes the core reports.
export const Scope = { task: 1, home: 2, storage: 4 } as const;

export class AppModel {
  readonly store = new Store<AppState>({
    home: null, opened: false, closing: false, startupFailure: null, error: null, busy: 0, visible: true, active: true,
  });
  private homeReading = false;
  private homeAgain = false;

  async open(): Promise<void> {
    const boot = (await shell({ kind: "bootstrap" })) as Bootstrap | undefined;
    if (!boot) {
      this.store.set({ startupFailure: "The app host isn't available" });
      return;
    }
    try {
      const home = await this.mutate(() => call(requests.open(boot.dataDirectory)));
      this.store.set({ opened: true, startupFailure: null });
      this.updateHome(home);
    } catch (error) {
      this.store.set({ startupFailure: message(error) });
    }
  }

  changed(scopes: number): void {
    const { opened, closing } = this.store.state;
    if (!opened || closing) return;
    if (scopes & Scope.home) this.refreshHome();
  }

  visibility(visible: boolean, active: boolean): void {
    const was = this.store.state.visible;
    this.store.set({ visible, active });
    if (visible && !was) this.refreshHome();
    if (!visible && was && this.store.state.opened) void call(requests.detach()).catch(() => {});
  }

  // One Home read at a time; a change during a read asks for one more.
  refreshHome(): void {
    if (!this.store.state.opened || this.store.state.closing) return;
    if (this.homeReading) {
      this.homeAgain = true;
      return;
    }
    this.homeReading = true;
    call(requests.home())
      .then((home) => {
        if (!this.store.state.closing) this.updateHome(home);
      })
      .catch((error) => this.store.set({ error: message(error) }))
      .finally(() => {
        this.homeReading = false;
        if (this.homeAgain) {
          this.homeAgain = false;
          this.refreshHome();
        }
      });
  }

  private updateHome(home: HomeReply): void {
    this.store.set({ home });
    // The Dock badge counts tasks waiting for the user; running work keeps the Mac awake.
    void shell({ kind: "status", badge: home.response_needed, active: (home.active_tasks ?? 0) > 0 });
  }

  // Runs a state-changing request, so quitting waits for it to finish.
  async mutate<T>(work: () => Promise<T>): Promise<T> {
    this.store.set((s) => ({ busy: s.busy + 1 }));
    try {
      return await work();
    } finally {
      this.store.set((s) => ({ busy: s.busy - 1 }));
    }
  }

  // Let an admitted change finish its response and any chained saves before
  // freezing admission; cancelling Quit must not lose their callbacks. Then
  // freeze admission before the authoritative read, so a new Run cannot be
  // queued behind an empty snapshot but ahead of shutdown.
  async checkShutdown(): Promise<ShutdownStatus> {
    while (this.store.state.busy > 0) await new Promise((done) => setTimeout(done, 100));
    this.store.set({ closing: true });
    try {
      return await call(requests.shutdownStatus());
    } catch (error) {
      this.store.set({ error: message(error) });
      this.cancelShutdownCheck();
      throw error;
    }
  }
  cancelShutdownCheck(): void {
    this.store.set({ closing: false });
    this.refreshHome();
  }
  async shutdown(): Promise<boolean> {
    this.store.set({ closing: true });
    try {
      await call(requests.shutdown());
      return true;
    } catch (error) {
      this.store.set({ error: message(error) });
      return false;
    }
  }
}

export function message(error: unknown): string {
  if (error instanceof NativeFailure || error instanceof Error) return error.message;
  return String(error);
}
