/**
 * Diff and three-way merge of clips between this window and project.json.
 * base = last state known to be on disk, local = what the person sees,
 * disk = what was just read from disk. Pure, no DOM or Tauri.
 */
import type { Clip } from "../api.ts";

export function sameClip(a: Clip, b: Clip): boolean {
  return (
    a.id === b.id &&
    a.videoId === b.videoId &&
    a.start === b.start &&
    a.end === b.end &&
    a.description === b.description &&
    a.mustUse === b.mustUse &&
    a.keepAudio === b.keepAudio &&
    a.status === b.status &&
    a.createdBy === b.createdBy &&
    a.tags.length === b.tags.length &&
    a.tags.every((t, i) => t === b.tags[i])
  );
}

export interface ClipChange {
  upserts: Clip[];
  deletes: string[];
}

export const isEmptyChange = (c: ClipChange): boolean => c.upserts.length === 0 && c.deletes.length === 0;

/** What the person changed since `base`: only these are sent. */
export function diffClips(base: readonly Clip[], local: readonly Clip[]): ClipChange {
  const before = new Map(base.map((c) => [c.id, c]));
  const upserts = local.filter((c) => {
    const b = before.get(c.id);
    return !b || !sameClip(b, c);
  });
  const have = new Set(local.map((c) => c.id));
  const deletes = base.filter((c) => !have.has(c.id)).map((c) => c.id);
  return { upserts, deletes };
}

/**
 * Clips the person has changed since base (edited, added or deleted) keep the
 * local version, even if disk deleted or edited them. Everything else takes disk.
 */
export function mergeClips(
  base: readonly Clip[],
  local: readonly Clip[],
  disk: readonly Clip[],
): Clip[] {
  const baseById = new Map(base.map((c) => [c.id, c]));
  const localById = new Map(local.map((c) => [c.id, c]));
  const diskById = new Map(disk.map((c) => [c.id, c]));
  const out: Clip[] = [];
  for (const l of local) {
    const b = baseById.get(l.id);
    if (!b || !sameClip(b, l)) out.push(l); // person's unsaved change
    else {
      const d = diskById.get(l.id);
      if (d) out.push(d); // untouched locally: disk wins; gone on disk: gone
    }
  }
  for (const d of disk) {
    if (localById.has(d.id)) continue;
    // Not local: either new on disk, or the person deleted it (unsaved).
    if (!baseById.has(d.id)) out.push(d);
  }
  return out;
}

export function mergeBrief(base: string, local: string, disk: string): string {
  return local !== base ? local : disk;
}

/** Revisions only move forward: an older or equal one never replaces newer knowledge. */
export const isNewer = (incoming: number, known: number): boolean => incoming > known;
