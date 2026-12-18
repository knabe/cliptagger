import type { Clip, Video } from "./api.ts";
import { collectTags, isSuggested, needsDescription, splitTagText, suggestTags } from "./core/clips.ts";
import { formatTime } from "./core/time.ts";
import { button, h, setText } from "./dom.ts";
import type { AppState } from "./state.ts";
import * as tagging from "./tagging.ts";

export interface ClipPanelActions {
  /** Give keyboard focus back to the player so shortcuts work. */
  returnFocus(): void;
}

const seconds = (n: number) => `${n.toFixed(n < 10 ? 2 : 1)} s`;

/**
 * The clips of the video on screen (`listEl`, with the undo bar) and the editor for the
 * selected clip (`editorEl`). The right column scrolls the list and keeps the editor fixed.
 */
export function createClipPanel(actions: ClipPanelActions): {
  listEl: HTMLElement;
  editorEl: HTMLElement;
  render: (s: AppState) => void;
  focusDescription: () => void;
} {
  const el = h("div", "clip-panel");

  // ---- undo bar ----
  const undoBar = h("div", "undo-bar");
  undoBar.setAttribute("role", "status");
  const undoText = h("span", "undo-text", "Clip deleted.");
  undoBar.append(
    undoText,
    button("Undo", "btn btn-small", tagging.undoDelete),
    button("Dismiss", "btn btn-small", tagging.dismissUndo, "Dismiss"),
  );

  // ---- editor ----
  const editor = h("section", "editor");
  editor.setAttribute("aria-label", "Selected clip");
  const editorTitle = h("h2", "section-title", "Selected clip");
  const editorEmpty = h("p", "hint", "Select a clip above or on the timeline. To make one: press I and O, then Enter.");
  const body = h("div", "editor-body");

  const suggestBar = h("div", "suggest-bar");
  suggestBar.append(
    h("span", "suggest-label", "Suggestion: not exported until accepted."),
    button("Accept", "btn btn-small btn-primary", () => id && tagging.acceptClip(id)),
    button("Reject", "btn btn-small", () => id && tagging.deleteClip(id)),
  );
  const range = h("p", "clip-range");

  const descId = "clip-description";
  const descLabel = h("label", "field-label", "Description");
  descLabel.htmlFor = descId;
  const desc = h("textarea", "field field-area");
  desc.id = descId;
  desc.rows = 3;
  desc.spellcheck = true;
  desc.placeholder = "What happens, and why it is worth using";
  const descHint = h("p", "hint", "Enter saves and returns to the player. Shift+Enter adds a line.");

  const tagId = "clip-tag-input";
  const tagLabel = h("label", "field-label", "Tags");
  tagLabel.htmlFor = tagId;
  const tagList = h("ul", "tag-list");
  tagList.setAttribute("aria-label", "Tags on this clip");
  const tagInput = h("input", "field");
  tagInput.id = tagId;
  tagInput.type = "text";
  tagInput.autocomplete = "off";
  tagInput.spellcheck = false;
  tagInput.placeholder = "Add a tag, then Enter or comma";
  const suggestions = h("div", "tag-suggestions");
  suggestions.setAttribute("aria-label", "Tag suggestions");

  const mustLabel = h("label", "check");
  const must = h("input");
  must.type = "checkbox";
  mustLabel.append(must, h("span", "", "Must use in the final video"));
  const audioLabel = h("label", "check");
  const audio = h("input");
  audio.type = "checkbox";
  audioLabel.append(audio, h("span", "", "Keep this clip's own audio"));
  const noAudio = h("p", "hint", "This video has no audio, so there is nothing to keep.");

  const setIn = button("Set in to playhead", "btn btn-small", () => id && tagging.edgeAtPlayhead(id, "start"));
  const setOut = button("Set out to playhead", "btn btn-small", () => id && tagging.edgeAtPlayhead(id, "end"));
  const play = button("Play clip", "btn btn-small", tagging.playSelected);
  play.title = "Play only this clip (Space, with the playhead inside it)";
  const loopLabel = h("label", "check check-inline");
  const loop = h("input");
  loop.type = "checkbox";
  loop.checked = tagging.isLoopClip();
  loop.addEventListener("change", () => tagging.setLoopClip(loop.checked));
  loopLabel.append(loop, h("span", "", "Loop"));
  const del = button("Delete clip", "btn btn-small btn-danger", () => id && tagging.deleteClip(id));
  const row1 = h("div", "editor-actions");
  row1.append(setIn, setOut);
  const row2 = h("div", "editor-actions");
  row2.append(play, loopLabel, del);

  body.append(suggestBar, range, descLabel, desc, descHint, tagLabel, tagList, tagInput, suggestions, mustLabel, audioLabel, noAudio, row1, row2);
  editor.append(editorTitle, editorEmpty, body);

  let id: string | null = null; // clip currently shown in the editor
  let allTags: string[] = [];
  let currentTags: string[] = [];

  desc.addEventListener("input", () => id && tagging.updateClip(id, { description: desc.value }));
  desc.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      finishEditing();
    } else if (e.key === "Escape") {
      e.preventDefault();
      finishEditing();
    }
  });
  function finishEditing() {
    desc.blur();
    tagInput.blur();
    tagging.retrySaveIfPending();
    actions.returnFocus();
  }

  const commitTags = () => {
    if (!id) return;
    const parts = splitTagText(tagInput.value);
    tagInput.value = "";
    tagging.addClipTags(id, parts);
    renderSuggestions();
  };
  tagInput.addEventListener("input", () => {
    if (tagInput.value.includes(",")) {
      const parts = splitTagText(tagInput.value);
      const rest = parts.pop() ?? "";
      if (id) tagging.addClipTags(id, parts);
      tagInput.value = rest;
    }
    renderSuggestions();
  });
  tagInput.addEventListener("keydown", (e) => {
    if (e.key === "Enter" && !e.isComposing) {
      e.preventDefault();
      if (tagInput.value.trim()) commitTags();
      else finishEditing();
    } else if (e.key === "Escape") {
      e.preventDefault();
      tagInput.value = "";
      finishEditing();
    }
  });
  tagInput.addEventListener("blur", () => {
    if (tagInput.value.trim()) commitTags();
  });
  must.addEventListener("change", () => id && tagging.updateClip(id, { mustUse: must.checked }));
  audio.addEventListener("change", () => id && tagging.updateClip(id, { keepAudio: audio.checked }));

  function renderSuggestions() {
    const list = suggestTags(allTags, currentTags, tagInput.value);
    const nodes = list.map((t) => {
      const b = button(`+ ${t}`, "chip chip-add", () => {
        if (id) tagging.addClipTags(id, [t]);
        tagInput.focus();
      }, `Add tag ${t}`);
      return b;
    });
    suggestions.replaceChildren(...nodes);
    suggestions.hidden = nodes.length === 0;
  }

  function renderEditor(s: AppState, clip: Clip | null, video: Video | null) {
    editorEmpty.hidden = clip !== null;
    body.hidden = clip === null;
    if (!clip || !video) {
      id = null;
      return;
    }
    if (clip.id !== id) {
      id = clip.id;
      desc.value = clip.description;
      tagInput.value = "";
    } else if (document.activeElement !== desc && desc.value !== clip.description) {
      desc.value = clip.description;
    }
    suggestBar.hidden = !isSuggested(clip);
    setText(range, `${formatTime(clip.start)} to ${formatTime(clip.end)}, ${seconds(clip.end - clip.start)}`);
    desc.setAttribute("aria-invalid", String(!isSuggested(clip) && needsDescription(clip)));
    must.checked = clip.mustUse;
    audio.checked = clip.keepAudio;
    audioLabel.hidden = !video.hasAudio;
    noAudio.hidden = video.hasAudio;
    allTags = collectTags(s.project?.clips ?? []);
    currentTags = clip.tags;
    tagList.replaceChildren(
      ...clip.tags.map((t) => {
        const li = h("li", "chip");
        li.append(
          h("span", "", t),
          button("×", "chip-x", () => id && tagging.removeClipTag(id, t), `Remove tag ${t}`),
        );
        return li;
      }),
    );
    tagList.hidden = clip.tags.length === 0;
    renderSuggestions();
    const here = clip.videoId === s.currentId;
    play.disabled = !here;
    setIn.disabled = !here;
    setOut.disabled = !here;
  }

  // ---- list ----
  const listHead = h("div", "list-head");
  const listTitle = h("h2", "section-title");
  const acceptAllBtn = button("", "btn btn-small", tagging.acceptAll);
  listHead.append(listTitle, acceptAllBtn);
  const empty = h("p", "hint", "No clips yet.");
  const list = h("div", "clip-list");
  let listSig = "";

  function renderList(s: AppState) {
    const all = s.project?.clips ?? [];
    const clips = all.filter((c) => c.videoId === s.currentId).sort((a, b) => a.start - b.start);
    const others = all.length - clips.length;
    setText(listTitle, `Clips in this video (${clips.length})`);
    listTitle.title = others > 0 ? `${all.length} in the project` : "";
    const pending = clips.filter(isSuggested).length;
    acceptAllBtn.hidden = pending === 0;
    setText(acceptAllBtn, `Accept all (${pending})`);
    empty.hidden = clips.length > 0;
    setText(empty, s.currentId ? "No clips in this video yet." : "Select a video to see its clips.");
    const sig = JSON.stringify([clips, s.selectedClipId]);
    if (sig === listSig) return;
    listSig = sig;
    const focused = document.activeElement instanceof HTMLElement ? document.activeElement.dataset.clipId : undefined;
    list.replaceChildren(...clips.map((c) => clipRow(c, c.id === s.selectedClipId)));
    if (focused) list.querySelector<HTMLElement>(`[data-clip-id="${focused}"]`)?.focus({ preventScroll: true });
  }

  function clipRow(c: Clip, selected: boolean): HTMLElement {
    const item = h("div", isSuggested(c) ? "clip-item suggested" : "clip-item");
    const row = h("button", "clip-row");
    row.type = "button";
    row.dataset.clipId = c.id;
    if (selected) row.setAttribute("aria-current", "true");
    row.addEventListener("click", () => tagging.selectClip(c.id));
    const suggested = isSuggested(c);
    const missing = needsDescription(c);
    const label = missing ? (suggested ? "No description" : "Needs a description") : c.description;
    const text = h("span", missing && !suggested ? "clip-desc needs" : "clip-desc", label);
    const meta = h("span", "clip-meta", `${formatTime(c.start)} to ${formatTime(c.end)}  ${seconds(c.end - c.start)}`);
    row.append(text, meta);
    const badges = h("span", "clip-badges");
    if (suggested) badges.append(h("span", "badge badge-suggest", "Suggestion"));
    if (c.mustUse) badges.append(h("span", "badge badge-must", "Must use"));
    if (c.keepAudio) badges.append(h("span", "badge", "Audio"));
    for (const t of c.tags) badges.append(h("span", "badge badge-tag", t));
    if (badges.childElementCount > 0) row.append(badges);
    item.append(row);
    if (suggested) {
      const acts = h("div", "clip-actions");
      const acc = button("Accept", "btn btn-small", () => tagging.acceptClip(c.id), "Accept this suggestion");
      const rej = button("Reject", "btn btn-small", () => tagging.deleteClip(c.id), "Reject this suggestion");
      acts.append(acc, rej);
      item.append(acts);
    }
    return item;
  }

  el.append(undoBar, listHead, empty, list);

  /** Scrolls only the list's pane: scrollIntoView would also move the column. */
  function showInList(row: Element) {
    const pane = el.closest(".rc-scroll");
    if (!pane) return;
    const r = row.getBoundingClientRect();
    const l = pane.getBoundingClientRect();
    const top = l.top + listHead.getBoundingClientRect().height; // keep the row clear of the list heading
    if (r.top < top) pane.scrollTop -= top - r.top;
    else if (r.bottom > l.bottom) pane.scrollTop += r.bottom - l.bottom;
  }

  let lastSelected: string | null = null;
  function render(s: AppState) {
    undoBar.hidden = s.undo === null;
    const clips = s.project?.clips ?? [];
    const clip = clips.find((c) => c.id === s.selectedClipId) ?? null;
    const video = clip ? (s.project?.videos.find((v) => v.id === clip.videoId) ?? null) : null;
    renderEditor(s, clip, video);
    renderList(s);
    if (s.selectedClipId !== lastSelected) {
      lastSelected = s.selectedClipId;
      const row = list.querySelector('[aria-current="true"]')?.closest(".clip-item");
      if (row) showInList(row);
    }
  }

  return {
    listEl: el,
    editorEl: editor,
    render,
    focusDescription: () => {
      if (!body.hidden) desc.focus();
    },
  };
}
