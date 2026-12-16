/** Clip ordering, grouping, tags and edge clamping. Pure, no DOM or Tauri. */
import type { Clip } from "../api.ts";

export function newClip(id: string, videoId: string, start: number, end: number): Clip {
  return { id, videoId, start, end, description: "", tags: [], mustUse: false, keepAudio: false, status: "accepted", createdBy: "person" };
}

/** Video order first (unknown videos last), then start time, then end, then id for stability. */
export function orderClips(clips: readonly Clip[], videoIds: readonly string[]): Clip[] {
  const index = new Map(videoIds.map((id, i) => [id, i]));
  const rank = (c: Clip) => index.get(c.videoId) ?? Number.MAX_SAFE_INTEGER;
  return [...clips].sort(
    (a, b) =>
      rank(a) - rank(b) ||
      a.start - b.start ||
      a.end - b.end ||
      (a.id < b.id ? -1 : a.id > b.id ? 1 : 0),
  );
}

export interface ClipGroup {
  videoId: string;
  clips: Clip[];
}

export function groupClips(clips: readonly Clip[], videoIds: readonly string[]): ClipGroup[] {
  const groups: ClipGroup[] = [];
  for (const c of orderClips(clips, videoIds)) {
    const last = groups[groups.length - 1];
    if (last && last.videoId === c.videoId) last.clips.push(c);
    else groups.push({ videoId: c.videoId, clips: [c] });
  }
  return groups;
}

export const needsDescription = (c: Clip): boolean => c.description.trim() === "";

export type ExportBlock =
  | { kind: "none"; suggestions: number }
  | { kind: "missing"; count: number; firstId: string };

export const isSuggested = (c: Clip): boolean => c.status === "suggested";

/** Why export is not possible, or null when it is. Only accepted clips count. */
export function exportBlock(clips: readonly Clip[], videoIds: readonly string[]): ExportBlock | null {
  const accepted = clips.filter((c) => !isSuggested(c));
  if (accepted.length === 0) return { kind: "none", suggestions: clips.length };
  const missing = orderClips(accepted, videoIds).filter(needsDescription);
  if (missing.length > 0) return { kind: "missing", count: missing.length, firstId: missing[0].id };
  return null;
}

/** The suggestion after `currentId` in display order (wrapping), excluding it; null if none. */
export function nextSuggestion(
  clips: readonly Clip[],
  videoIds: readonly string[],
  currentId: string,
): string | null {
  const ordered = orderClips(clips, videoIds);
  const i = ordered.findIndex((c) => c.id === currentId);
  const rotated = i < 0 ? ordered : [...ordered.slice(i + 1), ...ordered.slice(0, i)];
  return rotated.find((c) => isSuggested(c) && c.id !== currentId)?.id ?? null;
}

// ---- tags ----

export function normalizeTag(raw: string): string {
  return raw.replace(/[\s,]+/g, " ").trim();
}

/** Add tags, ignoring empties and case-insensitive duplicates. Returns the same array if nothing changed. */
export function addTags(existing: readonly string[], raw: readonly string[]): string[] {
  const seen = new Set(existing.map((t) => t.toLowerCase()));
  const next = [...existing];
  for (const r of raw) {
    const t = normalizeTag(r);
    if (t && !seen.has(t.toLowerCase())) {
      seen.add(t.toLowerCase());
      next.push(t);
    }
  }
  return next.length === existing.length ? (existing as string[]) : next;
}

export const splitTagText = (text: string): string[] => text.split(",");

/** Tags used anywhere in the project, most used first. */
export function collectTags(clips: readonly Clip[]): string[] {
  const counts = new Map<string, { label: string; n: number }>();
  for (const c of clips) {
    for (const t of c.tags) {
      const k = t.toLowerCase();
      const e = counts.get(k);
      if (e) e.n++;
      else counts.set(k, { label: t, n: 1 });
    }
  }
  return [...counts.values()]
    .sort((a, b) => b.n - a.n || a.label.localeCompare(b.label))
    .map((e) => e.label);
}

export function suggestTags(
  all: readonly string[],
  current: readonly string[],
  query: string,
  limit = 8,
): string[] {
  const have = new Set(current.map((t) => t.toLowerCase()));
  const q = query.trim().toLowerCase();
  return all
    .filter((t) => !have.has(t.toLowerCase()) && (q === "" || t.toLowerCase().includes(q)))
    .slice(0, limit);
}

// ---- edges ----

export type Edge = "start" | "end";

/**
 * Move one edge to `t`. The clip never gets shorter than `minLen` and never
 * leaves [0, duration]. The other edge stays put.
 */
export function clampEdge(
  edge: Edge,
  t: number,
  range: { start: number; end: number },
  duration: number,
  minLen: number,
): { start: number; end: number } {
  if (edge === "start") {
    const max = Math.max(0, range.end - minLen);
    return { start: Math.min(max, Math.max(0, t)), end: range.end };
  }
  const min = Math.min(duration, range.start + minLen);
  return { start: range.start, end: Math.max(min, Math.min(duration, t)) };
}

/** Which edge of [start,end] a pixel position is near, or null. `px` converts seconds to pixels. */
export function hitEdge(
  x: number,
  range: { start: number; end: number },
  px: (t: number) => number,
  tolerance: number,
): Edge | null {
  const ds = Math.abs(x - px(range.start));
  const de = Math.abs(x - px(range.end));
  if (ds > tolerance && de > tolerance) return null;
  return ds <= de ? "start" : "end";
}

/** Smallest clip containing time t (the most specific one under the pointer). */
export function clipAt(clips: readonly Clip[], t: number): Clip | null {
  let best: Clip | null = null;
  for (const c of clips) {
    if (t >= c.start && t <= c.end && (!best || c.end - c.start < best.end - best.start)) best = c;
  }
  return best;
}
