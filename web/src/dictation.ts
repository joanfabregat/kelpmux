// Dictation: speak, and the transcript is pasted into the terminal the
// recording started in, without Enter. The browser records a clip with
// MediaRecorder and uploads it to the host with the stream's upload
// requests (the same transport as files dropped onto a terminal); the web
// bridge sends it to OpenAI's transcription API with a key that never
// leaves the server (`dictation_transcribe`, `dictation_result`; see
// src/native/web_dictation.rs). This module holds the recording states and
// the pure helpers. It imports nothing at run time, so node tests drive it
// with fakes; Dictation.tsx is the React side.

/** Longest clip, in seconds, unless the bridge says less. */
export const MAX_SECONDS = 300;
/** Largest clip, in bytes: OpenAI's 25 MB file limit. */
export const MAX_BYTES = 25_000_000;
/** The name a clip is uploaded under, before its extension: the bridge
 * takes no other file. */
export const CLIP_STEM = "kelpmux-dictation";
/** Longest transcript pasted, in UTF-8 bytes: one 64 KiB paste. */
export const MAX_TEXT_BYTES = 65536;
/** How long the client waits for a transcription before giving up. */
export const TRANSCRIBE_DEADLINE_MS = 120_000;

/** What `dictation_status` says. */
export type DictationStatus = {
  available: boolean;
  /** Why dictation is unavailable; empty when it is available. */
  reason: string;
  model: string;
  language: string | null;
  /** How the server reads the API key; null when it is not configured. */
  keySource: "file" | "command" | null;
  keyFile: string | null;
  /** The key command: the program, then its arguments (never the key). */
  keyCommand: string[] | null;
  maxBytes: number;
  maxSeconds: number;
};

/** Most elements of a key command shown (the server accepts 32). */
const MAX_COMMAND = 32;

/** `dictation_status`'s answer, or null when it is malformed. */
export function readDictationStatus(value: any): DictationStatus | null {
  if (!value || typeof value !== "object" || typeof value.available !== "boolean")
    return null;
  const bound = (n: unknown, limit: number) =>
    Number.isSafeInteger(n) && (n as number) > 0
      ? Math.min(n as number, limit)
      : limit;
  const keyFile = typeof value.key_file === "string" ? value.key_file : null;
  const keyCommand =
    Array.isArray(value.key_command) &&
    value.key_command.length > 0 &&
    value.key_command.length <= MAX_COMMAND &&
    value.key_command.every((arg: unknown) => typeof arg === "string")
      ? (value.key_command as string[])
      : null;
  const keySource =
    value.key_source === "command" && keyCommand
      ? "command"
      : value.key_source === "file" || (value.key_source === undefined && keyFile)
        ? "file"
        : null;
  return {
    available: value.available,
    reason: value.available
      ? ""
      : typeof value.reason === "string" && value.reason
        ? value.reason
        : "Dictation is unavailable.",
    model: typeof value.model === "string" ? value.model : "",
    language: typeof value.language === "string" ? value.language : null,
    keySource,
    keyFile,
    keyCommand: keySource === "command" ? keyCommand : null,
    maxBytes: bound(value.max_bytes, MAX_BYTES),
    maxSeconds: bound(value.max_seconds, MAX_SECONDS),
  };
}

/** The languages Settings → Dictation offers (ISO 639-1 codes, as
 * `dictation.language` takes them): Automatic, English and French first,
 * then other common ones. */
export const DICTATION_LANGUAGES: readonly (readonly [string, string])[] = [
  ["", "Automatic"],
  ["en", "English"],
  ["fr", "French"],
  ["es", "Spanish"],
  ["ca", "Catalan"],
  ["de", "German"],
  ["it", "Italian"],
  ["pt", "Portuguese"],
  ["nl", "Dutch"],
  ["sv", "Swedish"],
  ["pl", "Polish"],
  ["ru", "Russian"],
  ["uk", "Ukrainian"],
  ["ja", "Japanese"],
  ["zh", "Chinese"],
  ["ko", "Korean"],
  ["ar", "Arabic"],
  ["hi", "Hindi"],
];

/** OpenAI's transcription models, the default first. */
export const DICTATION_MODELS: readonly string[] = [
  "gpt-4o-transcribe",
  "gpt-4o-mini-transcribe",
  "whisper-1",
];

/** The language choices as `[code, label]`, with `current` added when the
 * configuration names a code the list does not have. */
export function languageChoices(current: string | null): [string, string][] {
  const choices = DICTATION_LANGUAGES.map(
    ([code, name]): [string, string] => [code, code ? `${name} (${code})` : name],
  );
  if (current && !choices.some(([code]) => code === current))
    choices.push([current, current]);
  return choices;
}

/** The model choices, with `current` added when it is another model. */
export function modelChoices(current: string): string[] {
  return current && !DICTATION_MODELS.includes(current)
    ? [...DICTATION_MODELS, current]
    : [...DICTATION_MODELS];
}

/** A key command as one line to read, each element quoted when a shell
 * would split or expand it (the server runs it without a shell). */
export function commandLine(argv: string[]): string {
  return argv
    .map((arg) =>
      arg && /^[\w@%+=:,./~-]+$/.test(arg) && !arg.startsWith("~")
        ? arg
        : `'${arg.replaceAll("'", `'\\''`)}'`,
    )
    .join(" ");
}

/** One recording at a time, for the terminal it started in. */
export type DictationState =
  | { phase: "idle" }
  /** Asking for the microphone. */
  | { phase: "starting"; pane: number }
  /** Recording since `started` (milliseconds, the controller's clock). */
  | { phase: "recording"; pane: number; started: number }
  /** Uploading the clip and waiting for its transcript; `elapsed` is how
   * long the recording ran (milliseconds), shown frozen meanwhile. */
  | { phase: "transcribing"; pane: number; elapsed: number };

/** Recorder types in order of preference: Chrome and Firefox record WebM
 * with Opus, Safari MP4; OpenAI takes all of them. */
export const RECORDING_TYPES = [
  "audio/webm;codecs=opus",
  "audio/webm",
  "audio/mp4",
  "audio/ogg;codecs=opus",
  "audio/ogg",
] as const;

/** The first type the recorder supports, or undefined to let it choose. */
export function recordingType(
  isTypeSupported: (type: string) => boolean,
): string | undefined {
  return RECORDING_TYPES.find((type) => {
    try {
      return isTypeSupported(type);
    } catch {
      return false;
    }
  });
}

const extensions: Record<string, string> = {
  "audio/webm": "webm",
  "video/webm": "webm",
  "audio/mp4": "mp4",
  "video/mp4": "mp4",
  "audio/x-m4a": "m4a",
  "audio/m4a": "m4a",
  "audio/ogg": "ogg",
};

/** The upload name of a clip recorded as `type` (`kelpmux-dictation.webm`,
 * `.mp4`, `.m4a` or `.ogg`), or null for a type OpenAI does not take. */
export function clipName(type: string): string | null {
  const base = type.split(";")[0].trim().toLowerCase();
  const extension = Object.hasOwn(extensions, base) ? extensions[base] : "";
  return extension ? `${CLIP_STEM}.${extension}` : null;
}

/** A transcript as pasted: control characters and line breaks become
 * spaces (a paste never presses Enter, even without bracketed paste),
 * runs of whitespace one space, trimmed, at most one 64 KiB paste. The
 * bridge cleans it the same way; this is the browser's own guard. */
export function dictationText(text: unknown): string {
  if (typeof text !== "string") return "";
  const words = text
    .split(/[\s\u0000-\u001f\u007f-\u009f]+/u)
    .filter((word) => word.length > 0);
  const encoder = new TextEncoder();
  let out = "",
    bytes = 0;
  for (const word of words) {
    const size = encoder.encode(word).length + (out ? 1 : 0);
    if (bytes + size > MAX_TEXT_BYTES) break;
    out += (out ? " " : "") + word;
    bytes += size;
  }
  return out;
}

/** Elapsed time as `m:ss`. */
export function formatElapsed(ms: number): string {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

/** What a refused or failed `getUserMedia` means, in words. */
export function microphoneError(error: unknown): string {
  const name = (error as { name?: string } | null)?.name || "";
  switch (name) {
    case "NotAllowedError":
    case "PermissionDeniedError":
      return "Microphone access was refused. Allow the microphone for this site in the browser's settings to dictate.";
    case "NotFoundError":
    case "DevicesNotFoundError":
      return "No microphone was found.";
    case "NotReadableError":
    case "TrackStartError":
      return "The microphone cannot be used: another application may be using it.";
    case "SecurityError":
      return "The browser does not allow the microphone on this page.";
    case "AbortError":
      return "The microphone could not be started.";
    default:
      return `The microphone could not be started: ${
        (error as Error)?.message || String(error)
      }`;
  }
}

/** The bridge's `Web` requests. */
export type Rpc = (method: string, params?: any) => Promise<any>;

/** An abort, recognised by `cancelled`. */
function abortError() {
  const error = Error("Dictation cancelled");
  error.name = "AbortError";
  return error;
}

/** Asks the bridge to transcribe the clip uploaded to `path`, then waits
 * for the transcript: `dictation_result` answers when the job is done, or
 * after a few seconds with `{done: false}`, and is asked again until
 * `deadline` milliseconds have passed. */
export async function transcribe(
  rpc: Rpc,
  path: string,
  options: { signal?: AbortSignal; deadline?: number; now?: () => number } = {},
): Promise<string> {
  const now = options.now || Date.now;
  const until = now() + (options.deadline ?? TRANSCRIBE_DEADLINE_MS);
  if (options.signal?.aborted) throw abortError();
  const started = await rpc("dictation_transcribe", { path });
  const job = started?.job;
  if (!Number.isSafeInteger(job) || job <= 0)
    throw Error("The server did not start the transcription.");
  for (;;) {
    if (options.signal?.aborted) throw abortError();
    const result = await rpc("dictation_result", { job });
    if (result?.done) return typeof result.text === "string" ? result.text : "";
    if (now() > until) throw Error("The transcription is taking too long.");
  }
}

/** What the controller needs of a media stream. */
export type MediaStreamLike = { getTracks(): { stop(): void }[] };
/** What the controller needs of a MediaRecorder. */
export type RecorderLike = {
  mimeType: string;
  state: string;
  start(timeslice?: number): void;
  stop(): void;
  ondataavailable: ((event: { data: Blob }) => void) | null;
  onstop: (() => void) | null;
  onerror: ((event: any) => void) | null;
};
/** A clip, as the upload transport reads it. */
export type ClipFile = {
  name: string;
  size: number;
  slice(start: number, end: number): Blob;
};

export type DictationDeps = {
  /** Asks for the microphone (only ever on a user action). */
  getUserMedia(): Promise<MediaStreamLike>;
  createRecorder(stream: MediaStreamLike, type: string | undefined): RecorderLike;
  isTypeSupported(type: string): boolean;
  /** Uploads the clip; resolves with its path on the server. */
  upload(file: ClipFile, signal: AbortSignal): Promise<string>;
  /** Transcribes the uploaded clip (see `transcribe`). */
  transcribe(path: string, signal: AbortSignal): Promise<string>;
  /** Removes an uploaded clip that is not to be transcribed. */
  discard(path: string): void;
  /** Pastes the text into the terminal: null once pasted, else why not. */
  paste(pane: number, text: string): string | null;
  onState(state: DictationState): void;
  onError(message: string): void;
  onNotice(message: string): void;
  now?: () => number;
  setTimer?: (callback: () => void, ms: number) => unknown;
  clearTimer?: (timer: unknown) => void;
  maxSeconds?: number;
  maxBytes?: number;
};

function stopTracks(stream: MediaStreamLike | null) {
  for (const track of stream?.getTracks() || []) {
    try {
      track.stop();
    } catch {}
  }
}

/**
 * One recording at a time. `toggle` starts recording for a terminal (the
 * microphone is asked for then, never before), stops a recording, which
 * is then uploaded and transcribed, or cancels while the microphone is
 * being asked for; `cancel` (Escape) drops a recording or a transcription
 * in progress without pasting anything. The microphone's tracks stop as
 * soon as the recording ends, however it ends, so the browser's
 * microphone indicator goes off. A recording stops by itself at the
 * length or size limit and is transcribed.
 */
export class Dictation {
  state: DictationState = { phase: "idle" };
  deps: DictationDeps;
  /** Bumped by every start and cancel: late callbacks of an older run are
   * ignored. */
  run = 0;
  stream: MediaStreamLike | null = null;
  recorder: RecorderLike | null = null;
  chunks: Blob[] = [];
  size = 0;
  timer: unknown = null;
  notice = "";
  abort: AbortController | null = null;
  constructor(deps: DictationDeps) {
    this.deps = deps;
  }
  get maxSeconds() {
    return Math.min(this.deps.maxSeconds || MAX_SECONDS, MAX_SECONDS);
  }
  get maxBytes() {
    return Math.min(this.deps.maxBytes || MAX_BYTES, MAX_BYTES);
  }
  now() {
    return (this.deps.now || Date.now)();
  }
  set(state: DictationState) {
    this.state = state;
    this.deps.onState(state);
  }
  clearTimer() {
    if (this.timer !== null) (this.deps.clearTimer || clearTimeout)(this.timer as any);
    this.timer = null;
  }
  /** Stops the microphone and forgets the recording. */
  release() {
    this.clearTimer();
    stopTracks(this.stream);
    this.stream = null;
    this.recorder = null;
    this.chunks = [];
    this.size = 0;
  }
  toggle(pane: number) {
    switch (this.state.phase) {
      case "idle":
        void this.start(pane);
        return;
      case "starting":
        this.cancel();
        return;
      case "recording":
        this.stop();
        return;
      case "transcribing":
        this.deps.onNotice("Still transcribing the last recording; Escape cancels it.");
        return;
    }
  }
  async start(pane: number) {
    if (this.state.phase !== "idle") return;
    const run = ++this.run;
    this.set({ phase: "starting", pane });
    let stream: MediaStreamLike;
    try {
      stream = await this.deps.getUserMedia();
    } catch (error) {
      if (run !== this.run) return;
      this.set({ phase: "idle" });
      this.deps.onError(microphoneError(error));
      return;
    }
    if (run !== this.run) {
      // Cancelled while the browser asked: the microphone goes off again.
      stopTracks(stream);
      return;
    }
    let recorder: RecorderLike;
    try {
      recorder = this.deps.createRecorder(
        stream,
        recordingType((type) => this.deps.isTypeSupported(type)),
      );
    } catch (error) {
      stopTracks(stream);
      this.set({ phase: "idle" });
      this.deps.onError(
        `This browser cannot record audio: ${(error as Error)?.message || error}`,
      );
      return;
    }
    this.stream = stream;
    this.recorder = recorder;
    this.chunks = [];
    this.size = 0;
    this.notice = "";
    recorder.ondataavailable = (event) => {
      if (run !== this.run || !event?.data?.size) return;
      this.chunks.push(event.data);
      this.size += event.data.size;
      // Leave room for the last piece the recorder still holds.
      if (this.size > this.maxBytes * 0.95)
        this.stop("The recording reached the 25 MB limit, so it stopped there.");
    };
    recorder.onstop = () => void this.finish(run, pane, recorder);
    recorder.onerror = (event) => {
      if (run !== this.run) return;
      this.run++;
      this.release();
      this.set({ phase: "idle" });
      this.deps.onError(
        `Recording failed: ${event?.error?.message || "the recorder stopped"}`,
      );
    };
    try {
      // A piece every second, so the size limit is noticed in time.
      recorder.start(1000);
    } catch (error) {
      this.run++;
      this.release();
      this.set({ phase: "idle" });
      this.deps.onError(
        `Recording failed: ${(error as Error)?.message || error}`,
      );
      return;
    }
    this.set({ phase: "recording", pane, started: this.now() });
    const minutes = Math.round(this.maxSeconds / 60);
    this.timer = (this.deps.setTimer || setTimeout)(
      () =>
        this.stop(
          `Dictation stops after ${minutes} minute${minutes === 1 ? "" : "s"}; the recording so far is transcribed.`,
        ),
      this.maxSeconds * 1000,
    );
  }
  /** Ends the recording; it is then uploaded and transcribed. */
  stop(notice = "") {
    if (this.state.phase !== "recording" || !this.recorder) return;
    const { pane, started } = this.state;
    this.notice = notice;
    this.clearTimer();
    this.set({ phase: "transcribing", pane, elapsed: Math.max(0, this.now() - started) });
    try {
      this.recorder.stop();
    } catch {
      void this.finish(this.run, pane, this.recorder);
      return;
    }
    // The recorder keeps what it has; the microphone goes off at once.
    stopTracks(this.stream);
  }
  /** Drops the recording or transcription in progress; nothing is pasted.
   * A transcription the server already started finishes there unused. */
  cancel() {
    if (this.state.phase === "idle") return;
    this.run++;
    const recorder = this.recorder;
    this.release();
    if (recorder && recorder.state !== "inactive") {
      try {
        recorder.stop();
      } catch {}
    }
    this.abort?.abort();
    this.abort = null;
    this.set({ phase: "idle" });
  }
  async finish(run: number, pane: number, recorder: RecorderLike) {
    if (run !== this.run) return;
    const chunks = this.chunks;
    const type = recorder.mimeType || chunks[0]?.type || "";
    this.release();
    const fail = (message: string) => {
      this.abort = null;
      this.set({ phase: "idle" });
      this.deps.onError(message);
    };
    const name = clipName(type);
    if (!name)
      return fail(`This browser records ${type || "an unknown format"}, which cannot be transcribed.`);
    const clip = new Blob(chunks, { type });
    if (!clip.size) return fail("Nothing was recorded.");
    if (clip.size > this.maxBytes)
      return fail("The recording is larger than OpenAI's 25 MB limit; record a shorter clip.");
    if (this.notice) this.deps.onNotice(this.notice);
    // A recorder that stopped by itself (the microphone went away) was not
    // stopped through `stop`.
    if (this.state.phase !== "transcribing")
      this.set({
        phase: "transcribing",
        pane,
        elapsed:
          this.state.phase === "recording" ? Math.max(0, this.now() - this.state.started) : 0,
      });
    const abort = new AbortController();
    this.abort = abort;
    try {
      const path = await this.deps.upload(
        { name, size: clip.size, slice: (start, end) => clip.slice(start, end) },
        abort.signal,
      );
      // Cancelled once the clip was uploaded: it is removed unsent.
      if (run !== this.run) return this.deps.discard(path);
      const text = dictationText(await this.deps.transcribe(path, abort.signal));
      if (run !== this.run) return;
      this.abort = null;
      this.set({ phase: "idle" });
      if (!text) {
        this.deps.onNotice("No speech was recognised in the recording.");
        return;
      }
      const problem = this.deps.paste(pane, text);
      if (problem) this.deps.onError(problem);
    } catch (error) {
      if (run !== this.run) return;
      fail(`Dictation failed: ${(error as Error)?.message || error}`);
    }
  }
}
