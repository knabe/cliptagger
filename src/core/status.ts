import type { VideoStatus } from "../api.ts";

function rank(s: VideoStatus): number {
  switch (s.state) {
    case "queued":
      return 0;
    case "building":
      return 1;
    default:
      return 2; // ready, missing, error are terminal
  }
}

/**
 * Merge an event that arrived while a create/open invoke was still pending
 * with the snapshot returned by that invoke. Either may be the newer one, so
 * never let progress go backwards: terminal beats building beats queued, and
 * building progress only increases. Ties go to the event.
 */
export function mergeStatus(
  snapshot: VideoStatus | undefined,
  event: VideoStatus,
): VideoStatus {
  if (!snapshot) return event;
  const a = rank(snapshot);
  const b = rank(event);
  if (b > a) return event;
  if (b < a) return snapshot;
  if (snapshot.state === "building" && event.state === "building") {
    return event.progress >= snapshot.progress ? event : snapshot;
  }
  return event;
}
