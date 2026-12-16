/** Seconds to "m:ss.mmm", or "h:mm:ss.mmm" from one hour up. Pure, no DOM. */
export function formatTime(seconds: number): string {
  const safe = Number.isFinite(seconds) && seconds > 0 ? seconds : 0;
  const total = Math.round(safe * 1000);
  const ms = total % 1000;
  const whole = Math.floor(total / 1000);
  const s = whole % 60;
  const m = Math.floor(whole / 60) % 60;
  const h = Math.floor(whole / 3600);
  const pad = (n: number, w: number) => String(n).padStart(w, "0");
  return h > 0
    ? `${h}:${pad(m, 2)}:${pad(s, 2)}.${pad(ms, 3)}`
    : `${m}:${pad(s, 2)}.${pad(ms, 3)}`;
}

export function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}
