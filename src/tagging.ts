// Marks, clips, autosave and video removal. Talks to the player only through `host`.
import * as api from "./api.ts";
import type { Clip, Project, Video } from "./api.ts";
import { addTags, clampEdge, isSuggested, newClip, nextSuggestion, type Edge } from "./core/clips.ts";
import { errorMessage } from "./core/errors.ts";
import { EMPTY_MARKS, marksToRange, setIn, setOut, type Marks } from "./core/marks.ts";
import { combineStatus, SaveQueue } from "./core/saveQueue.ts";
import { diffClips, isEmptyChange, isNewer, mergeBrief, mergeClips } from "./core/sync.ts";
import { clamp } from "./core/time.ts";
import { getState, setState } from "./state.ts";

/** What the workspace lets this module do to the player. */
export interface Host {
  time(): number;
  /** Pause, then seek within the current video. */
  seek(t: number): void;
  /** Remember where a video should open, for a video that is not loaded yet. */
  remember(videoId: string, t: number): void;
  playRange(start: number, end: number, loop: boolean, from?: number): void;
  setLoop(on: boolean): void;
}

let host: Host | null = null;
export function setHost(h: Host): void {
  host = h;
}

const DEBOUNCE_MS = 700;
let clipQueue: SaveQueue<number> | null = null;
let detailsQueue: SaveQueue<number> | null = null;
let undoTimer: ReturnType<typeof setTimeout> | undefined;

// Last state known to be on disk, and its revision.
let base: Clip[] = [];
let baseBrief = "";
let baseRevision = -1;

function publishSave(): void {
  setState({ save: combineStatus([clipQueue?.getStatus(), detailsQueue?.getStatus()]) });
}

/**
 * Start autosaving for a freshly opened project. Queues never outlive their
 * project. The queues are only triggers: each send reads the newest local state
 * and sends the difference from `base`.
 */
export function attach(projectId: string, project: Project): void {
  detach();
  base = project.clips;
  baseBrief = project.brief;
  baseRevision = project.revision ?? 0;
  const sameProject = () => getState().projectId === projectId;
  clipQueue = new SaveQueue<number>(async () => {
    if (!sameProject()) throw new Error("The project changed before this save.");
    const local = getState().project?.clips ?? [];
    const change = diffClips(base, local);
    if (isEmptyChange(change)) return;
    const p = await api.changeClips(change.upserts, change.deletes);
    if (sameProject()) takeDisk(p);
  }, DEBOUNCE_MS);
  detailsQueue = new SaveQueue<number>(async () => {
    if (!sameProject()) throw new Error("The project changed before this save.");
    const cur = getState().project;
    if (!cur || cur.brief === baseBrief) return;
    const p = await api.saveDetails(cur.name, cur.brief);
    if (sameProject()) takeDisk(p);
  }, DEBOUNCE_MS);
  clipQueue.onChange(publishSave);
  detailsQueue.onChange(publishSave);
}

/**
 * Take in a project read from disk (a save response or project-changed event).
 * Unsaved local changes win; nothing is marked dirty by an incoming change.
 * Older or equal revisions are ignored.
 */
export function takeDisk(p: Project): void {
  const s = getState();
  if (!s.project || p.id !== s.project.id || !isNewer(p.revision ?? 0, baseRevision)) return;
  const clips = mergeClips(base, s.project.clips, p.clips);
  const brief = mergeBrief(baseBrief, s.project.brief, p.brief);
  base = p.clips;
  baseBrief = p.brief;
  baseRevision = p.revision ?? 0;
  const currentId = p.videos.some((v) => v.id === s.currentId) ? s.currentId : (p.videos[0]?.id ?? null);
  setState({
    project: { ...s.project, name: p.name, videos: p.videos, clips, brief },
    currentId,
    selectedClipId: clips.some((c) => c.id === s.selectedClipId) ? s.selectedClipId : null,
  });
}

export function detach(): void {
  clipQueue?.dispose();
  detailsQueue?.dispose();
  clipQueue = null;
  detailsQueue = null;
  base = [];
  baseBrief = "";
  baseRevision = -1;
  clearTimeout(undoTimer);
}

/** True when everything is on disk (or nothing is open). */
export async function flushAll(): Promise<boolean> {
  const results = await Promise.all([clipQueue?.flush() ?? true, detailsQueue?.flush() ?? true]);
  publishSave();
  return results.every(Boolean);
}

export function hasUnsaved(): boolean {
  return Boolean(clipQueue?.isDirty || detailsQueue?.isDirty);
}

export const saveError = (): string =>
  combineStatus([clipQueue?.getStatus(), detailsQueue?.getStatus()]).message ?? "Unknown error";

/** After a text edit is committed, save without waiting for the debounce. */
export function retrySaveIfPending(): void {
  if (hasUnsaved()) void flushAll();
}

export function retrySave(): void {
  void flushAll();
}

// ---- helpers ----

function currentVideo(): Video | null {
  const s = getState();
  return s.project?.videos.find((v) => v.id === s.currentId) ?? null;
}

export const frameOf = (v: Video): number => 1 / (v.fps > 0 ? v.fps : 30);

function setClips(next: Clip[]): void {
  const s = getState();
  if (!s.project) return;
  setState({ project: { ...s.project, clips: next } });
  clipQueue?.schedule(Date.now());
}

// ---- marks ----

function setMarks(videoId: string, m: Marks): void {
  setState({ marks: { ...getState().marks, [videoId]: m } });
}

export function markIn(): void {
  const v = currentVideo();
  if (!v || !host) return;
  const t = clamp(host.time(), 0, v.duration);
  setMarks(v.id, setIn(getState().marks[v.id] ?? EMPTY_MARKS, t, frameOf(v)));
}

export function markOut(): void {
  const v = currentVideo();
  if (!v || !host) return;
  const t = clamp(host.time(), 0, v.duration);
  setMarks(v.id, setOut(getState().marks[v.id] ?? EMPTY_MARKS, t, frameOf(v)));
}

export function clearMarks(): void {
  const v = currentVideo();
  if (!v || !getState().marks[v.id]) return;
  const { [v.id]: _gone, ...rest } = getState().marks;
  setState({ marks: rest });
}

export function currentMarks(): Marks {
  const v = currentVideo();
  return (v && getState().marks[v.id]) || EMPTY_MARKS;
}

/** Creates the clip from the current video's marks. Returns its id, or null if marks are incomplete. */
export function addClipFromMarks(): string | null {
  const s = getState();
  const v = currentVideo();
  if (!s.project || !v) return null;
  const range = marksToRange(s.marks[v.id] ?? EMPTY_MARKS, v.duration, frameOf(v));
  if (!range) return null;
  const clip = newClip(crypto.randomUUID(), v.id, range.start, range.end);
  const { [v.id]: _gone, ...rest } = s.marks;
  // Clip first: selecting an id that is not in the list yet would be undone at once.
  setClips([...s.project.clips, clip]);
  setState({ marks: rest, selectedClipId: clip.id });
  return clip.id;
}

// ---- clips ----

export function updateClip(id: string, patch: Partial<Omit<Clip, "id" | "videoId">>): void {
  const s = getState();
  if (!s.project) return;
  setClips(s.project.clips.map((c) => (c.id === id ? { ...c, ...patch } : c)));
}

export function addClipTags(id: string, raw: string[]): void {
  const c = getState().project?.clips.find((x) => x.id === id);
  if (!c) return;
  const tags = addTags(c.tags, raw);
  if (tags !== c.tags) updateClip(id, { tags });
}

export function removeClipTag(id: string, tag: string): void {
  const c = getState().project?.clips.find((x) => x.id === id);
  if (c) updateClip(id, { tags: c.tags.filter((t) => t !== tag) });
}

/** Move one edge (clamped to the video and to at least one frame). */
export function moveEdge(id: string, edge: Edge, t: number): void {
  const s = getState();
  const c = s.project?.clips.find((x) => x.id === id);
  const v = s.project?.videos.find((x) => x.id === c?.videoId);
  if (!c || !v) return;
  const r = clampEdge(edge, t, c, v.duration, frameOf(v));
  if (r.start !== c.start || r.end !== c.end) updateClip(id, r);
}

export function edgeAtPlayhead(id: string, edge: Edge): void {
  if (host) moveEdge(id, edge, host.time());
}

export function selectClip(id: string | null, seek = true): void {
  const s = getState();
  if (id === null) {
    if (s.selectedClipId !== null) setState({ selectedClipId: null });
    return;
  }
  const c = s.project?.clips.find((x) => x.id === id);
  if (!c || !host) return;
  if (seek) {
    if (c.videoId === s.currentId) host.seek(c.start);
    else host.remember(c.videoId, c.start);
  }
  setState({ selectedClipId: id, currentId: c.videoId });
}

// Whether playing a clip loops it. A preference of this machine, not of the project.
const LOOP_KEY = "cliptagger.loopClip";
let loopClip = localStorage.getItem(LOOP_KEY) !== "0";
export const isLoopClip = (): boolean => loopClip;
export function setLoopClip(on: boolean): void {
  loopClip = on;
  localStorage.setItem(LOOP_KEY, on ? "1" : "0");
  host?.setLoop(on);
}

function selectedHere(): Clip | null {
  const s = getState();
  const c = s.project?.clips.find((x) => x.id === s.selectedClipId);
  return c && c.videoId === s.currentId ? c : null;
}

export function playSelected(): void {
  const c = selectedHere();
  if (c) host?.playRange(c.start, c.end, loopClip);
}

/**
 * Space while paused: if the playhead is inside the selected clip, play only that clip,
 * from the playhead (from its start when the playhead sits at its end). Returns false
 * when there is no such clip, so the caller plays the video normally.
 */
export function playSelectedAtPlayhead(): boolean {
  const c = selectedHere();
  if (!c || !host) return false;
  const t = host.time();
  if (t < c.start - 0.01 || t > c.end + 0.01) return false;
  host.playRange(c.start, c.end, loopClip, t < c.end - 0.05 ? Math.max(t, c.start) : c.start);
  return true;
}

export function acceptClip(id: string): void {
  updateClip(id, { status: "accepted" });
}

/** Accept every suggestion on the video now shown. */
export function acceptAll(): void {
  const s = getState();
  if (!s.project) return;
  const here = s.currentId;
  setClips(s.project.clips.map((c) => (isSuggested(c) && c.videoId === here ? { ...c, status: "accepted" as const } : c)));
}

/** Review step: accept (or reject) the selected suggestion and show the next one. */
export function reviewSelected(accept: boolean): void {
  const s = getState();
  const c = s.project?.clips.find((x) => x.id === s.selectedClipId);
  if (!s.project || !c || !isSuggested(c)) return;
  const next = nextSuggestion(s.project.clips, s.project.videos.map((v) => v.id), c.id);
  if (accept) acceptClip(c.id);
  else deleteClip(c.id);
  if (next) selectClip(next); // seeks to its first frame, plays nothing
}

export function deleteClip(id: string): void {
  const s = getState();
  if (!s.project) return;
  const index = s.project.clips.findIndex((c) => c.id === id);
  if (index < 0) return;
  const clip = s.project.clips[index];
  setClips(s.project.clips.filter((c) => c.id !== id));
  setState({ undo: { clip, index }, selectedClipId: s.selectedClipId === id ? null : s.selectedClipId });
  clearTimeout(undoTimer);
  undoTimer = setTimeout(() => setState({ undo: null }), 12000);
}

export function undoDelete(): void {
  const s = getState();
  if (!s.undo || !s.project) return;
  const { clip, index } = s.undo;
  clearTimeout(undoTimer);
  // The video may have been removed meanwhile; a clip without a video cannot be restored.
  if (!s.project.videos.some((v) => v.id === clip.videoId)) {
    setState({ undo: null });
    return;
  }
  const list = [...s.project.clips];
  list.splice(Math.min(index, list.length), 0, clip);
  setState({ undo: null });
  setClips(list);
  selectClip(clip.id);
}

export function dismissUndo(): void {
  clearTimeout(undoTimer);
  setState({ undo: null });
}

// ---- brief ----

export function setBrief(brief: string): void {
  const s = getState();
  if (!s.project) return;
  setState({ project: { ...s.project, brief } });
  detailsQueue?.schedule(Date.now());
}

// ---- videos ----

export async function removeVideo(id: string): Promise<void> {
  const projectId = getState().projectId;
  // The backend checks the saved clips, so make sure it has the latest ones.
  if (!(await flushAll())) {
    setState({ notice: `Could not save your changes before removing the video: ${saveError()}` });
    return;
  }
  try {
    await api.removeVideo(id);
  } catch (e) {
    if (getState().projectId === projectId) setState({ notice: errorMessage(e) });
    return;
  }
  const s = getState();
  if (s.projectId !== projectId || !s.project) return;
  const videos = s.project.videos.filter((v) => v.id !== id);
  const gone = s.project.videos.findIndex((v) => v.id === id);
  const { [id]: _m, ...marks } = s.marks;
  const { [id]: _st, ...statuses } = s.statuses;
  setState({
    project: { ...s.project, videos },
    statuses,
    marks,
    currentId: s.currentId === id ? (videos[Math.min(gone, videos.length - 1)]?.id ?? null) : s.currentId,
    notice: null,
  });
}
