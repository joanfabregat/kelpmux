// The notice every KelpMux window shows while the shared relay connection
// is down and the SSH session waits in memory for it (#156); see
// Reconnecting.tsx. Keys typed during the cut are counted until the relay
// has them.
import type { TransportNotice } from "@kelpcore/web/connection.ts";

/** The notice's text, or null when there is nothing to show. */
export function reconnectingText(
  notice: TransportNotice | null,
): { title: string; detail?: string } | null {
  if (!notice || (!notice.reconnecting && !notice.typed)) return null;
  const keys =
    notice.typed === 1 ? "1 keystroke" : `${notice.typed} keystrokes`;
  return {
    title: notice.reconnecting ? "Reconnecting…" : "Sending…",
    detail: notice.typed ? `${keys} waiting to be sent` : undefined,
  };
}
