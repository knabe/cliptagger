/**
 * Coalesces seek requests so that the underlying setter is never called while
 * a seek is in flight. Only the newest target is kept and issued when the
 * caller reports completion (the media element's `seeked` event).
 * No DOM or Tauri dependency.
 */
export class SeekCoalescer {
  private inFlight = false;
  private pending: number | null = null;
  private lastApplied: number | null = null;
  private timer: ReturnType<typeof setTimeout> | undefined;

  /**
   * @param apply performs the actual seek (e.g. `video.currentTime = t`)
   * @param timeoutMs watchdog: if `seeked` never arrives, treat the seek as done
   */
  private readonly apply: (t: number) => void;
  private readonly timeoutMs: number;

  constructor(apply: (t: number) => void, timeoutMs = 1500) {
    this.apply = apply;
    this.timeoutMs = timeoutMs;
  }

  get busy(): boolean {
    return this.inFlight;
  }

  request(t: number): void {
    if (!Number.isFinite(t)) return;
    if (this.inFlight) {
      this.pending = t;
      return;
    }
    this.start(t);
  }

  /** Call when the element fires `seeked`. */
  onSeeked(): void {
    this.clearTimer();
    this.inFlight = false;
    const next = this.pending;
    this.pending = null;
    if (next !== null && next !== this.lastApplied) this.start(next);
  }

  /** Drop everything, e.g. when the source changes. */
  cancel(): void {
    this.clearTimer();
    this.inFlight = false;
    this.pending = null;
    this.lastApplied = null;
  }

  private start(t: number): void {
    this.inFlight = true;
    this.lastApplied = t;
    this.clearTimer();
    this.timer = setTimeout(() => this.onSeeked(), this.timeoutMs);
    try {
      this.apply(t);
    } catch (e) {
      this.clearTimer();
      this.inFlight = false;
      throw e;
    }
  }

  private clearTimer(): void {
    if (this.timer !== undefined) clearTimeout(this.timer);
    this.timer = undefined;
  }
}
