// Track the host's single background creation even when no pane is visible.
import { call } from "../native/host";
import { requests } from "../native/requests";
import type { TaskCreation } from "../native/types";
import { RefreshRead, RefreshTimer } from "./refresh";

export function canStopCreation(creation: TaskCreation): boolean {
  return creation.state === "preparing" || creation.state === "creating";
}

export function creationActive(creation: TaskCreation): boolean {
  return canStopCreation(creation) || creation.state === "stopping";
}

export class CreationPoll {
  private read = new RefreshRead(1000);
  private timer = new RefreshTimer();

  constructor(
    private current: () => TaskCreation | null,
    private apply: (value: TaskCreation) => void,
    private failed: (error: unknown) => void,
  ) {}

  reset(): void {
    this.timer.stop();
    this.read = new RefreshRead(1000);
  }

  schedule(at = performance.now() + 1000): void {
    if (this.current()) this.timer.schedule([at], () => this.poll());
  }

  poll(): void {
    const creation = this.current();
    const read = this.read;
    if (!creation || !creationActive(creation) || read.inFlight) return;
    if (read.readyAt > performance.now()) {
      this.schedule(read.readyAt);
      return;
    }
    read.begin();
    this.timer.stop();
    // Cancellation or a new operation supersedes an outstanding read.
    call(requests.pollTaskCreation(creation.operation_id)).then(
      (value) => {
        if (this.read !== read) return;
        read.finish(true);
        this.apply(value);
      },
      (error) => {
        if (this.read !== read) return;
        read.finish(false);
        this.failed(error);
        this.schedule(read.readyAt);
      },
    );
  }
}
