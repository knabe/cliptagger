import { previewUrl } from "./api.ts";
import { h } from "./dom.ts";
import { installKeys } from "./keys.ts";
import { Player } from "./player.ts";
import { addVideos, closeProject } from "./session.ts";
import { createRightColumn } from "./rightcolumn.ts";
import { createSidebar } from "./sidebar.ts";
import * as exporter from "./exporter.ts";
import * as tagging from "./tagging.ts";
import { getState, setState, subscribe, type AppState } from "./state.ts";
import { createTimeline } from "./timeline.ts";
import { createTransport } from "./transport.ts";

/** Playhead position per video, kept for the session. */
const positions = new Map<string, number>();

export function createWorkspace(): HTMLElement {
  const root = h("div", "workspace");
  const player = new Player();

  const sidebar = createSidebar({
    select: (id) => setState({ currentId: id }),
    add: () => void addVideos(),
    close: () => {
      player.pause();
      void closeProject();
    },
    remove: (id) => {
      positions.delete(id);
      void tagging.removeVideo(id);
    },
    dismissNotice: () => setState({ notice: null }),
  });

  const stepVideo = (delta: number) => {
    const s = getState();
    const vids = s.project?.videos ?? [];
    if (vids.length === 0) return;
    const i = vids.findIndex((v) => v.id === s.currentId);
    const next = vids[Math.min(vids.length - 1, Math.max(0, (i < 0 ? 0 : i + delta)))];
    if (next && next.id !== s.currentId) setState({ currentId: next.id });
  };

  // Space, K and the Play button: inside the selected clip, play just that clip.
  const playOrPause = () => {
    if (player.info().playing || !tagging.playSelectedAtPlayhead()) player.toggle();
  };

  tagging.setHost({
    time: () => player.time(),
    seek: (t) => {
      player.pause();
      player.seekTo(t);
    },
    remember: (videoId, t) => positions.set(videoId, t),
    playRange: (a, b, loop, from) => player.playRange(a, b, loop, from),
    setLoop: (on) => player.setLoop(on),
  });

  const returnFocus = () => {
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
    player.el.focus({ preventScroll: true });
  };
  player.el.tabIndex = -1;

  const right = createRightColumn({
    returnFocus,
    start: () => void exporter.startExport(),
    cancel: exporter.cancelExport,
    reveal: () => void exporter.reveal(),
    dismiss: exporter.dismissExport,
    showClip: (id) => {
      tagging.selectClip(id);
      right.focusDescription();
    },
  });

  const addClip = (): boolean => {
    const id = tagging.addClipFromMarks();
    if (!id) return false;
    player.pause(); // hold the frame while the description is typed
    right.focusDescription();
    return true;
  };

  const timeline = createTimeline(player, {
    select: (id) => tagging.selectClip(id, false),
    moveEdge: (id, edge, t) => tagging.moveEdge(id, edge, t),
  });
  const transport = createTransport(player, {
    prevVideo: () => stepVideo(-1),
    nextVideo: () => stepVideo(1),
    markIn: tagging.markIn,
    markOut: tagging.markOut,
    addClip: () => void addClip(),
    playOrPause,
  });

  // Main column.
  const main = h("section", "main");
  main.setAttribute("aria-label", "Player");
  const controls = h("div", "controls");
  controls.append(timeline.el, transport.el);
  main.append(player.el, controls);

  const dropOverlay = h("div", "drop-overlay");
  dropOverlay.hidden = true;
  dropOverlay.append(h("p", "drop-text", "Drop videos to add them to this project"));

  root.append(sidebar.el, main, right.el, dropOverlay);

  let loadedId: string | null = null;
  let loadedPath: string | null = null;

  function sync(s: AppState) {
    // A selected clip only makes sense while its own video is shown.
    if (s.selectedClipId) {
      const c = s.project?.clips.find((x) => x.id === s.selectedClipId);
      if (!c || c.videoId !== s.currentId) {
        tagging.selectClip(null);
        return;
      }
    }
    sidebar.render(s);
    right.render(s);
    timeline.render(s);
    transport.setMarks((s.currentId && s.marks[s.currentId]) || { in: null, out: null }, loadedId !== null && player.hasMedia());
    dropOverlay.hidden = !s.dragging;

    const video = s.project?.videos.find((v) => v.id === s.currentId) ?? null;
    const st = video ? s.statuses[video.id] : undefined;
    const path = st?.state === "ready" ? st.previewPath : null;
    const id = video?.id ?? null;

    if (id !== loadedId || path !== loadedPath) {
      if (loadedId && player.hasMedia()) positions.set(loadedId, player.time());
      loadedId = id;
      loadedPath = path;
      player.load(
        video && path
          ? {
              url: previewUrl(path),
              startAt: positions.get(video.id) ?? 0,
              fps: video.fps,
              duration: video.duration,
            }
          : null,
      );
    }

    let msg: string | null = null;
    if (!s.project || s.project.videos.length === 0) {
      msg = "Add videos to start. Use Add videos in the sidebar, or drop files onto this window.";
    } else if (!video) {
      msg = "Select a video from the list.";
    } else if (!st || st.state === "queued") {
      msg = "This preview is queued. It will appear here when it has been built.";
    } else if (st.state === "building") {
      msg = `Building preview, ${Math.round(st.progress * 100)}%`;
    } else if (st.state === "missing") {
      msg = "The source file is missing, so no preview can be built. Move it back to its original location and reopen the project.";
    } else if (st.state === "error") {
      msg = `The preview could not be built: ${st.message}`;
    }
    player.setMessage(msg);
  }

  player.onUpdate(() => {
    timeline.update();
    transport.update();
    const st = getState();
    transport.setMarks((st.currentId && st.marks[st.currentId]) || { in: null, out: null }, player.hasMedia());
    if (loadedId && player.hasMedia()) positions.set(loadedId, player.time());
  });

  subscribe(sync);
  sync(getState());

  installKeys({
    toggle: playOrPause,
    forward: () => player.playForward(),
    reverse: () => player.playReverse(),
    stepFrames: (n) => player.stepFrames(n),
    stepSeconds: (n) => player.step(n),
    home: () => player.home(),
    end: () => player.end(),
    prevVideo: () => stepVideo(-1),
    nextVideo: () => stepVideo(1),
    markIn: tagging.markIn,
    markOut: tagging.markOut,
    clearMarks: tagging.clearMarks,
    addClip,
    undo: tagging.undoDelete,
    toggleHelp: right.toggleHelp,
    accept: () => tagging.reviewSelected(true),
    reject: () => tagging.reviewSelected(false),
  });

  return root;
}
