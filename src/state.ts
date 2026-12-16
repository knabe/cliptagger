import type { Clip, Project, VideoStatus } from "./api.ts";
import type { Marks } from "./core/marks.ts";
import type { SaveStatus } from "./core/saveQueue.ts";

export type ExportState =
  | { phase: "idle" }
  | { phase: "running"; done: number; total: number; description: string; cancelling: boolean }
  | { phase: "done"; dir: string; clipCount: number }
  | { phase: "cancelled" }
  | { phase: "error"; message: string };

export interface UndoEntry {
  clip: Clip;
  index: number;
}

export interface AppState {
  screen: "start" | "workspace";
  projectId: string | null;
  dir: string | null;
  project: Project | null;
  statuses: Record<string, VideoStatus>;
  currentId: string | null;
  importing: boolean;
  importIssues: { path: string; message: string }[];
  notice: string | null;
  dragging: boolean;
  selectedClipId: string | null;
  /** In/out marks, per video id. */
  marks: Record<string, Marks>;
  save: SaveStatus;
  exporting: ExportState;
  undo: UndoEntry | null;
}

let state: AppState = {
  screen: "start",
  projectId: null,
  dir: null,
  project: null,
  statuses: {},
  currentId: null,
  importing: false,
  importIssues: [],
  notice: null,
  dragging: false,
  selectedClipId: null,
  marks: {},
  save: { phase: "idle", message: null },
  exporting: { phase: "idle" },
  undo: null,
};

const listeners = new Set<(s: AppState) => void>();

export const getState = (): AppState => state;

export function setState(patch: Partial<AppState>): void {
  state = { ...state, ...patch };
  for (const l of listeners) l(state);
}

export function subscribe(fn: (s: AppState) => void): void {
  listeners.add(fn);
}

export function setStatus(videoId: string, status: VideoStatus): void {
  setState({ statuses: { ...state.statuses, [videoId]: status } });
}
