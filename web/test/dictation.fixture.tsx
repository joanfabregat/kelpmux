// Dictation as main.tsx wires it (Dictation.tsx: the microphone in two
// terminals' headers and on the touch key bar, Settings → Dictation and
// the toasts), against a fake bridge (test/dictation.mjs). Nothing reaches
// OpenAI: the fake `dictation_*` methods answer as the bridge does.
// `?status=off|bad|on|command` sets the bridge's status (`config_set`
// changes its language and model); `?fail=1` makes the
// transcription fail as OpenAI refusing the key does; `?deny=1` refuses
// the microphone. The page records in `window`: `calls` (bridge requests),
// `uploads` (name, size and first bytes of each clip), `pasted` ([pane,
// text]), `streams` (every microphone stream handed out) and `micRequests`.
import React from "react";
import { createRoot } from "react-dom/client";
import { DictationButton, DictationSettings, useDictation } from "../src/Dictation";
import { KeyBar } from "../src/Mobile";
import { ToastProvider, useToast } from "../src/Toast";
import { interfaceVariables, themeVariables } from "../src/appearance";
import "../src/styles/base.css";
import "../src/styles/shell.css";
import "../src/styles/dialogs.css";
import "../src/styles/kelpmux.css";
import "../src/styles/mobile.css";
import "../src/styles/files.css";
import "../src/styles/tabs.css";
import "../src/styles/dictation.css";

const query = new URLSearchParams(location.search);
const root = document.documentElement;
const mode = query.get("mode") === "light" ? "light" : "dark";
root.dataset.mode = mode;
for (const [key, value] of Object.entries({
  ...themeVariables("black", mode),
  ...interfaceVariables("black", mode),
}))
  root.style.setProperty(key, value);

const w = window as any;
w.calls = [];
w.uploads = [];
w.pasted = [];
w.streams = [];
w.micRequests = 0;
const devices = navigator.mediaDevices;
if (devices?.getUserMedia) {
  const real = devices.getUserMedia.bind(devices);
  devices.getUserMedia = async (constraints) => {
    w.micRequests += 1;
    if (query.get("deny")) {
      const error = Error("Permission denied");
      error.name = "NotAllowedError";
      throw error;
    }
    const stream = await real(constraints);
    w.streams.push(stream);
    return stream;
  };
}
w.liveTracks = () =>
  w.streams
    .flatMap((stream: MediaStream) => stream.getTracks())
    .filter((track: MediaStreamTrack) => track.readyState === "live").length;

const keyFile = "/home/you/.config/kelpmux/openai-key";
const statuses: Record<string, any> = {
  off: {
    available: false,
    reason:
      "dictation is off: set dictation.openai_key_file or dictation.openai_key_command in the KelpMux configuration (kelpmux config path)",
    provider: "openai",
    key_source: null,
    key_file: null,
    key_command: null,
    model: "gpt-4o-transcribe",
    language: null,
    max_bytes: 25000000,
    max_seconds: 300,
  },
  bad: {
    available: false,
    reason: `the OpenAI key file ${keyFile} is open to other users (mode 0644); make it private with chmod 600`,
    provider: "openai",
    key_source: "file",
    key_file: keyFile,
    key_command: null,
    model: "gpt-4o-transcribe",
    language: "en",
    max_bytes: 25000000,
    max_seconds: 300,
  },
  on: {
    available: true,
    reason: null,
    provider: "openai",
    key_source: "file",
    key_file: keyFile,
    key_command: null,
    model: "gpt-4o-mini-transcribe",
    language: "en",
    max_bytes: 25000000,
    max_seconds: 300,
  },
  // The key decrypted by a command: the status names the command only.
  command: {
    available: true,
    reason: null,
    provider: "openai",
    key_source: "command",
    key_file: null,
    key_command: [
      "/usr/local/bin/sops",
      "--decrypt",
      "--extract",
      '["api_key"]',
      "/home/you/.config/kelpmux/openai-key.enc.yaml",
    ],
    model: "gpt-4o-transcribe",
    language: null,
    max_bytes: 25000000,
    max_seconds: 300,
  },
};
const status = statuses[query.get("status") || "on"];
let job = 0;
const polls = new Map<number, number>();
const pause = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
async function rpc(method: string, params: any = {}) {
  w.calls.push([method, params]);
  await pause(20);
  switch (method) {
    case "dictation_status":
      return status;
    case "dictation_transcribe":
      if (!params.path?.endsWith("/kelpmux-dictation.webm"))
        throw Error("the recording's path is not a dictation upload");
      job += 1;
      polls.set(job, 0);
      return { job };
    case "dictation_result": {
      const seen = (polls.get(params.job) ?? 0) + 1;
      polls.set(params.job, seen);
      // The bridge answers `done: false` after a while; then the text.
      if (seen < 3) {
        await pause(150);
        return { done: false };
      }
      if (query.get("fail"))
        throw Error(
          "OpenAI refused the API key (HTTP 401): check the key in the file dictation.openai_key_file names",
        );
      return { done: true, text: "  git status\nplease " };
    }
    case "dictation_discard":
      return {};
  }
  throw Error(`unknown method ${method}`);
}
async function upload(file: any, signal: AbortSignal) {
  const bytes = new Uint8Array(await file.slice(0, file.size).arrayBuffer());
  await pause(50);
  if (signal.aborted) throw Error("aborted");
  w.uploads.push({
    name: file.name,
    size: file.size,
    head: Array.from(bytes.slice(0, 4)),
  });
  return `/home/joan/.cache/kelpserver/uploads/batch-1/${file.name}`;
}

// `config_set` as the bridge answers it for the dictation keys: the
// language is two lowercase letters or empty, the status follows.
async function save(changes: Record<string, string | string[]>) {
  w.calls.push(["config_set", { changes }]);
  await pause(20);
  const [[key, value]] = Object.entries(changes);
  if (key === "dictation.language") {
    if (typeof value !== "string" || !/^([a-z]{2})?$/.test(value))
      return {
        saved: false,
        errors: [
          {
            key,
            line: 1,
            column: 1,
            message:
              "`dictation.language` must be a two-letter ISO 639-1 code in lowercase, such as \"en\", or empty",
          },
        ],
        config: null,
      };
    status.language = value || null;
  } else if (key === "dictation.model") status.model = value;
  else throw Error(`\`${key}\` cannot be changed here`);
  return { saved: true, errors: [], config: null };
}

const panes = [
  { id: 1, number: 1, title: "shell" },
  { id: 2, number: 2, title: "codex" },
];
function App() {
  const toast = useToast();
  const dictation = useDictation({
    rpc,
    revision: "1",
    uploadUnavailable: null,
    upload,
    paste: (pane, text) => {
      w.pasted.push([pane, text]);
      toast(`Dictated into terminal ${pane}`, { key: "dictation" });
      return null;
    },
    onError: (message) => toast(message, { tone: "error", key: "dictation" }),
    onNotice: (message) => toast(message, { key: "dictation" }),
  });
  return (
    <div className="dictation-fixture">
      {panes.map((pane) => (
        <section
          key={pane.id}
          className="grid-pane first-row selected"
          data-pane={pane.id}
        >
          <header>
            <span className="grid-title">{pane.title}</span>
            <div className="pane-actions">
              <DictationButton
                control={dictation}
                pane={pane.id}
                label={pane.title}
              />
            </div>
          </header>
        </section>
      ))}
      <KeyBar
        ctrl={false}
        prefix={false}
        input={false}
        onKey={() => {}}
        onToggleKeyboard={() => {}}
        dictation={
          <DictationButton
            control={dictation}
            pane={1}
            label="shell"
            className="key-bar-key key-bar-dictation"
          />
        }
      />
      <section className="modal config-modal" data-settings>
        <DictationSettings control={dictation} save={save} />
      </section>
    </div>
  );
}
createRoot(document.getElementById("root")!).render(
  <ToastProvider>
    <App />
  </ToastProvider>,
);
w.fixtureReady = true;
