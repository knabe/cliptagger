import { exportBlock, isSuggested } from "./core/clips.ts";
import { button, h, setText } from "./dom.ts";
import { isMac } from "./platform.ts";
import type { AppState } from "./state.ts";

export interface ExportActions {
  start(): void;
  cancel(): void;
  reveal(): void;
  dismiss(): void;
  /** Select the clip that needs a description and focus its description field. */
  showClip(id: string): void;
}

export function createExportPanel(actions: ExportActions): { el: HTMLElement; render: (s: AppState) => void } {
  const el = h("section", "export");
  el.setAttribute("aria-label", "Export");

  const exportBtn = h("button", "btn btn-primary export-btn");
  exportBtn.type = "button";
  exportBtn.addEventListener("click", actions.start);

  const reasonId = "export-reason";
  const reason = h("div", "export-reason-box");
  reason.id = reasonId;
  const reasonText = h("p", "export-reason");
  const reasonLink = button("", "link-btn", () => {
    if (firstId) actions.showClip(firstId);
  });
  reason.append(reasonText, reasonLink);
  let firstId: string | null = null;

  const progress = h("div", "export-progress");
  progress.setAttribute("role", "status");
  const bar = h("div", "bar export-bar");
  const fill = h("span", "bar-fill");
  bar.append(fill);
  const line = h("p", "export-line");
  const detail = h("p", "export-detail");
  const cancel = button("Cancel export", "btn btn-small", actions.cancel);
  progress.append(line, bar, detail, cancel);

  const result = h("div", "export-result");
  result.setAttribute("role", "status");
  const resultText = h("p", "export-line");
  const resultRow = h("div", "export-actions");
  const showBtn = button(isMac ? "Show in Finder" : "Open folder", "btn btn-small", actions.reveal);
  const dismiss = button("Dismiss", "btn btn-small", actions.dismiss);
  resultRow.append(showBtn, dismiss);
  result.append(resultText, resultRow);

  const note = h("p", "export-note");
  el.append(exportBtn, reason, note, progress, result);

  function render(s: AppState) {
    const clips = s.project?.clips ?? [];
    const ids = s.project?.videos.map((v) => v.id) ?? [];
    const block = exportBlock(clips, ids);
    const ex = s.exporting;
    const running = ex.phase === "running";
    const left = clips.filter(isSuggested).length;
    const n = clips.length - left;

    setText(exportBtn, `Export ${n} ${n === 1 ? "clip" : "clips"}`);
    exportBtn.disabled = block !== null || running;
    exportBtn.hidden = running;
    if (block) exportBtn.setAttribute("aria-describedby", reasonId);
    else exportBtn.removeAttribute("aria-describedby");

    const showReason = block !== null && !running;
    reasonText.hidden = !(showReason && block?.kind === "none");
    reasonLink.hidden = !(showReason && block?.kind === "missing");
    if (block?.kind === "none") {
      setText(
        reasonText,
        block.suggestions > 0
          ? "Only suggestions so far. Accept some to export them (select one and press A)."
          : "Nothing to export yet. Press I and O to mark a range, then Enter to add a clip.",
      );
      firstId = null;
    } else if (block?.kind === "missing") {
      firstId = block.firstId;
      setText(
        reasonLink,
        `${block.count} ${block.count === 1 ? "clip needs" : "clips need"} a description. Go to the first one.`,
      );
    } else {
      firstId = null;
    }

    note.hidden = left === 0 || running;
    setText(note, `${left} ${left === 1 ? "suggestion stays" : "suggestions stay"} out of the export until accepted.`);

    progress.hidden = !running;
    if (ex.phase === "running") {
      setText(line, ex.cancelling ? "Cancelling…" : `Exporting clip ${Math.min(ex.done + 1, ex.total)} of ${ex.total}`);
      fill.style.width = `${ex.total > 0 ? Math.round((ex.done / ex.total) * 100) : 0}%`;
      setText(detail, ex.description);
      cancel.disabled = ex.cancelling;
    }

    result.hidden = !(ex.phase === "done" || ex.phase === "cancelled" || ex.phase === "error");
    result.classList.toggle("is-error", ex.phase === "error");
    showBtn.hidden = ex.phase !== "done";
    if (ex.phase === "done") {
      setText(resultText, `Exported ${ex.clipCount} ${ex.clipCount === 1 ? "clip" : "clips"}.`);
      resultText.title = ex.dir;
    } else if (ex.phase === "cancelled") {
      setText(resultText, "Export cancelled.");
    } else if (ex.phase === "error") {
      setText(resultText, ex.message);
    }
  }

  return { el, render };
}
