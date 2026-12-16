/**
 * Serialised, debounced saves where the newest value always wins.
 * One queue belongs to one project: create a new one per project and dispose
 * the old one. A queue never sends after dispose().
 * No DOM or Tauri dependency.
 */
export type SavePhase = "idle" | "dirty" | "saving" | "saved" | "failed";

export interface SaveStatus {
  phase: SavePhase;
  message: string | null;
}

export class SaveQueue<T> {
  private latest: T | undefined;
  private version = 0; // bumps on every schedule()
  private failedVersion = -1; // version of the last failed send
  private savedVersion = 0; // newest version known to be on disk
  private timer: ReturnType<typeof setTimeout> | undefined;
  private running: Promise<void> | null = null;
  private disposed = false;
  private status: SaveStatus = { phase: "idle", message: null };
  private readonly listeners = new Set<(s: SaveStatus) => void>();

  private readonly send: (value: T) => Promise<void>;
  private readonly debounceMs: number;

  constructor(send: (value: T) => Promise<void>, debounceMs = 700) {
    this.send = send;
    this.debounceMs = debounceMs;
  }

  getStatus(): SaveStatus {
    return this.status;
  }

  onChange(fn: (s: SaveStatus) => void): void {
    this.listeners.add(fn);
  }

  private set(phase: SavePhase, message: string | null = null): void {
    this.status = { phase, message };
    for (const l of this.listeners) l(this.status);
  }

  /** Record the newest value and save it after the debounce. */
  schedule(value: T): void {
    if (this.disposed) return;
    this.latest = value;
    this.version++;
    if (this.timer !== undefined) clearTimeout(this.timer);
    this.timer = setTimeout(() => {
      this.timer = undefined;
      void this.drain();
    }, this.debounceMs);
    if (this.status.phase !== "saving") this.set("dirty");
  }

  get isDirty(): boolean {
    return this.version !== this.savedVersion;
  }

  /** Save now. Resolves true when everything scheduled so far is on disk. */
  async flush(): Promise<boolean> {
    if (this.timer !== undefined) {
      clearTimeout(this.timer);
      this.timer = undefined;
    }
    await this.drain();
    // A send that was already running may have failed on an older value: try the newest once.
    if (this.isDirty && this.failedVersion !== this.version && !this.disposed) await this.drain();
    return !this.isDirty;
  }

  /** Stop everything; unsent values are dropped. */
  dispose(): void {
    this.disposed = true;
    if (this.timer !== undefined) clearTimeout(this.timer);
    this.timer = undefined;
    this.listeners.clear();
  }

  private drain(): Promise<void> {
    if (this.running) return this.running;
    const p = this.loop().finally(() => {
      if (this.running === p) this.running = null;
    });
    this.running = p;
    return p;
  }

  private async loop(): Promise<void> {
    // One send at a time. Values scheduled during a send are sent right after.
    while (!this.disposed && this.isDirty) {
      const sentVersion = this.version;
      const value = this.latest as T;
      this.set("saving");
      try {
        await this.send(value);
      } catch (e) {
        if (this.disposed) return;
        this.failedVersion = sentVersion;
        this.set("failed", e instanceof Error ? e.message : String(e));
        return; // keep the dirty value; the next schedule() or flush() retries
      }
      if (this.disposed) return;
      this.savedVersion = Math.max(this.savedVersion, sentVersion);
      // A timer may be pending for edits made during the send; leave it, it will send them.
      if (!this.isDirty) this.set("saved");
      else if (this.timer !== undefined) {
        this.set("dirty");
        return;
      }
    }
  }
}

const RANK: Record<SavePhase, number> = { idle: 0, saved: 1, dirty: 2, saving: 3, failed: 4 };

/** The most urgent of several queue statuses (failed beats saving beats saved). */
export function combineStatus(list: readonly (SaveStatus | undefined)[]): SaveStatus {
  let best: SaveStatus = { phase: "idle", message: null };
  for (const s of list) if (s && RANK[s.phase] > RANK[best.phase]) best = s;
  return best;
}
