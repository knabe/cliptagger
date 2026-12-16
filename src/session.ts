// Project lifecycle, status events and imports.
import * as api from "./api.ts";
import type { OpenProject, ProjectChangedEvent, VideoStatusEvent } from "./api.ts";
import { errorMessage } from "./core/errors.ts";
import { mergeStatus } from "./core/status.ts";
import { abandon, onProgress } from "./exporter.ts";
import { getState, setState, setStatus } from "./state.ts";
import * as tagging from "./tagging.ts";

let loading = false;
let buffer: VideoStatusEvent[] = [];
let changes: ProjectChangedEvent[] = [];

function handleEvent(ev: VideoStatusEvent): void {
  const s = getState();
  // While create/open is pending (or no project is open) the project id is
  // not known yet: buffer, and filter when the result arrives.
  if (loading || !s.projectId) {
    if (buffer.length < 5000) buffer.push(ev);
    return;
  }
  if (ev.projectId !== s.projectId) return;
  setStatus(ev.videoId, ev.status);
}

function handleChanged(ev: ProjectChangedEvent): void {
  const s = getState();
  if (loading || !s.projectId) {
    if (changes.length < 500) changes.push(ev);
    return;
  }
  if (ev.projectId === s.projectId) tagging.takeDisk(ev.project);
}

/** Must finish before any create/open is allowed. */
export async function initSession(): Promise<void> {
  await api.onVideoStatus(handleEvent);
  await api.onProjectChanged(handleChanged);
  await api.onExportProgress(onProgress);
  try {
    // Flush pending edits before the window goes away. Needs core:window:allow-destroy.
    await api.onWindowClose(async () => {
      if (getState().screen !== "workspace" || !tagging.hasUnsaved()) return;
      await Promise.race([tagging.flushAll(), new Promise<void>((r) => setTimeout(r, 4000))]);
    });
  } catch {
    /* without the listener the window just closes */
  }
  await api.onFileDrop((ev) => {
    const s = getState();
    if (s.screen !== "workspace") return;
    if (ev.type === "drop") {
      setState({ dragging: false });
      void importPaths(ev.paths);
    } else {
      const dragging = ev.type !== "leave";
      if (s.dragging !== dragging) setState({ dragging });
    }
  });
}

async function enter(pending: Promise<OpenProject>): Promise<void> {
  buffer = [];
  changes = [];
  closeBlocked = false;
  loading = true;
  try {
    const op = await pending;
    const id = op.project.id;
    const statuses = { ...op.statuses };
    // Events that arrived before the result: merge so older never wins.
    for (const ev of buffer) {
      if (ev.projectId === id) {
        statuses[ev.videoId] = mergeStatus(statuses[ev.videoId], ev.status);
      }
    }
    setState({
      screen: "workspace",
      projectId: id,
      dir: op.dir,
      project: op.project,
      statuses,
      currentId: op.project.videos[0]?.id ?? null,
      importing: false,
      importIssues: [],
      notice: null,
      dragging: false,
      selectedClipId: null,
      marks: {},
      save: { phase: "idle", message: null },
      exporting: { phase: "idle" },
      undo: null,
    });
    tagging.attach(id, op.project);
    for (const ev of changes) if (ev.projectId === id) tagging.takeDisk(ev.project);
  } finally {
    loading = false;
    buffer = [];
    changes = [];
  }
}

/** Resolves false if the user cancelled the folder picker. Throws readable Errors. */
export async function newProject(name: string): Promise<boolean> {
  const parent = await api.pickFolder("Choose where to create the project folder");
  if (!parent) return false;
  await enter(api.createProject(parent, name));
  return true;
}

export async function openExisting(): Promise<boolean> {
  const dir = await api.pickFolder("Open project folder");
  if (!dir) return false;
  await enter(api.openProject(dir));
  return true;
}

let closeBlocked = false;

/**
 * Saves pending edits, then leaves the project. If saving fails the project stays
 * open and a notice explains; asking to close again leaves without saving.
 */
export async function closeProject(): Promise<void> {
  if (!(await tagging.flushAll()) && !closeBlocked) {
    closeBlocked = true;
    setState({
      notice: `Your latest changes are not saved: ${tagging.saveError()} Press Close again to leave without saving.`,
    });
    return;
  }
  closeBlocked = false;
  abandon();
  tagging.detach();
  buffer = [];
  changes = [];
  setState({
    screen: "start",
    projectId: null,
    dir: null,
    project: null,
    statuses: {},
    currentId: null,
    importIssues: [],
    notice: null,
    dragging: false,
    selectedClipId: null,
    marks: {},
    save: { phase: "idle", message: null },
    exporting: { phase: "idle" },
    undo: null,
  });
}

export async function addVideos(): Promise<void> {
  try {
    const paths = await api.pickVideos();
    if (paths.length) await importPaths(paths);
  } catch (e) {
    setState({ notice: errorMessage(e) });
  }
}

export async function importPaths(paths: string[]): Promise<void> {
  const s = getState();
  if (!s.project || paths.length === 0) return;
  if (s.importing) {
    setState({ notice: "An import is already running. Try again when it finishes." });
    return;
  }
  const projectId = s.projectId;
  setState({ importing: true, notice: null, importIssues: [] });
  try {
    const result = await api.importVideos(paths);
    const cur = getState();
    if (cur.projectId !== projectId || !cur.project) return;
    const known = new Set(cur.project.videos.map((v) => v.id));
    const added = result.added.filter((v) => !known.has(v.id));
    setState({
      project: { ...cur.project, videos: [...cur.project.videos, ...added] },
      currentId: cur.currentId ?? added[0]?.id ?? null,
      importIssues: result.failed,
    });
  } catch (e) {
    setState({ notice: errorMessage(e) });
  } finally {
    setState({ importing: false });
  }
}
