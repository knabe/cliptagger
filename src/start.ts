import { errorMessage } from "./core/errors.ts";
import { button, h } from "./dom.ts";
import { newProject, openExisting } from "./session.ts";

export function createStartScreen(): HTMLElement {
  const el = h("main", "start");
  const card = h("div", "start-card");
  card.append(
    h("h1", "start-title", "ClipTagger"),
    h("p", "start-lead", "Gather your videos in a project, scrub through them, and mark the clips worth keeping."),
  );

  const error = h("p", "inline-error");
  error.setAttribute("role", "alert");
  error.hidden = true;

  // New project
  const form = h("form", "start-section");
  form.noValidate = true;
  const nameId = "project-name-input";
  const label = h("label", "field-label", "New project name");
  label.htmlFor = nameId;
  const name = h("input", "field");
  name.id = nameId;
  name.type = "text";
  name.autocomplete = "off";
  name.spellcheck = false;
  name.placeholder = "e.g. Lisbon trip";
  const hint = h("p", "hint", "You will pick the folder to create it in next.");
  const create = h("button", "btn btn-primary", "Choose folder and create…");
  create.type = "submit";
  form.append(label, name, hint, create);

  // Open project
  const openSection = h("div", "start-section");
  const openBtn = button("Open project folder…", "btn", () => void run(() => openExisting()));
  openSection.append(h("h2", "section-title", "Existing project"), h("p", "hint", "Pick a folder that contains project.json."), openBtn);

  let busy = false;
  function setBusy(b: boolean) {
    busy = b;
    create.disabled = b;
    openBtn.disabled = b;
    name.disabled = b;
  }
  function showError(msg: string | null) {
    error.hidden = msg === null;
    error.textContent = msg ?? "";
  }
  async function run(fn: () => Promise<boolean>) {
    if (busy) return;
    showError(null);
    setBusy(true);
    try {
      await fn();
    } catch (e) {
      showError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  }

  form.addEventListener("submit", (e) => {
    e.preventDefault();
    const value = name.value.trim();
    if (!value) {
      showError("Enter a project name first.");
      name.focus();
      return;
    }
    if (/[\\/]/.test(value)) {
      showError("The name cannot contain / or \\ because it becomes a folder name.");
      name.focus();
      return;
    }
    void run(() => newProject(value));
  });

  const newSection = h("div", "start-section");
  newSection.append(h("h2", "section-title", "New project"), form);
  const cols = h("div", "start-cols");
  cols.append(newSection, openSection);
  card.append(cols, error);
  el.append(card);
  return el;
}
