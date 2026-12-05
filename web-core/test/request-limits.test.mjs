import { test } from "node:test";
import assert from "node:assert/strict";
import {
  controlQueueRoom,
  inputQueueLimit,
  payloadLimit,
  queueLimit,
  requestLimit,
} from "../src/request-limits.ts";

test("the client core's requests may queue past a full input queue, by a bounded room", () => {
  for (const type of [
    "update_ack",
    "update_delta",
    "screen_edits",
    "update_acks",
  ]) {
    const control = { Stream: { type, update: 1, enabled: true } };
    assert.equal(queueLimit(control), inputQueueLimit + controlQueueRoom);
    assert.equal(payloadLimit(control), requestLimit);
  }
  assert.ok(controlQueueRoom <= 64 * 1024);
  // Nothing else gets the room, whatever it is called.
  assert.equal(queueLimit({ Stream: { type: "input", pane: 1 } }), inputQueueLimit);
  assert.equal(queueLimit({ Web: { id: 1, method: "update_ack" } }), inputQueueLimit);
  assert.equal(queueLimit(undefined), inputQueueLimit);
});
