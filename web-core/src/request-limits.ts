// Size limits for bridge requests sent over the SSH channel. They mirror the
// `kelpmux web-bridge` limit: every request is capped at 640 KiB of JSON,
// and the SSH input queue holds at most 2 MiB, except `file_write`
// (KelpServer `files`), which carries up to 2 MiB of file content that JSON
// escaping can grow to six times its size (\u00XX), plus a small envelope.
// The bridge itself accepts records up to the stream's 16 MiB.

export const requestLimit = 655360;
export const inputQueueLimit = 2 * 1024 * 1024;
/** Largest file content, in bytes, a browser saves with one `file_write`. */
export const fileContentLimit = 2 * 1024 * 1024;
/** Largest `file_write` request, in bytes of JSON. */
export const fileWriteLimit = 6 * fileContentLimit + 64 * 1024;

/** Room beyond the input queue cap for the client core's own requests. */
export const controlQueueRoom = 64 * 1024;

const isFileWrite = (message: any) => message?.Stream?.type === "file_write";
// The requests the WASM client core sends back (KelpServer `update-delta`,
// `screen-edits` and `update-acks`): a few dozen bytes each, at most one
// acknowledgement per update received.
const controlTypes = new Set([
  "update_ack",
  "update_delta",
  "screen_edits",
  "update_acks",
]);
const isControl = (message: any) => controlTypes.has(message?.Stream?.type);

/** Largest JSON payload allowed for this message. */
export function payloadLimit(message: unknown): number {
  return isFileWrite(message) ? fileWriteLimit : requestLimit;
}

/** Largest SSH input queue (in bytes, including this frame) allowed when
 * queuing this message. A file write may queue on top of a full ordinary
 * input queue, and the client core's control requests on top of a full one
 * too, so an upload filling the queue never makes acknowledging an update
 * fail; every other message keeps the 2 MiB cap. */
export function queueLimit(message: unknown): number {
  if (isFileWrite(message)) return inputQueueLimit + fileWriteLimit + 4;
  if (isControl(message)) return inputQueueLimit + controlQueueRoom;
  return inputQueueLimit;
}
