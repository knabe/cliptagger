import { initPreviews } from "./api.ts";
import { errorMessage } from "./core/errors.ts";
import { h } from "./dom.ts";
import { initSession } from "./session.ts";
import { createStartScreen } from "./start.ts";
import { getState, subscribe } from "./state.ts";
import { createWorkspace } from "./workspace.ts";

async function boot() {
  const root = document.getElementById("app");
  if (!root) return;
  try {
    // Subscribe to video-status (and drops) before anything can create/open a project.
    await initSession();
    await initPreviews();
  } catch (e) {
    const p = h("p", "inline-error", `Could not connect to the app backend: ${errorMessage(e)}`);
    p.setAttribute("role", "alert");
    root.replaceChildren(p);
    return;
  }

  const start = createStartScreen();
  const workspace = createWorkspace();
  let shown: "start" | "workspace" | null = null;
  const show = () => {
    const screen = getState().screen;
    if (screen === shown) return;
    shown = screen;
    root.replaceChildren(screen === "start" ? start : workspace);
  };
  subscribe(show);
  show();
}

void boot();
