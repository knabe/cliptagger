import { formatTime } from "./core/time.ts";
import type { Marks } from "./core/marks.ts";
import { button, h, setText } from "./dom.ts";
import type { Player } from "./player.ts";

export interface TransportActions {
  prevVideo(): void;
  nextVideo(): void;
  markIn(): void;
  markOut(): void;
  addClip(): void;
  playOrPause(): void;
}

export function createTransport(
  player: Player,
  actions: TransportActions,
): { el: HTMLElement; update: () => void; setMarks: (m: Marks, hasVideo: boolean) => void } {
  const el = h("div", "transport");
  el.setAttribute("role", "group");
  el.setAttribute("aria-label", "Transport");

  const prev = button("Prev", "btn", actions.prevVideo, "Previous video");
  prev.title = "Previous video (Up)";
  const back = button("-1 frame", "btn", () => player.stepFrames(-1), "Back one frame");
  back.title = "Back one frame (Left)";
  const play = button("Play", "btn btn-primary play", actions.playOrPause);
  play.title = "Play or pause (Space)";
  const fwd = button("+1 frame", "btn", () => player.stepFrames(1), "Forward one frame");
  fwd.title = "Forward one frame (Right)";
  const next = button("Next", "btn", actions.nextVideo, "Next video");
  next.title = "Next video (Down)";

  const controls = h("div", "transport-buttons");
  controls.append(prev, back, play, fwd, next);

  const markIn = button("In", "btn", actions.markIn, "Mark in point at playhead");
  markIn.title = "Mark in at the playhead (I)";
  const markOut = button("Out", "btn", actions.markOut, "Mark out point at playhead");
  markOut.title = "Mark out at the playhead (O)";
  const addClip = button("Add clip", "btn btn-primary", actions.addClip, "Add clip from marks");
  addClip.title = "Create a clip from the in and out marks (Enter)";
  const marking = h("div", "transport-buttons");
  marking.setAttribute("role", "group");
  marking.setAttribute("aria-label", "Clip marks");
  marking.append(markIn, markOut, addClip);

  const rate = h("span", "rate");
  const readout = h("output", "readout");
  readout.setAttribute("aria-label", "Current time and duration");
  const cur = h("span", "readout-current");
  const dur = h("span", "readout-duration");
  readout.append(cur, h("span", "readout-sep", " / "), dur);

  el.append(controls, marking, rate, readout);

  const update = () => {
    const i = player.info();
    const disabled = !i.hasMedia;
    for (const b of [back, play, fwd]) b.disabled = disabled;
    setText(play, i.playing ? "Pause" : "Play");
    play.setAttribute("aria-label", i.playing ? "Pause" : "Play");
    setText(rate, i.rate !== 0 && Math.abs(i.rate) !== 1 || i.rate < 0 ? `${i.rate}x` : "");
    setText(cur, formatTime(i.time));
    setText(dur, formatTime(i.duration));
  };
  update();
  const setMarks = (m: Marks, hasVideo: boolean) => {
    markIn.disabled = !hasVideo;
    markOut.disabled = !hasVideo;
    markIn.setAttribute("aria-pressed", String(m.in !== null));
    markOut.setAttribute("aria-pressed", String(m.out !== null));
    addClip.disabled = !(hasVideo && m.in !== null && m.out !== null);
  };
  setMarks({ in: null, out: null }, false);
  return { el, update, setMarks };
}
