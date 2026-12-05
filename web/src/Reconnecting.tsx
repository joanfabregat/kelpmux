// Non-blocking: terminals stay readable and keys can still be typed while
// the relay connection is being resumed (transport-notice.ts).
import type { TransportNotice } from "@kelpcore/web/connection.ts";
import { reconnectingText } from "./transport-notice";

export function Reconnecting({ notice }: { notice: TransportNotice | null }) {
  const text = reconnectingText(notice);
  if (!text) return null;
  return (
    <div className="reconnecting" role="status" aria-live="polite">
      <span className="reconnecting-dot" aria-hidden="true" />
      <span className="reconnecting-title">{text.title}</span>
      {text.detail && <span className="reconnecting-typed">{text.detail}</span>}
    </div>
  );
}
