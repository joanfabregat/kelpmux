/** Resumable relay transport (#156): the browser's side of the relay's
 * framing (src/native/web_relay/resume.rs in KelpMux).
 *
 * It sits between the WebSocket and the WASM OpenSSH socket (WASSH's
 * `RelaySocket`), which sees one ordinary byte stream. When the WebSocket
 * drops, the SSH session stays in memory: this reconnects with the resume
 * token the relay gave it, and both sides send again the bytes the other
 * has not acknowledged, so SSH never sees the cut. Frames, one per binary
 * WebSocket message (big-endian integers, 32-byte tokens):
 *
 *   1 HELLO   version                       a new connection
 *   2 RESUME  version, token, received u64  resume one
 *   3 TOKEN   token                         relay, once its host-key gate passed
 *   4 RESUMED new token, received u64       relay's answer to RESUME
 *   5 DATA    offset u64, bytes             both ways
 *   6 ACK     received u64                  both ways; also the heartbeat
 *   7 END     reason                        both ways; never resumed
 *
 * Nothing here holds SSH secrets: the token only reaches SSH ciphertext. */

export const RELAY_VERSION = 1;
const HELLO = 1,
  RESUME = 2,
  TOKEN = 3,
  RESUMED = 4,
  DATA = 5,
  ACK = 6,
  END = 7;
/** END reasons, as the relay sends them. */
export const END_CLOSED = 0,
  END_REFUSED = 1,
  END_PROTOCOL = 2;
/** Largest DATA payload sent; the relay accepts 64 KiB messages. */
export const CHUNK = 32 * 1024;
/** Unacknowledged bytes the browser keeps for the relay (keystrokes typed
 * during a cut, uploads in flight); SSH's writes wait beyond it. */
export const OUTBOUND_LIMIT = 2 * 1024 * 1024;
const TOKEN_BYTES = 32;

export type Frame =
  | { kind: "hello"; version: number }
  | { kind: "resume"; version: number; token: Uint8Array; received: number }
  | { kind: "token"; token: Uint8Array }
  | { kind: "resumed"; token: Uint8Array; received: number }
  | { kind: "data"; offset: number; bytes: Uint8Array }
  | { kind: "ack"; received: number }
  | { kind: "end"; reason: number };

function setOffset(view: DataView, at: number, value: number) {
  view.setBigUint64(at, BigInt(value));
}
/** An offset, or NaN beyond what a JavaScript number holds exactly. */
function getOffset(view: DataView, at: number): number {
  const value = view.getBigUint64(at);
  return value > BigInt(Number.MAX_SAFE_INTEGER) ? NaN : Number(value);
}
export function encodeFrame(frame: Frame): Uint8Array<ArrayBuffer> {
  let out: Uint8Array<ArrayBuffer>;
  switch (frame.kind) {
    case "hello":
      return Uint8Array.of(HELLO, frame.version);
    case "resume":
      out = new Uint8Array(2 + TOKEN_BYTES + 8);
      out.set([RESUME, frame.version]);
      out.set(frame.token, 2);
      setOffset(new DataView(out.buffer), 2 + TOKEN_BYTES, frame.received);
      return out;
    case "token":
      out = new Uint8Array(1 + TOKEN_BYTES);
      out[0] = TOKEN;
      out.set(frame.token, 1);
      return out;
    case "resumed":
      out = new Uint8Array(1 + TOKEN_BYTES + 8);
      out[0] = RESUMED;
      out.set(frame.token, 1);
      setOffset(new DataView(out.buffer), 1 + TOKEN_BYTES, frame.received);
      return out;
    case "data":
      out = new Uint8Array(9 + frame.bytes.length);
      out[0] = DATA;
      setOffset(new DataView(out.buffer), 1, frame.offset);
      out.set(frame.bytes, 9);
      return out;
    case "ack":
      out = new Uint8Array(9);
      out[0] = ACK;
      setOffset(new DataView(out.buffer), 1, frame.received);
      return out;
    case "end":
      return Uint8Array.of(END, frame.reason);
  }
}
/** The frame in a message, or null when it is malformed (unknown type,
 * wrong length, empty DATA, an offset beyond 2^53). */
export function decodeFrame(message: ArrayBuffer | Uint8Array): Frame | null {
  const bytes =
    message instanceof Uint8Array ? message : new Uint8Array(message);
  if (!bytes.length) return null;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.length);
  const size = bytes.length - 1;
  let frame: Frame | null = null;
  switch (bytes[0]) {
    case HELLO:
      if (size === 1) frame = { kind: "hello", version: bytes[1] };
      break;
    case RESUME:
      if (size === 1 + TOKEN_BYTES + 8)
        frame = {
          kind: "resume",
          version: bytes[1],
          token: bytes.slice(2, 2 + TOKEN_BYTES),
          received: getOffset(view, 2 + TOKEN_BYTES),
        };
      break;
    case TOKEN:
      if (size === TOKEN_BYTES)
        frame = { kind: "token", token: bytes.slice(1) };
      break;
    case RESUMED:
      if (size === TOKEN_BYTES + 8)
        frame = {
          kind: "resumed",
          token: bytes.slice(1, 1 + TOKEN_BYTES),
          received: getOffset(view, 1 + TOKEN_BYTES),
        };
      break;
    case DATA:
      if (size > 8)
        frame = {
          kind: "data",
          offset: getOffset(view, 1),
          bytes: bytes.subarray(9),
        };
      break;
    case ACK:
      if (size === 8) frame = { kind: "ack", received: getOffset(view, 1) };
      break;
    case END:
      if (size === 1) frame = { kind: "end", reason: bytes[1] };
      break;
  }
  if (!frame) return null;
  const offset =
    "offset" in frame ? frame.offset : "received" in frame ? frame.received : 0;
  return Number.isNaN(offset) ? null : frame;
}

/** Bytes written but not yet acknowledged by the peer, from `base`. */
export class Outbound {
  base = 0;
  size = 0;
  private parts: Uint8Array[] = [];
  get end() {
    return this.base + this.size;
  }
  push(bytes: Uint8Array) {
    if (!bytes.length) return;
    this.parts.push(bytes);
    this.size += bytes.length;
  }
  /** Drops what the peer acknowledged. False when it acknowledges bytes
   * that were never written. */
  ack(offset: number): boolean {
    if (offset > this.end) return false;
    let drop = offset - this.base;
    if (drop <= 0) return true;
    this.base = offset;
    this.size -= drop;
    while (drop > 0) {
      const head = this.parts[0];
      if (head.length <= drop) {
        this.parts.shift();
        drop -= head.length;
      } else {
        this.parts[0] = head.subarray(drop);
        drop = 0;
      }
    }
    return true;
  }
  /** At most `max` bytes from `offset` (base ≤ offset ≤ end). */
  slice(offset: number, max = CHUNK): Uint8Array {
    const out = new Uint8Array(Math.max(0, Math.min(max, this.end - offset)));
    let skip = offset - this.base,
      filled = 0;
    for (const part of this.parts) {
      if (filled === out.length) break;
      if (skip >= part.length) {
        skip -= part.length;
        continue;
      }
      const piece = part.subarray(skip, skip + out.length - filled);
      out.set(piece, filled);
      filled += piece.length;
      skip = 0;
    }
    return out;
  }
}

/** The peer's stream as received: DATA resent after a resume overlaps it. */
export class Inbound {
  received = 0;
  /** The part of a DATA frame not received before (possibly empty), or
   * null when the frame skips bytes. */
  accept(offset: number, bytes: Uint8Array): Uint8Array | null {
    if (offset > this.received) return null;
    const skip = this.received - offset;
    if (skip >= bytes.length) return bytes.subarray(0, 0);
    const fresh = bytes.subarray(skip);
    this.received += fresh.length;
    return fresh;
  }
}

/** What a WebSocket is to this module (the browser's, or a test's). */
export type SocketLike = {
  readonly readyState: number;
  readonly bufferedAmount: number;
  send(data: Uint8Array<ArrayBuffer>): void;
  close(): void;
  onopen: ((event?: any) => void) | null;
  onmessage: ((event: any) => void) | null;
  onclose: ((event?: any) => void) | null;
  onerror: ((event?: any) => void) | null;
};
export type Clock = {
  now(): number;
  setTimeout(run: () => void, ms: number): unknown;
  clearTimeout(id: unknown): void;
};
export type TransportOptions = {
  /** A new WebSocket to the relay, its `binaryType` set to "arraybuffer". */
  open: () => SocketLike;
  clock?: Clock;
  /** Calls `wake` when the network may be back (the `online` event) or
   * the page became visible; returns the unsubscription. */
  wakeups?: (wake: () => void) => () => void;
  /** How long the relay keeps a dropped connection (its
   * `resume_grace_seconds`). */
  graceMs?: number;
  heartbeatMs?: number;
  silenceMs?: number;
  /** Longest wait for a resume attempt's answer. */
  attemptMs?: number;
  limit?: number;
};
/** `reconnecting` while the WebSocket is down, `flushing` once resumed
 * until the relay acknowledged everything written during the cut. */
export type TransportState = "open" | "reconnecting" | "flushing" | "closed";

/** The `online` event and page visibility, in a browser page. */
export function browserWakeups(wake: () => void): () => void {
  const visible = () => {
    if (document.visibilityState === "visible") wake();
  };
  addEventListener("online", wake);
  document.addEventListener("visibilitychange", visible);
  return () => {
    removeEventListener("online", wake);
    document.removeEventListener("visibilitychange", visible);
  };
}
const browserClock: Clock = {
  now: () => Date.now(),
  setTimeout: (run, ms) => setTimeout(run, ms),
  clearTimeout: (id) => clearTimeout(id as ReturnType<typeof setTimeout>),
};
/** Delays before the 2nd, 3rd… resume attempt; the first is immediate. */
const BACKOFF = [1000, 2000, 4000, 5000];
/** An ACK goes out once this much arrived unacknowledged, else shortly. */
const ACK_BYTES = 256 * 1024,
  ACK_DELAY = 200;
/** Above this many bytes queued in the WebSocket, DATA waits. */
const SOCKET_QUEUE = 256 * 1024;

function minutes(ms: number) {
  const m = Math.round(ms / 60000);
  return m >= 1
    ? `${m} minute${m === 1 ? "" : "s"}`
    : `${Math.round(ms / 1000)} seconds`;
}

/** The stream WASSH's `RelaySocket` reads and writes (`write`, `close`,
 * `onDataAvailable`, `onClose`), resumable across WebSocket drops. */
export class ResumableStream {
  /** Set by WASSH: the connection ended. */
  onClose: () => void = () => {};
  onState: (state: TransportState) => void = () => {};
  /** Why the connection ended without being resumed, when it did. */
  endReason?: string;
  private clock: Clock;
  private graceMs: number;
  private heartbeatMs: number;
  private silenceMs: number;
  private attemptMs: number;
  private limit: number;
  private phase: "connecting" | "open" | "away" | "resuming" | "closed" =
    "connecting";
  private ws?: SocketLike;
  private token?: Uint8Array;
  private outbound = new Outbound();
  /** The next outbound offset to send on the current WebSocket. */
  private sent = 0;
  private inbound = new Inbound();
  private acked = 0;
  private heard = 0;
  private said = 0;
  /** When the drop was noticed. */
  private away?: number;
  private attempts = 0;
  /** Resumed, until everything written during the cut is acknowledged. */
  private recovering = false;
  private reported: TransportState = "open";
  private timers = new Map<string, unknown>();
  private waiters: (() => void)[] = [];
  private callback?: (data: Uint8Array) => void;
  private queued: Uint8Array[] = [];
  private unsubscribe?: () => void;
  private options: TransportOptions;
  constructor(options: TransportOptions) {
    this.options = options;
    this.clock = options.clock ?? browserClock;
    this.graceMs = options.graceMs ?? 120000;
    this.heartbeatMs = options.heartbeatMs ?? 5000;
    this.silenceMs = options.silenceMs ?? 15000;
    this.attemptMs = options.attemptMs ?? 10000;
    this.limit = options.limit ?? OUTBOUND_LIMIT;
  }
  get onDataAvailable() {
    return this.callback;
  }
  set onDataAvailable(callback: ((data: Uint8Array) => void) | undefined) {
    this.callback = callback;
    while (callback && this.queued.length) callback(this.queued.shift()!);
  }
  /** Bytes written that the relay has not acknowledged. */
  get unacknowledged() {
    return this.outbound.size;
  }
  /** Opens the first WebSocket and sends HELLO. */
  start(): Promise<void> {
    return new Promise((resolve, reject) => {
      let ws: SocketLike;
      try {
        ws = this.socket();
      } catch {
        this.phase = "closed";
        reject(Error("Cannot reach SSH relay"));
        return;
      }
      ws.onopen = () => {
        if (ws !== this.ws || this.phase !== "connecting") return;
        this.phase = "open";
        this.heard = this.clock.now();
        this.transmit(encodeFrame({ kind: "hello", version: RELAY_VERSION }));
        this.unsubscribe = this.options.wakeups?.(() => this.wake());
        this.tick();
        this.flush();
        resolve();
      };
      const failed = () => {
        if (ws !== this.ws) return;
        if (this.phase !== "connecting") return this.dropped(ws);
        this.release(ws);
        this.phase = "closed";
        reject(Error("Cannot reach SSH relay"));
      };
      ws.onerror = failed;
      ws.onclose = failed;
    });
  }
  get closed() {
    return this.phase === "closed";
  }
  async write(data: Uint8Array) {
    if (this.closed) throw Error("SSH relay connection closed");
    while (
      this.outbound.size &&
      this.outbound.size + data.length > this.limit
    ) {
      await new Promise<void>((resolve) => this.waiters.push(resolve));
      if (this.closed) throw Error("SSH relay connection closed");
    }
    // A copy: the caller may reuse its buffer.
    this.outbound.push(data.slice());
    this.flush();
  }
  /** Ends the connection on purpose: END tells the relay not to keep it. */
  close() {
    if (this.phase === "closed") return;
    if (this.ws?.readyState === 1 && this.phase !== "connecting")
      try {
        this.ws.send(encodeFrame({ kind: "end", reason: END_CLOSED }));
      } catch {
        // Closing anyway.
      }
    this.stop();
  }
  /** Network back or page visible: retry now, or notice a dead link. */
  wake() {
    if (this.phase === "away") {
      this.cancel("retry");
      this.attempts = 0;
      this.attempt();
    } else if (
      this.phase === "open" &&
      this.clock.now() - this.heard > this.heartbeatMs + 1000
    )
      this.dropped(this.ws!);
  }
  private socket() {
    const ws = this.options.open();
    this.ws = ws;
    ws.onmessage = (event) => this.message(ws, event.data);
    ws.onerror = () => this.dropped(ws);
    ws.onclose = () => this.dropped(ws);
    return ws;
  }
  private release(ws: SocketLike) {
    ws.onopen = ws.onmessage = ws.onclose = ws.onerror = null;
    try {
      ws.close();
    } catch {
      // Already closed.
    }
    if (this.ws === ws) this.ws = undefined;
  }
  private later(name: string, ms: number, run: () => void) {
    this.cancel(name);
    this.timers.set(
      name,
      this.clock.setTimeout(() => {
        this.timers.delete(name);
        run();
      }, ms),
    );
  }
  private cancel(name: string) {
    if (!this.timers.has(name)) return;
    this.clock.clearTimeout(this.timers.get(name));
    this.timers.delete(name);
  }
  private transmit(frame: Uint8Array<ArrayBuffer>) {
    try {
      this.ws!.send(frame);
      this.said = this.clock.now();
    } catch {
      this.dropped(this.ws!);
    }
  }
  private report() {
    let state: TransportState;
    if (this.phase === "closed") state = "closed";
    else if (this.phase === "away" || this.phase === "resuming")
      state = "reconnecting";
    else if (this.recovering && this.outbound.size) state = "flushing";
    else {
      this.recovering = false;
      state = "open";
    }
    if (state === this.reported) return;
    this.reported = state;
    this.onState(state);
  }
  private wakeWriters() {
    for (const resolve of this.waiters.splice(0)) resolve();
  }
  private message(ws: SocketLike, data: unknown) {
    if (ws !== this.ws || this.phase === "closed") return;
    const frame =
      data instanceof ArrayBuffer || data instanceof Uint8Array
        ? decodeFrame(data)
        : null;
    if (!frame) return this.fail();
    this.heard = this.clock.now();
    switch (frame.kind) {
      case "token":
        if (this.phase !== "open") return this.fail();
        this.token = frame.token;
        break;
      case "resumed":
        if (
          this.phase !== "resuming" ||
          frame.received < this.outbound.base ||
          frame.received > this.outbound.end
        )
          return this.fail();
        this.cancel("attempt");
        this.token = frame.token;
        this.outbound.ack(frame.received);
        this.sent = frame.received;
        this.acked = this.inbound.received;
        this.phase = "open";
        this.away = undefined;
        this.attempts = 0;
        this.recovering = true;
        this.flush();
        this.wakeWriters();
        this.report();
        break;
      case "data": {
        if (this.phase !== "open") return this.fail();
        const fresh = this.inbound.accept(frame.offset, frame.bytes);
        if (!fresh) return this.fail();
        if (fresh.length) this.deliver(fresh);
        if (this.inbound.received - this.acked >= ACK_BYTES) this.ack();
        else if (!this.timers.has("ack"))
          this.later("ack", ACK_DELAY, () => this.ack());
        break;
      }
      case "ack":
        if (this.phase !== "open" || frame.received > this.sent)
          return this.fail();
        this.outbound.ack(frame.received);
        this.wakeWriters();
        this.report();
        break;
      case "end":
        return this.finish(
          frame.reason === END_CLOSED
            ? undefined
            : frame.reason === END_REFUSED
              ? "The connection to KelpMux dropped and could not be resumed: the relay no longer holds it (the cut lasted too long, the relay restarted, or too much output arrived meanwhile). Sign in again; your terminals kept running."
              : "The connection to KelpMux broke (relay protocol error). Sign in again; your terminals kept running.",
        );
      default:
        return this.fail();
    }
    // Answer the relay's heartbeat here, not only from timers, which a
    // background tab may run only once a minute.
    if (this.phase === "open" && this.heard - this.said >= this.heartbeatMs / 2)
      this.ack();
  }
  private fail() {
    this.finish(
      "The connection to KelpMux broke (relay protocol error). Sign in again; your terminals kept running.",
    );
  }
  private deliver(bytes: Uint8Array) {
    if (this.callback) this.callback(bytes);
    else if (this.queued.length < 64) this.queued.push(bytes);
    else this.fail();
  }
  private ack() {
    this.cancel("ack");
    if (this.phase !== "open" || !this.ws) return;
    this.acked = this.inbound.received;
    this.transmit(encodeFrame({ kind: "ack", received: this.acked }));
  }
  private flush() {
    this.cancel("flush");
    while (this.phase === "open" && this.ws && this.sent < this.outbound.end) {
      // Leave the rest for later rather than fill the browser's queue.
      if (this.ws.bufferedAmount > SOCKET_QUEUE)
        return this.later("flush", 20, () => this.flush());
      const bytes = this.outbound.slice(this.sent);
      const offset = this.sent;
      this.sent += bytes.length;
      this.transmit(encodeFrame({ kind: "data", offset, bytes }));
    }
  }
  /** Checks the link every second: heartbeats out, silence in, deadline. */
  private tick() {
    const now = this.clock.now();
    if (this.phase === "open") {
      if (now - this.heard >= this.silenceMs) this.dropped(this.ws!);
      else if (now - this.said >= this.heartbeatMs) this.ack();
    } else if (this.away !== undefined && now - this.away > this.graceMs)
      return this.expire();
    if (this.phase !== "closed") this.later("tick", 1000, () => this.tick());
  }
  private expire() {
    this.finish(
      `The connection to KelpMux was lost for more than ${minutes(this.graceMs)}, so it could not be resumed. Sign in again; your terminals kept running.`,
    );
  }
  /** The WebSocket is gone: reconnect if there is a token to resume with. */
  private dropped(ws: SocketLike) {
    if (ws !== this.ws || this.phase === "closed") return;
    this.release(ws);
    this.cancel("ack");
    this.cancel("flush");
    this.cancel("attempt");
    // Before the relay vouched for the server there is nothing to resume.
    if (!this.token) return this.finish();
    this.phase = "away";
    this.away ??= this.clock.now();
    this.report();
    if (this.clock.now() - this.away > this.graceMs) return this.expire();
    const delay = this.attempts
      ? BACKOFF[Math.min(this.attempts, BACKOFF.length) - 1]
      : 0;
    this.later("retry", delay, () => this.attempt());
  }
  private attempt() {
    if (this.phase !== "away") return;
    this.attempts += 1;
    this.phase = "resuming";
    let ws: SocketLike;
    try {
      ws = this.socket();
    } catch {
      this.phase = "away";
      this.later("retry", BACKOFF[BACKOFF.length - 1], () => this.attempt());
      return;
    }
    ws.onopen = () => {
      if (ws !== this.ws || this.phase !== "resuming") return;
      this.transmit(
        encodeFrame({
          kind: "resume",
          version: RELAY_VERSION,
          token: this.token!,
          received: this.inbound.received,
        }),
      );
    };
    this.later("attempt", this.attemptMs, () => this.dropped(ws));
  }
  private stop() {
    this.phase = "closed";
    for (const id of this.timers.values()) this.clock.clearTimeout(id);
    this.timers.clear();
    this.unsubscribe?.();
    this.unsubscribe = undefined;
    if (this.ws) this.release(this.ws);
    this.wakeWriters();
  }
  private finish(reason?: string) {
    if (this.phase === "closed") return;
    this.endReason = reason;
    this.stop();
    this.report();
    this.onClose();
  }
}
