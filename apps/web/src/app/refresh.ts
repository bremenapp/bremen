// Change notices and retry deadlines share one timer per window or task pane.
// One scheduled read: needed, in flight, and when it may run again after a failure.
export class RefreshRead {
  needed = false;
  inFlight = false;
  readyAt = 0;
  private delay: number;
  constructor(private readonly initialDelay = 500) {
    this.delay = initialDelay;
  }
  get ready(): boolean {
    return this.needed && !this.inFlight && this.readyAt <= performance.now();
  }
  begin(): void {
    this.needed = false;
    this.inFlight = true;
  }
  resetRetry(): void {
    this.delay = this.initialDelay;
    this.readyAt = performance.now();
  }
  // The answer is not ready yet, which is no failure: the read runs again
  // after `wait`, and a later failure backs off from the start.
  again(wait: number): void {
    this.finish(true);
    this.needed = true;
    this.readyAt += wait;
  }
  finish(success: boolean): void {
    this.inFlight = false;
    if (success) {
      this.resetRetry();
    } else {
      this.needed = true;
      this.readyAt = performance.now() + this.delay;
      this.delay = Math.min(this.delay * 2, 30_000);
    }
  }
}

// One timer for a set of reads: it fires at the earliest time a read is due,
// and never sooner than 100 ms from now, so bursts of change notices share one
// pass. Earlier schedules win; a later one leaves the timer as it is.
export class RefreshTimer {
  private timer: ReturnType<typeof setTimeout> | null = null;
  private deadline: number | null = null;
  schedule(deadlines: readonly number[], run: () => void): void {
    if (deadlines.length === 0) return;
    const deadline = Math.max(Math.min(...deadlines), performance.now() + 100);
    if (this.deadline !== null && this.deadline <= deadline) return;
    this.stop();
    this.deadline = deadline;
    this.timer = setTimeout(() => {
      this.timer = null;
      this.deadline = null;
      run();
    }, deadline - performance.now());
  }
  // Every read that is wanted and not on its way.
  static due(reads: readonly RefreshRead[]): number[] {
    return reads.filter((r) => r.needed && !r.inFlight).map((r) => r.readyAt);
  }
  stop(): void {
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
    this.deadline = null;
  }
}
