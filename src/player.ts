// Video element wrapper: coalesced seeking, scrubbing, emulated reverse play.
import { clamp } from "./core/time.ts";
import { SeekCoalescer } from "./core/seek.ts";
import { h } from "./dom.ts";

export interface PlayerSource {
  url: string;
  startAt: number;
  fps: number;
  duration: number;
}

export interface PlayerInfo {
  hasMedia: boolean;
  time: number;
  duration: number;
  playing: boolean;
  /** 0 when stopped, negative when emulating reverse. */
  rate: number;
}

const RATES = [1, 2, 4];
const nextRate = (r: number) => RATES.find((x) => x > r) ?? RATES[RATES.length - 1];

export class Player {
  readonly el: HTMLElement;
  private readonly video: HTMLVideoElement;
  private readonly overlay: HTMLElement;
  private readonly seeker: SeekCoalescer;
  private readonly listeners = new Set<() => void>();

  private mediaLoaded = false;
  private metaDuration = 0;
  private fps = 30;
  private startAt = 0;
  /** Where the playhead should be while a seek is pending / reverse / scrub. */
  private logical: number | null = null;
  private forwardRate = 1;
  private reverseRate = 0;
  private scrubbing = false;
  private resumeAfterScrub = false;
  private resumeOnIdle = false;
  /** Pause when playback reaches this time (play clip). */
  private stopAt: number | null = null;
  /** Start of the range being played; with `loopRange`, playback jumps back here at `stopAt`. */
  private rangeStart = 0;
  private loopRange = false;
  private raf = 0;
  private lastTs = 0;

  constructor() {
    this.el = h("div", "stage");
    this.video = h("video", "video");
    this.video.preload = "auto";
    this.video.playsInline = true;
    this.video.disablePictureInPicture = true;
    this.video.setAttribute("aria-label", "Video preview");
    this.overlay = h("div", "stage-message");
    this.overlay.setAttribute("role", "status");
    this.overlay.hidden = true;
    this.el.append(this.video, this.overlay);

    this.seeker = new SeekCoalescer((t) => {
      this.video.currentTime = t;
    });

    const v = this.video;
    v.addEventListener("seeked", () => this.onSeeked());
    v.addEventListener("loadedmetadata", () => this.onMetadata());
    v.addEventListener("play", () => this.onPlayState());
    v.addEventListener("pause", () => this.onPlayState());
    v.addEventListener("ratechange", () => this.emit());
    v.addEventListener("timeupdate", () => this.emit());
    v.addEventListener("ended", () => {
      if (this.stopAt !== null && this.loopRange) {
        // A clip that runs to the end of the video loops from here.
        this.seekTo(this.rangeStart);
        this.play(this.forwardRate);
        return;
      }
      this.stopAt = null;
      this.forwardRate = 1;
      v.playbackRate = 1;
      this.onPlayState();
    });
    v.addEventListener("error", () => {
      if (this.mediaLoaded) {
        this.setMessage("This preview could not be played. Try reopening the project to rebuild it.");
      }
    });
    v.addEventListener("click", () => this.toggle());
  }

  onUpdate(fn: () => void): void {
    this.listeners.add(fn);
  }

  setMessage(text: string | null): void {
    if (text === null) {
      this.overlay.hidden = true;
    } else {
      if (this.overlay.textContent !== text) this.overlay.textContent = text;
      this.overlay.hidden = false;
    }
  }

  // ---- loading ----

  /** Switching source cancels in-flight seeks, reverse play and scrubbing. */
  load(src: PlayerSource | null): void {
    this.resetTransport();
    this.seeker.cancel();
    this.video.pause();
    this.video.removeAttribute("src");
    this.video.load();
    this.logical = null;
    if (!src) {
      this.mediaLoaded = false;
      this.metaDuration = 0;
      this.fps = 30;
      this.startAt = 0;
      this.emit();
      return;
    }
    this.mediaLoaded = true;
    this.metaDuration = src.duration;
    this.fps = src.fps > 0 ? src.fps : 30;
    this.startAt = src.startAt;
    this.logical = src.startAt; // keeps the remembered position until metadata arrives
    this.video.src = src.url;
    this.emit();
  }

  private onMetadata(): void {
    const d = this.duration();
    const t = clamp(this.startAt, 0, d);
    if (t > 0) this.seekTo(t);
    else this.logical = null;
    this.emit();
  }

  // ---- state ----

  hasMedia(): boolean {
    return this.mediaLoaded;
  }

  duration(): number {
    const d = this.video.duration;
    return Number.isFinite(d) && d > 0 ? d : this.metaDuration;
  }

  time(): number {
    return this.logical ?? this.video.currentTime;
  }

  frame(): number {
    return 1 / this.fps;
  }

  private isPlayingForward(): boolean {
    return this.mediaLoaded && !this.video.paused && !this.video.ended;
  }

  info(): PlayerInfo {
    const playing = this.isPlayingForward();
    return {
      hasMedia: this.mediaLoaded,
      time: this.time(),
      duration: this.duration(),
      playing: playing || this.reverseRate > 0,
      rate: this.reverseRate > 0 ? -this.reverseRate : playing ? this.forwardRate : 0,
    };
  }

  // ---- seeking ----

  seekTo(t: number): void {
    if (!this.mediaLoaded) return;
    const target = clamp(t, 0, this.duration());
    this.logical = target;
    this.seeker.request(target);
    this.emit();
  }

  private onSeeked(): void {
    this.seeker.onSeeked();
    if (!this.seeker.busy) {
      if (!this.scrubbing && this.reverseRate === 0) this.logical = null;
      if (this.resumeOnIdle) {
        this.resumeOnIdle = false;
        this.play(this.forwardRate);
      }
    }
    this.emit();
  }

  // ---- transport ----

  private resetTransport(): void {
    this.stopReverse();
    this.scrubbing = false;
    this.resumeAfterScrub = false;
    this.resumeOnIdle = false;
    this.stopAt = null;
    this.loopRange = false;
    this.forwardRate = 1;
    this.video.playbackRate = 1;
  }

  play(rate = 1): void {
    if (!this.mediaLoaded) return;
    this.stopReverse();
    this.forwardRate = rate;
    this.video.playbackRate = rate;
    if (this.seeker.busy) {
      // Start once the pending seek has landed, so playback begins at the final position.
      this.resumeOnIdle = true;
      this.emit();
      return;
    }
    if (this.video.ended || this.time() >= this.duration() - 0.001) this.seekTo(0);
    this.video.play().catch(() => this.emit());
  }

  /** Pause and stop any reverse emulation. */
  pause(): void {
    this.stopAt = null;
    this.loopRange = false;
    this.resumeOnIdle = false;
    this.stopReverse();
    this.forwardRate = 1;
    this.video.playbackRate = 1;
    this.video.pause();
    this.emit();
  }

  toggle(): void {
    if (this.info().playing || this.resumeOnIdle) this.pause();
    else this.play(1);
  }

  /**
   * Play `start` to `end`, beginning at `from`. At the end, jump back to `start` when
   * looping, otherwise pause on the last frame of the range.
   */
  playRange(start: number, end: number, loop = false, from = start): void {
    if (!this.mediaLoaded) return;
    this.pause();
    this.seekTo(from);
    this.stopAt = end;
    this.rangeStart = start;
    this.loopRange = loop;
    this.play(1);
  }

  /** Turn looping of the range now playing on or off. */
  setLoop(on: boolean): void {
    if (this.stopAt !== null) this.loopRange = on;
  }

  /** L: play forward, repeated presses go to 2x and 4x. */
  playForward(): void {
    if (this.reverseRate > 0 || !this.isPlayingForward()) this.play(1);
    else this.play(nextRate(this.forwardRate));
  }

  /** J: emulated reverse, repeated presses go to 2x and 4x. */
  playReverse(): void {
    if (!this.mediaLoaded) return;
    const rate = this.reverseRate > 0 ? nextRate(this.reverseRate) : 1;
    if (this.reverseRate === 0) {
      this.resumeOnIdle = false;
      this.video.pause();
      this.forwardRate = 1;
      this.video.playbackRate = 1;
      this.logical = this.time();
      this.lastTs = performance.now();
    }
    this.reverseRate = rate;
    this.ensureLoop();
    this.emit();
  }

  private stopReverse(): void {
    if (this.reverseRate === 0) return;
    this.reverseRate = 0;
    if (!this.seeker.busy && !this.scrubbing) this.logical = null;
  }

  /** Step by seconds (negative = back). Pauses first. */
  step(deltaSeconds: number): void {
    if (!this.mediaLoaded) return;
    const base = this.time();
    this.pause();
    this.seekTo(base + deltaSeconds);
  }

  /** Lands mid-frame: on an exact boundary, rounding can show the neighbouring frame. */
  stepFrames(frames: number): void {
    if (!this.mediaLoaded) return;
    const index = Math.floor(this.time() * this.fps + 0.001) + frames;
    this.pause();
    this.seekTo((Math.max(0, index) + 0.5) / this.fps);
  }

  home(): void {
    this.pause();
    this.seekTo(0);
  }

  end(): void {
    this.pause();
    this.seekTo(Math.max(0, this.duration() - this.frame()));
  }

  // ---- scrubbing ----

  beginScrub(): void {
    if (!this.mediaLoaded) return;
    this.scrubbing = true;
    this.resumeAfterScrub = this.isPlayingForward() || this.resumeOnIdle;
    const rate = this.forwardRate;
    this.pause();
    this.forwardRate = rate;
    this.logical = this.time();
  }

  scrubTo(t: number): void {
    if (this.scrubbing) this.seekTo(t);
  }

  endScrub(): void {
    if (!this.scrubbing) return;
    this.scrubbing = false;
    const resume = this.resumeAfterScrub;
    this.resumeAfterScrub = false;
    if (resume) this.play(this.forwardRate); // waits for the final seek if one is pending
    else if (!this.seeker.busy) this.logical = null;
    this.emit();
  }

  // ---- frame loop ----

  private onPlayState(): void {
    this.ensureLoop();
    this.emit();
  }

  private ensureLoop(): void {
    if (this.raf) return;
    this.lastTs = performance.now();
    this.raf = requestAnimationFrame((ts) => this.tick(ts));
  }

  private tick(ts: number): void {
    this.raf = 0;
    if (this.reverseRate > 0) {
      const dt = Math.min(0.25, (ts - this.lastTs) / 1000);
      const base = this.logical ?? this.video.currentTime;
      const next = base - this.reverseRate * dt;
      if (next <= 0) {
        this.seekTo(0);
        this.stopReverse();
      } else {
        this.seekTo(next);
      }
    }
    this.lastTs = ts;
    if (this.stopAt !== null && this.isPlayingForward() && !this.seeker.busy && this.video.currentTime >= this.stopAt) {
      if (this.loopRange) {
        this.seekTo(this.rangeStart);
      } else {
        const end = this.stopAt;
        this.pause();
        this.seekTo(end);
      }
    }
    this.emit();
    if (this.reverseRate > 0 || this.isPlayingForward()) {
      this.raf = requestAnimationFrame((t) => this.tick(t));
    }
  }

  private emit(): void {
    for (const fn of this.listeners) fn();
  }
}
