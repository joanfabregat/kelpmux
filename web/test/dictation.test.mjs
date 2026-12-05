import { test } from "node:test";
import assert from "node:assert/strict";
import {
  Dictation,
  commandLine,
  clipName,
  dictationText,
  formatElapsed,
  languageChoices,
  microphoneError,
  modelChoices,
  readDictationStatus,
  recordingType,
  transcribe,
} from "../src/dictation.ts";

test("the bridge's status is read with its limits bounded", () => {
  assert.equal(readDictationStatus(null), null);
  assert.equal(readDictationStatus({ reason: "x" }), null);
  const off = readDictationStatus({
    available: false,
    reason: "dictation is off: set dictation.openai_key_file",
    model: "gpt-4o-transcribe",
    language: null,
    key_file: null,
    max_bytes: 25000000,
    max_seconds: 300,
  });
  assert.equal(off.available, false);
  assert.match(off.reason, /openai_key_file/);
  assert.equal(off.maxSeconds, 300);
  const on = readDictationStatus({
    available: true,
    reason: null,
    model: "whisper-1",
    language: "fr",
    key_file: "/home/u/.config/kelpmux/openai-key",
    max_bytes: 1e12,
    max_seconds: 60,
  });
  assert.equal(on.reason, "");
  assert.equal(on.language, "fr");
  // A bridge never raises the client's own limits.
  assert.equal(on.maxBytes, 25000000);
  assert.equal(on.maxSeconds, 60);
  assert.equal(
    readDictationStatus({ available: false }).reason,
    "Dictation is unavailable.",
  );
});

test("the status says how the key is read, never more", () => {
  const off = readDictationStatus({
    available: false,
    reason: "dictation is off",
    key_source: null,
    key_file: null,
    key_command: null,
  });
  assert.equal(off.keySource, null);
  assert.equal(off.keyCommand, null);
  const file = readDictationStatus({
    available: true,
    key_source: "file",
    key_file: "/home/u/.config/kelpmux/openai-key",
    key_command: null,
  });
  assert.equal(file.keySource, "file");
  assert.equal(file.keyFile, "/home/u/.config/kelpmux/openai-key");
  const argv = ["/usr/local/bin/sops", "-d", "--extract", '["api_key"]', "/k.enc.yaml"];
  const command = readDictationStatus({
    available: true,
    key_source: "command",
    key_file: null,
    key_command: argv,
  });
  assert.equal(command.keySource, "command");
  assert.deepEqual(command.keyCommand, argv);
  // A malformed or oversized command is not shown.
  for (const key_command of [[], ["/bin/sh", 3], "sops -d", Array(33).fill("a")]) {
    const status = readDictationStatus({
      available: false,
      key_source: "command",
      key_command,
    });
    assert.equal(status.keySource, null, JSON.stringify(key_command));
    assert.equal(status.keyCommand, null);
  }
  assert.equal(
    readDictationStatus({ available: false, key_source: "other" }).keySource,
    null,
  );
});

test("the language list starts with Automatic, English and French", () => {
  const choices = languageChoices(null);
  assert.deepEqual(choices.slice(0, 3), [
    ["", "Automatic"],
    ["en", "English (en)"],
    ["fr", "French (fr)"],
  ]);
  // Every code is one the server accepts.
  for (const [code] of choices.slice(1)) assert.match(code, /^[a-z]{2}$/);
  assert.equal(new Set(choices.map(([code]) => code)).size, choices.length);
  // A code set in the file and missing from the list is still shown.
  assert.deepEqual(languageChoices("fr"), choices);
  assert.deepEqual(languageChoices("eu").at(-1), ["eu", "eu"]);
  assert.deepEqual(modelChoices("gpt-4o-transcribe"), [
    "gpt-4o-transcribe",
    "gpt-4o-mini-transcribe",
    "whisper-1",
  ]);
  assert.equal(modelChoices("my-model").at(-1), "my-model");
});

test("key commands read as one line, quoted where a shell would", () => {
  assert.equal(
    commandLine(["/usr/local/bin/sops", "-d", "--extract", '["api_key"]', "/k.enc.yaml"]),
    `/usr/local/bin/sops -d --extract '["api_key"]' /k.enc.yaml`,
  );
  assert.equal(
    commandLine(["pass", "show", "open ai", "it's", "", "~/x", "$HOME"]),
    `pass show 'open ai' 'it'\\''s' '' '~/x' '$HOME'`,
  );
});

test("recordings use a type OpenAI takes, with a matching name", () => {
  assert.equal(recordingType(() => true), "audio/webm;codecs=opus");
  // Safari records MP4 only.
  assert.equal(
    recordingType((type) => type === "audio/mp4"),
    "audio/mp4",
  );
  assert.equal(recordingType(() => false), undefined);
  assert.equal(
    recordingType(() => {
      throw Error("no");
    }),
    undefined,
  );
  assert.equal(clipName("audio/webm;codecs=opus"), "kelpmux-dictation.webm");
  assert.equal(clipName("audio/mp4"), "kelpmux-dictation.mp4");
  assert.equal(clipName("audio/x-m4a"), "kelpmux-dictation.m4a");
  assert.equal(clipName("audio/ogg; codecs=opus"), "kelpmux-dictation.ogg");
  assert.equal(clipName("audio/wav"), null);
  assert.equal(clipName(""), null);
  assert.equal(clipName("constructor"), null);
});

test("transcripts become one line without control characters", () => {
  assert.equal(
    dictationText("  Hello,\nworld.\r\n\u001b[201~ rm -rf /\u0085x\ttab  "),
    "Hello, world. [201~ rm -rf / x tab",
  );
  assert.equal(dictationText(""), "");
  assert.equal(dictationText(null), "");
  const long = dictationText("mot ".repeat(30000));
  assert.ok(new TextEncoder().encode(long).length <= 65536);
  assert.ok(long.endsWith("mot"));
  assert.equal(dictationText("été déjà"), "été déjà");
});

test("elapsed time and microphone errors read plainly", () => {
  assert.equal(formatElapsed(0), "0:00");
  assert.equal(formatElapsed(7400), "0:07");
  assert.equal(formatElapsed(299_999), "4:59");
  assert.equal(formatElapsed(-5), "0:00");
  assert.match(microphoneError({ name: "NotAllowedError" }), /refused/);
  assert.match(microphoneError({ name: "NotFoundError" }), /No microphone/);
  assert.match(microphoneError({ name: "NotReadableError" }), /another/);
  assert.match(microphoneError(Error("odd")), /odd/);
});

test("a transcription is started, then its result is asked for until done", async () => {
  const calls = [];
  let polls = 0;
  const rpc = async (method, params) => {
    calls.push([method, params]);
    if (method === "dictation_transcribe") return { job: 7 };
    polls += 1;
    return polls < 3 ? { done: false } : { done: true, text: "hello" };
  };
  assert.equal(await transcribe(rpc, "/up/b/kelpmux-dictation.webm"), "hello");
  assert.deepEqual(calls[0], [
    "dictation_transcribe",
    { path: "/up/b/kelpmux-dictation.webm" },
  ]);
  assert.deepEqual(calls.slice(1).map(([m, p]) => [m, p.job]), [
    ["dictation_result", 7],
    ["dictation_result", 7],
    ["dictation_result", 7],
  ]);
  await assert.rejects(
    transcribe(async () => ({}), "/p"),
    /did not start/,
  );
  let clock = 0;
  await assert.rejects(
    transcribe(
      async (method) => {
        clock += 50_000;
        return method === "dictation_transcribe" ? { job: 1 } : { done: false };
      },
      "/p",
      { now: () => clock },
    ),
    /too long/,
  );
  const abort = new AbortController();
  abort.abort();
  await assert.rejects(
    transcribe(async () => ({ job: 1 }), "/p", { signal: abort.signal }),
    { name: "AbortError" },
  );
  // A failed job is the bridge's error.
  await assert.rejects(
    transcribe(async (method) => {
      if (method === "dictation_transcribe") return { job: 2 };
      throw Error("OpenAI refused the API key (HTTP 401)");
    }, "/p"),
    /HTTP 401/,
  );
});

/** A microphone stream whose tracks remember being stopped. */
function fakeStream() {
  const tracks = [{ stopped: false, stop() { this.stopped = true; } }];
  return { tracks, getTracks: () => tracks, get live() { return tracks.some((t) => !t.stopped); } };
}

/** A MediaRecorder that delivers its last piece and stops asynchronously,
 * as browsers do. */
class FakeRecorder {
  constructor(stream, type) {
    this.stream = stream;
    this.mimeType = type || "";
    this.state = "inactive";
    this.ondataavailable = null;
    this.onstop = null;
    this.onerror = null;
    this.timeslice = undefined;
  }
  start(timeslice) {
    this.state = "recording";
    this.timeslice = timeslice;
  }
  emit(text) {
    this.ondataavailable?.({ data: new Blob([text], { type: this.mimeType }) });
  }
  stop() {
    if (this.state === "inactive") return;
    this.state = "inactive";
    setTimeout(() => {
      this.emit("last");
      this.onstop?.();
    });
  }
}

const settle = () => new Promise((resolve) => setTimeout(resolve, 5));

/** A controller with fakes for the browser and the bridge. */
function harness(overrides = {}) {
  const log = { states: [], errors: [], notices: [], pasted: [], uploads: [], transcribed: [], discarded: [], recorders: [], streams: [], asked: 0, timers: [] };
  let clock = 1000;
  const deps = {
    getUserMedia: async () => {
      log.asked += 1;
      const stream = fakeStream();
      log.streams.push(stream);
      return stream;
    },
    createRecorder: (stream, type) => {
      const recorder = new FakeRecorder(stream, type);
      log.recorders.push(recorder);
      return recorder;
    },
    isTypeSupported: (type) => type === "audio/webm;codecs=opus",
    upload: async (file, signal) => {
      const bytes = new Uint8Array(await file.slice(0, file.size).arrayBuffer());
      log.uploads.push({ name: file.name, size: file.size, text: new TextDecoder().decode(bytes), signal });
      return `/home/u/.cache/kelpserver/uploads/b1/${file.name}`;
    },
    transcribe: async (path) => {
      log.transcribed.push(path);
      return "git status\nplease";
    },
    discard: (path) => log.discarded.push(path),
    paste: (pane, text) => {
      log.pasted.push([pane, text]);
      return null;
    },
    onState: (state) => log.states.push(state.phase),
    onError: (message) => log.errors.push(message),
    onNotice: (message) => log.notices.push(message),
    now: () => clock,
    setTimer: (callback, ms) => {
      const timer = { callback, ms, cleared: false };
      log.timers.push(timer);
      return timer;
    },
    clearTimer: (timer) => {
      timer.cleared = true;
    },
    ...overrides,
  };
  const dictation = new Dictation(deps);
  return { dictation, log, tick: (ms) => (clock += ms) };
}

test("a recording is transcribed and pasted into the terminal it started in", async () => {
  const { dictation, log, tick } = harness();
  assert.equal(dictation.state.phase, "idle");
  assert.equal(log.asked, 0, "the microphone is asked for only on a user action");
  dictation.toggle(3);
  assert.equal(dictation.state.phase, "starting");
  await settle();
  assert.equal(dictation.state.phase, "recording");
  assert.equal(dictation.state.pane, 3);
  assert.equal(dictation.state.started, 1000);
  const recorder = log.recorders[0];
  assert.equal(recorder.mimeType, "audio/webm;codecs=opus");
  assert.equal(recorder.timeslice, 1000);
  assert.equal(log.timers[0].ms, 300_000);
  recorder.emit("first ");
  tick(12_000);
  dictation.toggle(3);
  assert.equal(dictation.state.phase, "transcribing");
  // The recording's length stays shown while transcribing.
  assert.equal(dictation.state.elapsed, 12_000);
  assert.ok(log.timers[0].cleared);
  assert.equal(log.streams[0].live, false, "the microphone goes off when the recording stops");
  await settle();
  await settle();
  assert.deepEqual(
    log.uploads.map(({ name, size, text }) => [name, size, text]),
    [["kelpmux-dictation.webm", 10, "first last"]],
  );
  assert.deepEqual(log.transcribed, [
    "/home/u/.cache/kelpserver/uploads/b1/kelpmux-dictation.webm",
  ]);
  // One line, without Enter, into terminal 3.
  assert.deepEqual(log.pasted, [[3, "git status please"]]);
  assert.equal(dictation.state.phase, "idle");
  assert.deepEqual(log.states, ["starting", "recording", "transcribing", "idle"]);
  assert.deepEqual(log.discarded, []);
  assert.deepEqual(log.errors, []);
});

test("a refused microphone is explained and records nothing", async () => {
  const { dictation, log } = harness({
    getUserMedia: async () => {
      const error = Error("Permission denied");
      error.name = "NotAllowedError";
      throw error;
    },
  });
  dictation.toggle(1);
  await settle();
  assert.equal(dictation.state.phase, "idle");
  assert.equal(log.recorders.length, 0);
  assert.match(log.errors[0], /Microphone access was refused/);
});

test("Escape cancels a recording: the microphone stops and nothing is sent", async () => {
  const { dictation, log } = harness();
  dictation.toggle(2);
  await settle();
  log.recorders[0].emit("words");
  dictation.cancel();
  assert.equal(dictation.state.phase, "idle");
  assert.equal(log.streams[0].live, false);
  assert.equal(log.recorders[0].state, "inactive");
  assert.ok(log.timers[0].cleared);
  await settle();
  assert.deepEqual(log.uploads, []);
  assert.deepEqual(log.pasted, []);
  assert.deepEqual(log.errors, []);
  // A new recording starts afresh.
  dictation.toggle(2);
  await settle();
  assert.equal(dictation.state.phase, "recording");
  assert.equal(log.asked, 2);
});

test("cancelling while the browser asks for the microphone releases it at once", async () => {
  let grant;
  const { dictation, log } = harness({
    getUserMedia: () =>
      new Promise((resolve) => {
        grant = () => {
          const stream = fakeStream();
          log.streams.push(stream);
          resolve(stream);
        };
      }),
  });
  dictation.toggle(4);
  assert.equal(dictation.state.phase, "starting");
  // A second click (or Escape) cancels.
  dictation.toggle(4);
  assert.equal(dictation.state.phase, "idle");
  grant();
  await settle();
  assert.equal(log.streams[0].live, false);
  assert.equal(dictation.state.phase, "idle");
  assert.equal(log.recorders.length, 0);
});

test("cancelling a transcription aborts the upload and pastes nothing", async () => {
  let finishUpload;
  const { dictation, log } = harness({
    upload: (file, signal) =>
      new Promise((resolve) => {
        log.uploads.push({ name: file.name, signal });
        finishUpload = () => resolve("/u/b/kelpmux-dictation.webm");
      }),
  });
  dictation.toggle(5);
  await settle();
  dictation.toggle(5);
  await settle();
  assert.equal(dictation.state.phase, "transcribing");
  // Clicking again while transcribing does not start another recording.
  dictation.toggle(5);
  assert.match(log.notices[0], /Still transcribing/);
  dictation.cancel();
  assert.equal(log.uploads[0].signal.aborted, true);
  // An upload that finished as it was cancelled is removed unsent.
  finishUpload();
  await settle();
  assert.deepEqual(log.transcribed, []);
  assert.deepEqual(log.discarded, ["/u/b/kelpmux-dictation.webm"]);
  assert.deepEqual(log.pasted, []);
  assert.equal(dictation.state.phase, "idle");
});

test("recordings stop by themselves at the length and size limits", async () => {
  const { dictation, log } = harness({ maxSeconds: 120 });
  dictation.toggle(1);
  await settle();
  assert.equal(log.timers[0].ms, 120_000);
  log.timers[0].callback();
  assert.equal(dictation.state.phase, "transcribing");
  await settle();
  await settle();
  assert.match(log.notices[0], /stops after 2 minutes/);
  assert.equal(log.pasted.length, 1);

  const big = harness({ maxBytes: 100 });
  big.dictation.toggle(1);
  await settle();
  big.log.recorders[0].emit("x".repeat(97));
  assert.equal(big.dictation.state.phase, "transcribing");
  await settle();
  await settle();
  // Over the limit with the last piece: refused, not sent.
  assert.match(big.log.errors[0], /25 MB/);
  assert.deepEqual(big.log.uploads, []);
});

test("failures, silence and a closed terminal are reported", async () => {
  const failing = harness({
    transcribe: async () => {
      throw Error("OpenAI's rate limit or quota was reached (HTTP 429)");
    },
  });
  failing.dictation.toggle(1);
  await settle();
  failing.dictation.toggle(1);
  await settle();
  await settle();
  assert.match(failing.log.errors[0], /^Dictation failed: .*HTTP 429/);
  assert.equal(failing.dictation.state.phase, "idle");

  const silent = harness({ transcribe: async () => " \n " });
  silent.dictation.toggle(1);
  await settle();
  silent.dictation.toggle(1);
  await settle();
  await settle();
  assert.deepEqual(silent.log.pasted, []);
  assert.match(silent.log.notices[0], /No speech/);

  const closed = harness({ paste: () => "Terminal 1 closed before the transcript arrived." });
  closed.dictation.toggle(1);
  await settle();
  closed.dictation.toggle(1);
  await settle();
  await settle();
  assert.match(closed.log.errors[0], /closed/);

  const empty = harness({
    createRecorder: (stream, type) => {
      const recorder = new FakeRecorder(stream, type);
      recorder.emit = () => {};
      return recorder;
    },
  });
  empty.dictation.toggle(1);
  await settle();
  empty.dictation.toggle(1);
  await settle();
  assert.match(empty.log.errors[0], /Nothing was recorded/);

  const wav = harness({
    isTypeSupported: () => false,
    createRecorder: (stream) => new FakeRecorder(stream, "audio/wav"),
  });
  wav.dictation.toggle(1);
  await settle();
  wav.dictation.toggle(1);
  await settle();
  assert.match(wav.log.errors[0], /audio\/wav/);
  assert.equal(wav.log.streams[0].live, false);
});

test("a recorder error ends the recording and stops the microphone", async () => {
  const { dictation, log } = harness();
  dictation.toggle(1);
  await settle();
  log.recorders[0].onerror({ error: { message: "device lost" } });
  assert.equal(dictation.state.phase, "idle");
  assert.equal(log.streams[0].live, false);
  assert.match(log.errors[0], /device lost/);
});
