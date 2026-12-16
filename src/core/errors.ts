/** Turn whatever invoke() or a plugin rejected with into readable text. */
export function errorMessage(e: unknown): string {
  if (typeof e === "string") return e.trim() || "Unknown error";
  if (e instanceof Error) return e.message || "Unknown error";
  if (e && typeof e === "object") {
    const m = (e as { message?: unknown }).message;
    if (typeof m === "string" && m) return m;
    try {
      return JSON.stringify(e);
    } catch {
      /* fall through */
    }
  }
  return "Unknown error";
}
