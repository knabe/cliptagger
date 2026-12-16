import type { Video, VideoStatus } from "./api.ts";
import { formatTime } from "./core/time.ts";
import { button, h, setText } from "./dom.ts";
import type { AppState } from "./state.ts";

export interface SidebarActions {
  select(id: string): void;
  add(): void;
  close(): void;
  remove(id: string): void;
  dismissNotice(): void;
}

interface Row {
  li: HTMLLIElement;
  btn: HTMLButtonElement;
  remove: HTMLButtonElement;
  name: HTMLElement;
  meta: HTMLElement;
  hdr: HTMLElement;
  vfr: HTMLElement;
  status: HTMLElement;
  bar: HTMLElement;
  fill: HTMLElement;
}

function statusText(s: VideoStatus | undefined): { text: string; cls: string } {
  if (!s || s.state === "queued") return { text: "Queued", cls: "queued" };
  switch (s.state) {
    case "building":
      return { text: `Building ${Math.round(s.progress * 100)}%`, cls: "building" };
    case "ready":
      return { text: "Ready", cls: "ready" };
    case "missing":
      return { text: "Missing", cls: "missing" };
    case "error":
      return { text: `Error: ${s.message}`, cls: "error" };
  }
}

export function createSidebar(actions: SidebarActions): {
  el: HTMLElement;
  render: (s: AppState) => void;
} {
  const el = h("aside", "sidebar");
  el.setAttribute("aria-label", "Project videos");

  const head = h("div", "sidebar-head");
  const title = h("h1", "project-name");
  const closeBtn = button("Close", "btn btn-small", actions.close, "Close project");
  head.append(title, closeBtn);

  const addBtn = button("Add videos", "btn btn-primary add", actions.add);
  addBtn.title = "Choose video files, or drop them onto the window";

  const notice = h("div", "banner banner-error");
  notice.setAttribute("role", "alert");
  notice.hidden = true;
  const noticeText = h("p", "banner-text");
  const noticeClose = button("Dismiss", "btn btn-small", actions.dismissNotice, "Dismiss message");
  notice.append(noticeText, noticeClose);

  const issues = h("ul", "issues");
  issues.hidden = true;
  const issueSig = { v: "" };

  const empty = h(
    "p",
    "empty",
    "No videos yet. Click Add videos, or drop video files onto this window.",
  );
  const list = h("ul", "video-list");
  const rows = new Map<string, Row>();

  el.append(head, addBtn, notice, issues, empty, list);

  function makeRow(id: string): Row {
    const li = h("li", "video-item");
    const btn = h("button", "video-row");
    btn.type = "button";
    btn.addEventListener("click", () => actions.select(id));
    const name = h("span", "v-name");
    const meta = h("span", "v-meta");
    const badges = h("span", "v-badges");
    const hdr = h("span", "badge", "HDR");
    hdr.title = "HDR source (preview is tone-mapped to SDR)";
    const vfr = h("span", "badge", "VFR");
    vfr.title = "Variable frame rate";
    badges.append(hdr, vfr);
    const status = h("span", "v-status");
    const bar = h("span", "bar");
    const fill = h("span", "bar-fill");
    bar.append(fill);
    btn.append(name, meta, badges, status, bar);
    const remove = button("×", "video-remove", () => actions.remove(id));
    li.append(btn, remove);
    return { li, btn, remove, name, meta, hdr, vfr, status, bar, fill };
  }

  function updateRow(r: Row, v: Video, st: VideoStatus | undefined, current: boolean) {
    setText(r.name, v.fileName);
    r.remove.setAttribute("aria-label", `Remove ${v.fileName} from the project`);
    r.remove.title = "Remove from project (the original file is not touched)";
    r.name.title = v.fileName;
    setText(r.meta, `${formatTime(v.duration)}  ${v.width}×${v.height}`);
    r.hdr.hidden = !v.hdr;
    r.vfr.hidden = !v.variableFrameRate;
    r.vfr.textContent = "Variable rate";
    const s = statusText(st);
    setText(r.status, s.text);
    r.status.title = s.text;
    r.status.className = `v-status status-${s.cls}`;
    const building = st?.state === "building";
    r.bar.hidden = !building;
    if (st?.state === "building") r.fill.style.width = `${Math.round(st.progress * 100)}%`;
    if (current) r.btn.setAttribute("aria-current", "true");
    else r.btn.removeAttribute("aria-current");
  }

  function render(s: AppState) {
    setText(title, s.project?.name ?? "");
    title.title = s.dir ?? "";
    addBtn.disabled = s.importing;
    setText(addBtn, s.importing ? "Importing…" : "Add videos");

    notice.hidden = s.notice === null;
    if (s.notice !== null) setText(noticeText, s.notice);

    const sig = JSON.stringify(s.importIssues);
    if (sig !== issueSig.v) {
      issueSig.v = sig;
      issues.replaceChildren();
      for (const f of s.importIssues) {
        const li = h("li", "issue");
        const file = f.path.split(/[\\/]/).pop() || f.path;
        li.append(h("strong", "", file), h("span", "", `: ${f.message}`));
        li.title = f.path;
        issues.append(li);
      }
      issues.hidden = s.importIssues.length === 0;
    }

    const videos = s.project?.videos ?? [];
    empty.hidden = videos.length > 0;
    const seen = new Set<string>();
    videos.forEach((v, i) => {
      seen.add(v.id);
      let r = rows.get(v.id);
      if (!r) {
        r = makeRow(v.id);
        rows.set(v.id, r);
      }
      updateRow(r, v, s.statuses[v.id], v.id === s.currentId);
      if (list.children[i] !== r.li) list.insertBefore(r.li, list.children[i] ?? null);
    });
    for (const [id, r] of rows) {
      if (!seen.has(id)) {
        r.li.remove();
        rows.delete(id);
      }
    }
  }

  return { el, render };
}
