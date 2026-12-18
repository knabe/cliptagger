import { button, h, setText } from "./dom.ts";
import { createClipPanel } from "./clippanel.ts";
import { createExportPanel, type ExportActions } from "./exportpanel.ts";
import { isMac } from "./platform.ts";
import type { AppState } from "./state.ts";
import * as tagging from "./tagging.ts";

export interface RightColumnActions extends ExportActions {
  returnFocus(): void;
}

const SHORTCUTS: [string, string][] = [
  ["Space or K", "Play or pause; inside the selected clip, play just that clip (loops unless Loop is off)"],
  ["J / L", "Play backward / forward (press again for 2x, 4x)"],
  ["Left / Right", "Back or forward one frame"],
  ["Shift + Left / Right", "Back or forward one second"],
  ["Home / End", "Start / end of the video"],
  ["Up / Down", "Previous / next video"],
  ["I / O", "Mark in / out at the playhead"],
  ["Enter", "Add a clip from the marks, then type its description"],
  ["A / X", "Accept / reject the selected suggestion and show the next one"],
  ["Esc", "Clear the marks of this video"],
  [isMac ? "Cmd + Z" : "Ctrl + Z", "Undo deleting a clip"],
  ["?", "Show or hide this list"],
  ["In a text field", "Enter saves and returns to the player; Shift+Enter adds a line; Enter or comma adds a tag"],
];

export function createRightColumn(actions: RightColumnActions): {
  el: HTMLElement;
  render: (s: AppState) => void;
  focusDescription: () => void;
  toggleHelp: () => void;
} {
  const el = h("aside", "rightcol");
  el.setAttribute("aria-label", "Clips and export");

  // Sticky top: export plus autosave state.
  const top = h("div", "rc-top");
  const exportPanel = createExportPanel(actions);
  const saveRow = h("div", "save-row");
  const saveText = h("span", "save-text");
  saveText.setAttribute("role", "status");
  const retry = button("Retry", "btn btn-small", tagging.retrySave);
  saveRow.append(saveText, retry);
  top.append(exportPanel.el, saveRow);

  const clipPanel = createClipPanel({ returnFocus: actions.returnFocus });

  // Brief
  const brief = h("section", "brief");
  const briefId = "project-brief";
  const briefLabel = h("label", "section-title", "Project brief");
  briefLabel.htmlFor = briefId;
  const briefArea = h("textarea", "field field-area");
  briefArea.id = briefId;
  briefArea.rows = 4;
  briefArea.placeholder = "e.g. A 60 second highlight reel of the trip, upbeat, ending on the sunset";
  const briefHint = h("p", "hint", "Describe what the final video should be. The editor reads this together with your clips.");
  briefArea.addEventListener("input", () => tagging.setBrief(briefArea.value));
  briefArea.addEventListener("blur", tagging.retrySaveIfPending);
  briefArea.addEventListener("keydown", (e) => {
    if (e.key === "Escape") {
      briefArea.blur();
      actions.returnFocus();
    }
  });
  brief.append(briefLabel, briefArea, briefHint);

  // Shortcuts
  const help = h("details", "shortcuts");
  help.append(h("summary", "", "Keyboard shortcuts (?)"));
  const dl = h("dl", "shortcut-list");
  for (const [keys, what] of SHORTCUTS) {
    dl.append(h("dt", "", keys), h("dd", "", what));
  }
  help.append(dl);

  // Two panes under the export bar: the clip list (with brief and shortcuts) scrolls,
  // the selected clip's editor stays where it is.
  const scroll = h("div", "rc-scroll");
  scroll.append(clipPanel.listEl, brief, help);
  const editorPane = h("div", "rc-editor");
  editorPane.append(clipPanel.editorEl);
  el.append(top, scroll, editorPane);

  function render(s: AppState) {
    exportPanel.render(s);
    clipPanel.render(s);
    const p = s.save.phase;
    saveRow.hidden = p === "idle";
    retry.hidden = p !== "failed";
    saveRow.classList.toggle("is-error", p === "failed");
    setText(
      saveText,
      p === "failed" ? `Not saved: ${s.save.message ?? "unknown error"}` : p === "saved" ? "All changes saved" : p === "idle" ? "" : "Saving…",
    );
    const brief = s.project?.brief ?? "";
    if (document.activeElement !== briefArea && briefArea.value !== brief) briefArea.value = brief;
  }

  return {
    el,
    render,
    focusDescription: clipPanel.focusDescription,
    toggleHelp: () => {
      help.open = !help.open;
      if (help.open) help.scrollIntoView({ block: "nearest" });
    },
  };
}
