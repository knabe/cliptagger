// Export flow: flush saves, run export_handoff, follow export-progress.
import * as api from "./api.ts";
import { errorMessage } from "./core/errors.ts";
import { getState, setState } from "./state.ts";
import { flushAll, saveError } from "./tagging.ts";

export async function startExport(): Promise<void> {
  const before = getState();
  if (before.exporting.phase === "running" || !before.project) return;
  const projectId = before.projectId;
  const total = before.project.clips.filter((c) => c.status !== "suggested").length;
  setState({ exporting: { phase: "running", done: 0, total, description: "Saving…", cancelling: false } });
  const stillHere = () => getState().projectId === projectId;
  if (!(await flushAll())) {
    if (stillHere()) setState({ exporting: { phase: "error", message: `Could not save your clips, so nothing was exported: ${saveError()}` } });
    return;
  }
  const e = getState().exporting;
  if (stillHere() && e.phase === "running" && e.cancelling) {
    setState({ exporting: { phase: "cancelled" } });
    return;
  }
  try {
    const r = await api.exportHandoff();
    if (stillHere()) setState({ exporting: { phase: "done", dir: r.dir, clipCount: r.clipCount } });
  } catch (e) {
    if (!stillHere()) return;
    const msg = errorMessage(e);
    setState({ exporting: msg === "Export cancelled." ? { phase: "cancelled" } : { phase: "error", message: msg } });
  }
}

export function cancelExport(): void {
  const e = getState().exporting;
  if (e.phase !== "running") return;
  setState({ exporting: { ...e, cancelling: true } });
  api.cancelExport().catch(() => {
    /* the pending export_handoff reports the outcome */
  });
}

export async function reveal(): Promise<void> {
  try {
    await api.revealHandoff();
  } catch (e) {
    setState({ notice: errorMessage(e) });
  }
}

export function dismissExport(): void {
  if (getState().exporting.phase !== "running") setState({ exporting: { phase: "idle" } });
}

export function onProgress(ev: api.ExportProgressEvent): void {
  const s = getState();
  if (ev.projectId !== s.projectId || s.exporting.phase !== "running") return;
  setState({
    exporting: { phase: "running", done: ev.done, total: ev.total, description: ev.description, cancelling: s.exporting.cancelling },
  });
}

/** Best effort when leaving a project: stop a running export. */
export function abandon(): void {
  if (getState().exporting.phase === "running") api.cancelExport().catch(() => {});
}
