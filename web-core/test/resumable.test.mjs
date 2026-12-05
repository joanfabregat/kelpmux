import { test } from "node:test";
import assert from "node:assert/strict";
import {
  CHUNK,
  END_CLOSED,
  END_PROTOCOL,
  END_REFUSED,
  Inbound,
  Outbound,
  RELAY_VERSION,
  ResumableStream,
  decodeFrame,
  encodeFrame,
} from "../src/resumable.ts";

const hex = (bytes) => Buffer.from(bytes).toString("hex");
const text = (bytes) => new TextDecoder().decode(Uint8Array.from(bytes));
const bytes = (value) => new TextEncoder().encode(value);
const token = (n) => new Uint8Array(32).fill(n);

test("frames match the relay's vectors (src/native/web_relay/resume.rs)", () => {
  const vectors = [
    [{ kind: "hello", version: 1 }, "0101"],
    [
      {
        kind: "resume",
        version: 1,
        token: token(0x11),
        received: 0x0010203040506070,
      },
      "0201" + "11".repeat(32) + "0010203040506070",
    ],
    [{ kind: "token", token: token(0x22) }, "03" + "22".repeat(32)],
    [
      { kind: "resumed", token: token(0x33), received: 9 },
      "04" + "33".repeat(32) + "0000000000000009",
    ],
    [
      { kind: "data", offset: 0x100, bytes: bytes("hi") },
      "0500000000000001006869",
    ],
    [{ kind: "ack", received: 0x10000 }, "060000000000010000"],
    [{ kind: "end", reason: END_REFUSED }, "0701"],
  ];
  for (const [frame, expected] of vectors) {
    const encoded = encodeFrame(frame);
    assert.equal(hex(encoded), expected, frame.kind);
    assert.deepEqual(decodeFrame(encoded), frame);
    // An ArrayBuffer (the WebSocket's binaryType) decodes the same.
    assert.deepEqual(decodeFrame(encoded.slice().buffer), frame);
  }
  for (const malformed of [
    [],
    [0, 1],
    [1],
    [1, 1, 1],
    [2, 1, 0],
    [3, 0, 0],
    [5, 0, 0, 0, 0, 0, 0, 0, 0],
    [6, 0, 0, 0],
    [7],
    [8, 0],
    // An offset beyond what a JavaScript number holds exactly.
    [6, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
  ])
    assert.equal(decodeFrame(Uint8Array.from(malformed)), null, `${malformed}`);
});

test("outbound bytes are kept until acknowledged and resent from any offset", () => {
  const out = new Outbound();
  out.push(bytes("abc"));
  out.push(bytes(""));
  out.push(bytes("defgh"));
  assert.deepEqual([out.base, out.size, out.end], [0, 8, 8]);
  assert.equal(text(out.slice(0)), "abcdefgh");
  assert.equal(text(out.slice(2, 3)), "cde");
  assert.equal(out.ack(4), true);
  assert.deepEqual([out.base, out.size], [4, 4]);
  assert.equal(text(out.slice(4)), "efgh");
  assert.equal(text(out.slice(6)), "gh");
  // Stale acknowledgements change nothing; ones beyond the end are wrong.
  assert.equal(out.ack(2), true);
  assert.equal(out.base, 4);
  assert.equal(out.ack(9), false);
  assert.equal(out.ack(8), true);
  assert.deepEqual([out.size, out.slice(8).length], [0, 0]);
  const big = new Outbound();
  big.push(new Uint8Array(CHUNK + 10));
  assert.equal(big.slice(0).length, CHUNK);
  assert.equal(big.slice(CHUNK).length, 10);
});

test("inbound bytes resent after a resume are dropped, gaps refused", () => {
  const into = new Inbound();
  assert.equal(text(into.accept(0, bytes("abc"))), "abc");
  assert.equal(text(into.accept(1, bytes("bcde"))), "de");
  assert.equal(into.accept(2, bytes("cd")).length, 0);
  assert.equal(into.received, 5);
  assert.equal(into.accept(7, bytes("x")), null);
});

/** Timers on an injected clock: `advance` runs those due, in order. */
function clock() {
  let now = 0,
    id = 0;
  const timers = new Map();
  return {
    now: () => now,
    setTimeout: (run, ms) => {
      timers.set(++id, { run, at: now + ms });
      return id;
    },
    clearTimeout: (timer) => timers.delete(timer),
    advance(ms) {
      const end = now + ms;
      for (;;) {
        let next;
        for (const entry of timers)
          if (entry[1].at <= end && (!next || entry[1].at < next[1].at))
            next = entry;
        if (!next) break;
        timers.delete(next[0]);
        now = next[1].at;
        next[1].run();
      }
      now = end;
    },
  };
}
class FakeSocket {
  readyState = 0;
  bufferedAmount = 0;
  frames = [];
  closed = false;
  onopen = null;
  onmessage = null;
  onclose = null;
  onerror = null;
  send(data) {
    assert.equal(this.readyState, 1, "sent on an open socket only");
    this.frames.push(decodeFrame(data.slice()));
  }
  close() {
    this.closed = true;
    this.readyState = 3;
  }
  open() {
    this.readyState = 1;
    this.onopen?.();
  }
  receive(frame) {
    this.onmessage?.({ data: encodeFrame(frame).slice().buffer });
  }
  drop() {
    this.readyState = 3;
    this.onclose?.();
  }
  /** DATA sent, as one string. */
  data() {
    return this.frames
      .filter((f) => f.kind === "data")
      .map((f) => text(f.bytes))
      .join("");
  }
  kinds() {
    return this.frames.map((f) => f.kind);
  }
}
function harness(options = {}) {
  const sockets = [],
    states = [],
    received = [],
    time = clock();
  let wake,
    closed = 0;
  const stream = new ResumableStream({
    open: () => {
      const socket = new FakeSocket();
      sockets.push(socket);
      return socket;
    },
    clock: time,
    wakeups: (fn) => {
      wake = fn;
      return () => (wake = undefined);
    },
    ...options,
  });
  stream.onDataAvailable = (data) => received.push(data.slice());
  stream.onState = (state) => states.push(state);
  stream.onClose = () => closed++;
  return {
    stream,
    sockets,
    states,
    time,
    received: () => text(Buffer.concat(received)),
    closed: () => closed,
    wake: () => wake?.(),
    last: () => sockets.at(-1),
  };
}
/** A stream past HELLO with its token. */
async function connected(options) {
  const h = harness(options);
  const started = h.stream.start();
  h.sockets[0].open();
  await started;
  h.sockets[0].receive({ kind: "token", token: token(1) });
  return h;
}

test("a new connection says HELLO, then data and acknowledgements flow", async () => {
  const h = harness();
  const started = h.stream.start();
  assert.equal(h.sockets.length, 1);
  h.sockets[0].open();
  await started;
  const socket = h.sockets[0];
  assert.deepEqual(socket.frames[0], { kind: "hello", version: RELAY_VERSION });
  await h.stream.write(bytes("SSH-2.0-browser\r\n"));
  assert.deepEqual(socket.frames[1].offset, 0);
  assert.equal(socket.data(), "SSH-2.0-browser\r\n");
  assert.equal(h.stream.unacknowledged, 17);
  socket.receive({ kind: "ack", received: 17 });
  assert.equal(h.stream.unacknowledged, 0);
  socket.receive({
    kind: "data",
    offset: 0,
    bytes: bytes("SSH-2.0-server\r\n"),
  });
  assert.equal(h.received(), "SSH-2.0-server\r\n");
  // Acknowledged shortly after, not per message.
  assert.equal(socket.kinds().includes("ack"), false);
  h.time.advance(200);
  assert.deepEqual(socket.frames.at(-1), { kind: "ack", received: 16 });
  // A large arrival is acknowledged at once.
  socket.receive({
    kind: "data",
    offset: 16,
    bytes: new Uint8Array(256 * 1024),
  });
  assert.deepEqual(socket.frames.at(-1), {
    kind: "ack",
    received: 16 + 256 * 1024,
  });
  assert.deepEqual(h.states, []);
});

test("a drop resumes with the token and resends exactly what the relay lacks", async () => {
  const h = await connected();
  const first = h.sockets[0];
  await h.stream.write(bytes("keys"));
  first.receive({ kind: "ack", received: 2 });
  first.receive({ kind: "data", offset: 0, bytes: bytes("screen") });
  first.drop();
  assert.deepEqual(h.states, ["reconnecting"]);
  // Typed during the cut: kept, not sent.
  await h.stream.write(bytes(" more"));
  h.time.advance(0);
  assert.equal(h.sockets.length, 2);
  const second = h.sockets[1];
  second.open();
  assert.deepEqual(second.frames, [
    { kind: "resume", version: RELAY_VERSION, token: token(1), received: 6 },
  ]);
  // The relay had 3 of the browser's bytes: the rest goes again, in order.
  second.receive({ kind: "resumed", token: token(2), received: 3 });
  assert.equal(second.data(), "s more");
  assert.equal(second.frames[1].offset, 3);
  assert.deepEqual(h.states, ["reconnecting", "flushing"]);
  second.receive({ kind: "ack", received: 9 });
  assert.deepEqual(h.states, ["reconnecting", "flushing", "open"]);
  // Bytes the relay sends again are delivered once.
  second.receive({ kind: "data", offset: 4, bytes: bytes("en, then more") });
  assert.equal(h.received(), "screen, then more");
  // The next drop resumes with the new token.
  second.drop();
  h.time.advance(0);
  h.last().open();
  assert.deepEqual(h.last().frames[0].token, token(2));
  assert.equal(h.closed(), 0);
});

test("heartbeats go out and a silent relay counts as a drop", async () => {
  const h = await connected();
  const socket = h.sockets[0];
  h.time.advance(5000);
  assert.deepEqual(socket.frames.at(-1), { kind: "ack", received: 0 });
  // The relay's heartbeat is answered from the message itself.
  h.time.advance(3000);
  const before = socket.frames.length;
  socket.receive({ kind: "ack", received: 0 });
  assert.equal(socket.frames.length, before + 1);
  // Nothing from the relay for 15 seconds: the WebSocket is dropped.
  h.time.advance(15000);
  assert.equal(socket.closed, true);
  assert.deepEqual(h.states, ["reconnecting"]);
  assert.equal(h.sockets.length, 2);
});

test("retries back off up to five seconds, and wake-ups retry at once", async () => {
  const h = await connected();
  h.sockets[0].drop();
  const opened = [];
  const fail = () => {
    opened.push(h.time.now());
    h.last().drop();
  };
  h.time.advance(0);
  fail();
  for (const wait of [1000, 2000, 4000, 5000, 5000]) {
    h.time.advance(wait - 1);
    assert.equal(opened.length, h.sockets.length - 1, "not yet");
    h.time.advance(1);
    fail();
  }
  assert.deepEqual(opened, [0, 1000, 3000, 7000, 12000, 17000]);
  // The network came back: no waiting for the next retry.
  h.wake();
  assert.equal(h.sockets.length, 8);
  // A resume attempt that never answers is abandoned.
  h.last().open();
  h.time.advance(10000);
  assert.equal(h.sockets[7].closed, true);
});

test("a visible page with a dead link resumes at once", async () => {
  const h = await connected();
  h.time.advance(4000);
  h.wake();
  assert.equal(h.sockets.length, 1, "recent traffic: kept");
  h.time.advance(3000);
  h.wake();
  assert.equal(h.sockets[0].closed, true);
  h.time.advance(0);
  assert.equal(h.sockets.length, 2);
});

test("past the grace period the connection ends with a clear reason", async () => {
  const h = await connected({ graceMs: 20000 });
  h.sockets[0].drop();
  for (let i = 0; i < 10 && h.closed() === 0; i++) {
    h.time.advance(5000);
    if (h.last().readyState === 0) h.last().drop();
  }
  assert.equal(h.closed(), 1);
  assert.match(h.stream.endReason, /lost for more than 20 seconds/);
  await assert.rejects(h.stream.write(bytes("x")), /closed/);
});

test("END ends the connection: refused resumes and closed sessions", async () => {
  const refused = await connected();
  refused.sockets[0].drop();
  refused.time.advance(0);
  refused.last().open();
  refused.last().receive({ kind: "end", reason: END_REFUSED });
  assert.equal(refused.closed(), 1);
  assert.match(refused.stream.endReason, /could not be resumed/);
  assert.equal(refused.sockets.length, 2, "no further attempt");
  const ended = await connected();
  ended.sockets[0].receive({ kind: "data", offset: 0, bytes: bytes("bye") });
  ended.sockets[0].receive({ kind: "end", reason: END_CLOSED });
  assert.equal(ended.closed(), 1);
  assert.equal(ended.stream.endReason, undefined);
  assert.equal(ended.received(), "bye");
  const broken = await connected();
  broken.sockets[0].receive({ kind: "end", reason: END_PROTOCOL });
  assert.match(broken.stream.endReason, /protocol error/);
});

test("without a token a drop ends the connection, as before", async () => {
  const h = harness();
  const started = h.stream.start();
  h.sockets[0].open();
  await started;
  h.sockets[0].drop();
  assert.equal(h.closed(), 1);
  assert.equal(h.sockets.length, 1);
  const unreachable = harness();
  const failed = unreachable.stream.start();
  unreachable.sockets[0].drop();
  await assert.rejects(failed, /Cannot reach SSH relay/);
});

test("frames that break the protocol end the connection", async () => {
  for (const frame of [
    { kind: "ack", received: 5 },
    { kind: "data", offset: 3, bytes: bytes("gap") },
    { kind: "resumed", token: token(2), received: 0 },
    { kind: "hello", version: 1 },
  ]) {
    const h = await connected();
    h.sockets[0].receive(frame);
    assert.equal(h.closed(), 1, frame.kind);
    assert.match(h.stream.endReason, /protocol error/, frame.kind);
  }
  // A RESUMED claiming bytes the browser never wrote.
  const h = await connected();
  h.sockets[0].drop();
  h.time.advance(0);
  h.last().open();
  h.last().receive({ kind: "resumed", token: token(2), received: 1 });
  assert.equal(h.closed(), 1);
});

test("writes wait for room beyond the limit, and DATA for the socket", async () => {
  const h = await connected({ limit: 10 });
  const socket = h.sockets[0];
  await h.stream.write(bytes("12345678"));
  let done = false;
  const waiting = h.stream.write(bytes("abcdefgh")).then(() => (done = true));
  await Promise.resolve();
  assert.equal(done, false);
  socket.receive({ kind: "ack", received: 8 });
  await waiting;
  assert.equal(socket.data(), "12345678abcdefgh");
  // A full browser queue holds DATA back until it drains.
  socket.receive({ kind: "ack", received: 16 });
  socket.bufferedAmount = 300 * 1024;
  await h.stream.write(bytes("later"));
  assert.equal(socket.data(), "12345678abcdefgh");
  socket.bufferedAmount = 0;
  h.time.advance(20);
  assert.equal(socket.data(), "12345678abcdefghlater");
});

test("closing on purpose sends END and does not reconnect", async () => {
  const h = await connected();
  h.stream.close();
  assert.deepEqual(h.sockets[0].frames.at(-1), {
    kind: "end",
    reason: END_CLOSED,
  });
  assert.equal(h.sockets[0].closed, true);
  h.time.advance(60000);
  assert.equal(h.sockets.length, 1);
  assert.equal(h.closed(), 0, "the caller closed it");
  await assert.rejects(h.stream.write(bytes("x")), /closed/);
});
