/** In/out marks for one video. Pure, no DOM or Tauri. */
export interface Marks {
  in: number | null;
  out: number | null;
}

export const EMPTY_MARKS: Marks = { in: null, out: null };

/**
 * Setting a mark that would make the range shorter than `minLen` (or reversed)
 * drops the other, older mark instead of keeping an invalid range.
 */
export function setIn(m: Marks, t: number, minLen: number): Marks {
  const out = m.out !== null && m.out - t < minLen ? null : m.out;
  return { in: t, out };
}

export function setOut(m: Marks, t: number, minLen: number): Marks {
  const inn = m.in !== null && t - m.in < minLen ? null : m.in;
  return { in: inn, out: t };
}

export function isComplete(m: Marks): m is { in: number; out: number } {
  return m.in !== null && m.out !== null;
}

/** The clip range for a complete mark pair, kept inside the video; null if impossible. */
export function marksToRange(
  m: Marks,
  duration: number,
  minLen: number,
): { start: number; end: number } | null {
  if (!isComplete(m) || !(duration >= minLen)) return null;
  const start = Math.min(Math.max(0, m.in), duration - minLen);
  const end = Math.min(duration, Math.max(m.out, start + minLen));
  return end - start >= minLen - 1e-9 ? { start, end } : null;
}
