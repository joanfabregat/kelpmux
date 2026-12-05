import { test } from "node:test";
import assert from "node:assert/strict";
import { reconnectingText } from "../src/transport-notice.ts";

test("the reconnecting notice shows the cut and the keys waiting", () => {
  assert.equal(reconnectingText(null), null);
  assert.equal(reconnectingText({ reconnecting: false, typed: 0 }), null);
  assert.deepEqual(reconnectingText({ reconnecting: true, typed: 0 }), {
    title: "Reconnecting…",
    detail: undefined,
  });
  assert.deepEqual(reconnectingText({ reconnecting: true, typed: 1 }), {
    title: "Reconnecting…",
    detail: "1 keystroke waiting to be sent",
  });
  // Resumed, until the relay has the keys typed during the cut.
  assert.deepEqual(reconnectingText({ reconnecting: false, typed: 3 }), {
    title: "Sending…",
    detail: "3 keystrokes waiting to be sent",
  });
});
