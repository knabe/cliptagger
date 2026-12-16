// Typed wrappers for the contract in docs/architecture.md.
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { open } from "@tauri-apps/plugin-dialog";
import { errorMessage } from "./core/errors.ts";

export interface Video {
  id: string;
  path: string;
  fileName: string;
  duration: number;
  width: number;
  height: number;
  fps: number;
  variableFrameRate: boolean;
  hdr: boolean;
  hasAudio: boolean;
  codec: string;
}

export interface Clip {
  id: string;
  videoId: string;
  start: number;
  end: number;
  description: string;
  tags: string[];
  mustUse: boolean;
  keepAudio: boolean;
  status: "accepted" | "suggested";
  createdBy: "person" | "agent";
}

export interface Project {
  version: 1;
  id: string;
  name: string;
  brief: string;
  revision: number;
  videos: Video[];
  clips: Clip[];
}

export type VideoStatus =
  | { state: "queued" }
  | { state: "building"; progress: number }
  | { state: "ready"; previewPath: string }
  | { state: "missing" }
  | { state: "error"; message: string };

export interface OpenProject {
  dir: string;
  project: Project;
  statuses: Record<string, VideoStatus>;
}

export interface ImportResult {
  added: Video[];
  failed: { path: string; message: string }[];
}

export interface VideoStatusEvent {
  projectId: string;
  videoId: string;
  status: VideoStatus;
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(cmd, args);
  } catch (e) {
    throw new Error(errorMessage(e));
  }
}

export const createProject = (parentDir: string, name: string) =>
  call<OpenProject>("create_project", { parentDir, name });
export const openProject = (dir: string) =>
  call<OpenProject>("open_project", { dir });
export const importVideos = (paths: string[]) =>
  call<ImportResult>("import_videos", { paths });

export const changeClips = (upserts: Clip[], deletes: string[]) =>
  call<Project>("change_clips", { upserts, deletes });
export const saveDetails = (name: string, brief: string) =>
  call<Project>("save_details", { name, brief });
export const removeVideo = (videoId: string) => call<Project>("remove_video", { videoId });
export const exportHandoff = () => call<ExportResult>("export_handoff");
export const cancelExport = () => call<void>("cancel_export");
export const revealHandoff = () => call<void>("reveal_handoff");

export interface ExportResult {
  dir: string;
  clipCount: number;
}

export interface ExportProgressEvent {
  projectId: string;
  done: number;
  total: number;
  description: string;
}

export function onExportProgress(
  cb: (ev: ExportProgressEvent) => void,
): Promise<UnlistenFn> {
  return listen<ExportProgressEvent>("export-progress", (e) => cb(e.payload));
}

/**
 * Runs `handler` when the window is asked to close and waits for it. The Tauri
 * JS API destroys the window itself after the handler returns, which needs the
 * `core:window:allow-destroy` capability.
 */
export function onWindowClose(handler: () => Promise<void>): Promise<UnlistenFn> {
  return getCurrentWindow().onCloseRequested(async () => {
    try {
      await handler();
    } catch {
      /* never block closing */
    }
  });
}

export interface ProjectChangedEvent {
  projectId: string;
  project: Project;
}

export function onProjectChanged(cb: (ev: ProjectChangedEvent) => void): Promise<UnlistenFn> {
  return listen<ProjectChangedEvent>("project-changed", (e) => cb(e.payload));
}

export function onVideoStatus(
  cb: (ev: VideoStatusEvent) => void,
): Promise<UnlistenFn> {
  return listen<VideoStatusEvent>("video-status", (e) => cb(e.payload));
}

export type DropEvent =
  | { type: "enter" | "over" | "leave" }
  | { type: "drop"; paths: string[] };

export function onFileDrop(cb: (ev: DropEvent) => void): Promise<UnlistenFn> {
  return getCurrentWebview().onDragDropEvent((e) => {
    const p = e.payload;
    if (p.type === "drop") cb({ type: "drop", paths: p.paths });
    else cb({ type: p.type });
  });
}

let previewBase: string | null = null;

/** Call once before any preview is shown. On Linux previews come from the app's own local server. */
export async function initPreviews(): Promise<void> {
  previewBase = await call<string | null>("preview_base");
}

export const previewUrl = (previewPath: string) =>
  previewBase === null ? convertFileSrc(previewPath) : previewBase + previewPath.slice(previewPath.lastIndexOf("/") + 1);

const VIDEO_EXTENSIONS = [
  "mp4", "mov", "m4v", "mkv", "avi", "webm", "mts", "m2ts", "mxf", "mpg", "mpeg", "3gp",
];

export async function pickFolder(title: string): Promise<string | null> {
  const r = await open({ directory: true, multiple: false, title });
  return typeof r === "string" ? r : null;
}

export async function pickVideos(): Promise<string[]> {
  const r = await open({
    multiple: true,
    directory: false,
    title: "Add videos",
    filters: [{ name: "Video", extensions: VIDEO_EXTENSIONS }],
  });
  if (!r) return [];
  return Array.isArray(r) ? r : [r];
}
