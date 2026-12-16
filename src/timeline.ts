import type { Clip } from "./api.ts";
import { clampEdge, clipAt, hitEdge, type Edge } from "./core/clips.ts";
import { EMPTY_MARKS } from "./core/marks.ts";
import { formatTime, clamp } from "./core/time.ts";
import { h } from "./dom.ts";
import type { Player } from "./player.ts";
import type { AppState } from "./state.ts";

export interface TimelineActions {
  /** Select a clip without moving the playhead. */
  select(id: string): void;
  moveEdge(id: string, edge: Edge, t: number): void;
}

const EDGE_HIT_PX = 7;
const CLICK_SLOP_PX = 4;

/**
 * Scrub bar: pointer capture, coalesced seeking via the player. Draws the
 * current video's clips and marks. A press on a clip range without movement is
 * a click that selects it; a drag anywhere scrubs; a drag from an edge of the
 * selected clip moves that edge.
 */
export function createTimeline(
  player: Player,
  actions: TimelineActions,
): { el: HTMLElement; update: () => void; render: (s: AppState) => void } {
  const el = h("div", "timeline");
  el.setAttribute("role", "slider");
  el.setAttribute("aria-label", "Playhead position");
  el.setAttribute("aria-orientation", "horizontal");
  el.tabIndex = 0;
  const track = h("div", "timeline-track");
  const fill = h("div", "timeline-fill");
  const head = h("div", "timeline-head");
  const layer = h("div", "timeline-layer");
  track.append(fill, layer, head);
  el.append(track);

  // Current video's data, kept from render().
  let clips: Clip[] = [];
  let selectedId: string | null = null;
  let marks = EMPTY_MARKS;
  let minLen = 1 / 30;
  let videoDuration = 0;
  let preview: { id: string; start: number; end: number } | null = null;
  let lastSig = "";

  const frac = (t: number) => (player.duration() > 0 ? clamp(t / player.duration(), 0, 1) : 0);
  const pct = (t: number) => `${(frac(t) * 100).toFixed(3)}%`;
  const rangeOf = (c: Clip) => (preview && preview.id === c.id ? preview : c);

  function drawLayer() {
    const nodes: HTMLElement[] = [];
    if (marks.in !== null && marks.out !== null) {
      const r = h("div", "tl-mark-range");
      r.style.left = pct(marks.in);
      r.style.width = `${(frac(marks.out) - frac(marks.in)) * 100}%`;
      nodes.push(r);
    }
    for (const c of clips) {
      const r = rangeOf(c);
      const bar = h("div", c.id === selectedId ? "tl-clip selected" : "tl-clip");
      bar.style.left = pct(r.start);
      bar.style.width = `${Math.max(0.2, (frac(r.end) - frac(r.start)) * 100)}%`;
      if (c.status === "suggested") bar.classList.add("suggested");
      else if (c.description.trim() === "") bar.classList.add("undescribed");
      if (c.id === selectedId) {
        bar.append(h("span", "tl-handle tl-handle-start"), h("span", "tl-handle tl-handle-end"));
      }
      nodes.push(bar);
    }
    if (marks.in !== null) {
      const m = h("div", "tl-mark tl-mark-in");
      m.style.left = pct(marks.in);
      nodes.push(m);
    }
    if (marks.out !== null) {
      const m = h("div", "tl-mark tl-mark-out");
      m.style.left = pct(marks.out);
      nodes.push(m);
    }
    layer.replaceChildren(...nodes);
  }

  function render(s: AppState) {
    const v = s.project?.videos.find((x) => x.id === s.currentId) ?? null;
    clips = v ? (s.project?.clips ?? []).filter((c) => c.videoId === v.id) : [];
    selectedId = clips.some((c) => c.id === s.selectedClipId) ? s.selectedClipId : null;
    marks = (v && s.marks[v.id]) || EMPTY_MARKS;
    minLen = v ? 1 / (v.fps > 0 ? v.fps : 30) : 1 / 30;
    videoDuration = v?.duration ?? 0;
    const sig = JSON.stringify([clips.map((c) => [c.id, c.start, c.end, c.description.trim() === "", c.status]), selectedId, marks, videoDuration, player.duration()]);
    if (sig === lastSig) return;
    lastSig = sig;
    drawLayer();
  }

  const timeAt = (e: PointerEvent): number => {
    const r = track.getBoundingClientRect();
    const f = r.width > 0 ? clamp((e.clientX - r.left) / r.width, 0, 1) : 0;
    return f * player.duration();
  };

  const xAt = (e: PointerEvent): number => e.clientX - track.getBoundingClientRect().left;
  const pxOf = (t: number): number => frac(t) * track.getBoundingClientRect().width;
  const selectedClip = (): Clip | null => clips.find((c) => c.id === selectedId) ?? null;
  const edgeAt = (e: PointerEvent): Edge | null => {
    const c = selectedClip();
    return c ? hitEdge(xAt(e), rangeOf(c), pxOf, EDGE_HIT_PX) : null;
  };

  type Mode = { kind: "scrub"; downX: number; moved: boolean; hit: Clip | null } | { kind: "edge"; edge: Edge; id: string };
  let captured: number | null = null;
  let mode: Mode | null = null;

  el.addEventListener("pointerdown", (e) => {
    if (e.button !== 0 || !player.hasMedia()) return;
    e.preventDefault();
    el.focus({ preventScroll: true });
    el.setPointerCapture(e.pointerId);
    captured = e.pointerId;
    el.classList.add("dragging");
    const edge = edgeAt(e);
    const sel = selectedClip();
    if (edge && sel) {
      mode = { kind: "edge", edge, id: sel.id };
      player.pause(); // an edge drag previews frames; it never resumes playback
      player.beginScrub();
      preview = { id: sel.id, start: sel.start, end: sel.end };
      player.scrubTo(edge === "start" ? sel.start : sel.end);
      return;
    }
    const t = timeAt(e);
    mode = { kind: "scrub", downX: e.clientX, moved: false, hit: clipAt(clips, t) };
    player.beginScrub();
    player.scrubTo(t);
  });
  el.addEventListener("pointermove", (e) => {
    if (captured !== e.pointerId || !mode) {
      el.classList.toggle("edge-hover", captured === null && edgeAt(e) !== null);
      return;
    }
    if (mode.kind === "edge") {
      const id = mode.id;
      const c = clips.find((x) => x.id === id);
      if (!c) return;
      const base = { start: c.start, end: c.end };
      const r = clampEdge(mode.edge, timeAt(e), base, videoDuration || player.duration(), minLen);
      preview = { id: c.id, ...r };
      drawLayer();
      player.scrubTo(mode.edge === "start" ? r.start : r.end);
    } else {
      if (Math.abs(e.clientX - mode.downX) > CLICK_SLOP_PX) mode.moved = true;
      player.scrubTo(timeAt(e));
    }
  });
  const finish = (e: PointerEvent, committed: boolean) => {
    if (captured !== e.pointerId) return;
    captured = null;
    el.classList.remove("dragging");
    if (el.hasPointerCapture(e.pointerId)) el.releasePointerCapture(e.pointerId);
    const m = mode;
    mode = null;
    if (m?.kind === "edge") {
      const p = preview;
      preview = null;
      if (committed && p) actions.moveEdge(p.id, m.edge, m.edge === "start" ? p.start : p.end);
      lastSig = "";
      drawLayer();
    }
    player.endScrub();
    if (committed && m?.kind === "scrub" && !m.moved && m.hit) actions.select(m.hit.id);
  };
  el.addEventListener("pointerup", (e) => {
    if (captured === e.pointerId && mode?.kind === "scrub") player.scrubTo(timeAt(e));
    finish(e, true);
  });
  el.addEventListener("pointercancel", (e) => finish(e, false));
  el.addEventListener("lostpointercapture", (e) => finish(e, false));
  el.addEventListener("pointerleave", () => {
    if (captured === null) el.classList.remove("edge-hover");
  });

  let lastPct = "";
  let lastNow = -1;
  let lastDuration = -1;
  const update = () => {
    const { time, duration, hasMedia } = player.info();
    if (duration !== lastDuration) {
      lastDuration = duration;
      lastSig = "";
      drawLayer();
    }
    const f = duration > 0 ? clamp(time / duration, 0, 1) : 0;
    const pct = `${(f * 100).toFixed(3)}%`;
    if (pct !== lastPct) {
      lastPct = pct;
      fill.style.width = pct;
      head.style.left = pct;
    }
    el.setAttribute("aria-disabled", String(!hasMedia));
    el.setAttribute("aria-valuemin", "0");
    el.setAttribute("aria-valuemax", duration.toFixed(3));
    const now = Math.round(time * 10);
    if (now !== lastNow) {
      lastNow = now;
      el.setAttribute("aria-valuenow", time.toFixed(3));
      el.setAttribute("aria-valuetext", formatTime(time));
    }
  };
  update();
  return { el, update, render };
}
