import { isMac } from "./platform.ts";
import { getState } from "./state.ts";

export interface KeyActions {
  toggle(): void;
  forward(): void;
  reverse(): void;
  stepFrames(n: number): void;
  stepSeconds(s: number): void;
  home(): void;
  end(): void;
  prevVideo(): void;
  nextVideo(): void;
  markIn(): void;
  markOut(): void;
  clearMarks(): void;
  /** Enter: returns true if it did something. */
  addClip(): boolean;
  undo(): void;
  toggleHelp(): void;
  accept(): void;
  reject(): void;
}

function isTyping(t: EventTarget | null): boolean {
  if (!(t instanceof HTMLElement)) return false;
  if (t.isContentEditable) return true;
  if (t instanceof HTMLTextAreaElement || t instanceof HTMLSelectElement) return true;
  if (t instanceof HTMLInputElement) {
    // Range, checkbox etc. do not take typed text; everything else does.
    return !["button", "checkbox", "radio", "range", "submit", "reset"].includes(t.type);
  }
  return false;
}

const isButton = (t: EventTarget | null) => t instanceof HTMLButtonElement;
const isCheckbox = (t: EventTarget | null) => t instanceof HTMLInputElement && t.type === "checkbox";

export function installKeys(a: KeyActions): void {
  const active = (e: KeyboardEvent) =>
    getState().screen === "workspace" && !isTyping(e.target) && !e.metaKey && !e.ctrlKey && !e.altKey;

  window.addEventListener("keydown", (e) => {
    // Cmd+Z (Ctrl+Z on Linux) restores the last deleted clip (never while typing, where it undoes text).
    const [mod, other] = isMac ? [e.metaKey, e.ctrlKey] : [e.ctrlKey, e.metaKey];
    if (mod && !other && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "z") {
      if (getState().screen === "workspace" && !isTyping(e.target) && getState().undo) {
        a.undo();
        e.preventDefault();
      }
      return;
    }
    if (!active(e)) return;
    const key = e.key.length === 1 ? e.key.toLowerCase() : e.key;
    let handled = true;
    switch (key) {
      case " ":
        if (isCheckbox(e.target)) return; // Space belongs to the checkbox
        if (!e.repeat) a.toggle();
        break;
      case "l":
        if (!e.repeat) a.forward();
        break;
      case "j":
        if (!e.repeat) a.reverse();
        break;
      case "k":
        if (!e.repeat) a.toggle();
        break;
      case "ArrowLeft":
        if (e.shiftKey) a.stepSeconds(-1);
        else a.stepFrames(-1);
        break;
      case "ArrowRight":
        if (e.shiftKey) a.stepSeconds(1);
        else a.stepFrames(1);
        break;
      case "Home":
        a.home();
        break;
      case "End":
        a.end();
        break;
      case "ArrowUp":
        if (!e.repeat) a.prevVideo();
        break;
      case "ArrowDown":
        if (!e.repeat) a.nextVideo();
        break;
      case "i":
        if (!e.repeat) a.markIn();
        break;
      case "o":
        if (!e.repeat) a.markOut();
        break;
      case "Escape":
        a.clearMarks();
        break;
      case "Enter":
        // On a focused button or checkbox, Enter belongs to that control.
        if (isButton(e.target) || isCheckbox(e.target) || e.repeat) return;
        handled = a.addClip();
        break;
      case "a":
        if (!e.repeat) a.accept();
        break;
      case "x":
        if (!e.repeat) a.reject();
        break;
      case "?":
        a.toggleHelp();
        break;
      default:
        handled = false;
    }
    // preventDefault on keydown stops a focused button from also "clicking" on Space.
    if (handled) e.preventDefault();
  });

  // Some engines fire the button click on Space keyup; suppress that too.
  window.addEventListener("keyup", (e) => {
    if (e.key === " " && isButton(e.target) && active(e)) e.preventDefault();
  });
}
