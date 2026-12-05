// The React side of dictation (dictation.ts): the bridge's status, one
// recording at a time with Escape to cancel, the microphone button of a
// terminal's header and of the touch key bar, and the read-only status in
// Settings. Nothing here handles the OpenAI key: it stays on the server.
import { useCallback, useEffect, useRef, useState } from "react";
import { Icon } from "./status";
import {
  Dictation,
  commandLine,
  formatElapsed,
  readDictationStatus,
  transcribe,
  type ClipFile,
  type DictationState,
  type DictationStatus,
  type RecorderLike,
} from "./dictation";

/** Whether this browser can record audio from a microphone at all (a
 * secure context with MediaRecorder and getUserMedia). */
export function recordingSupported(): boolean {
  return (
    typeof window !== "undefined" &&
    typeof (window as any).MediaRecorder === "function" &&
    typeof navigator !== "undefined" &&
    typeof navigator.mediaDevices?.getUserMedia === "function"
  );
}

export type DictationControl = {
  /** The bridge's answer, when it offers dictation. */
  status: DictationStatus | null;
  /** Whether a microphone is shown. */
  available: boolean;
  /** Why it is not, when the bridge offers dictation. */
  reason: string;
  state: DictationState;
  /** Starts recording for a terminal, stops a recording, or cancels while
   * the microphone is being asked for. */
  toggle: (pane: number) => void;
  cancel: () => void;
  /** Asks the bridge for the status again. */
  refresh: () => void;
};

/** How often the status is asked for again: a key file fixed (or broken)
 * on the server changes nothing in the configuration's revision. */
const STATUS_REFRESH_MS = 60_000;

/**
 * Dictation for this window. `rpc` is null when the bridge does not offer
 * dictation (API minor 14) or the connection is down; the status is asked
 * for again whenever `revision` (the user configuration's) changes, every
 * minute, and on `refresh`. `upload` sends a clip with the stream's upload
 * requests and resolves with its path on the server; `paste` pastes into a
 * terminal.
 */
export function useDictation(options: {
  rpc: ((method: string, params?: any) => Promise<any>) | null;
  revision: string;
  uploadUnavailable: string | null;
  upload: (file: ClipFile, signal: AbortSignal) => Promise<string>;
  paste: (pane: number, text: string) => string | null;
  onError: (message: string) => void;
  onNotice: (message: string) => void;
}): DictationControl {
  const latest = useRef(options);
  latest.current = options;
  const [status, setStatus] = useState<DictationStatus | null>(null);
  const [state, setState] = useState<DictationState>({ phase: "idle" });
  const [asked, setAsked] = useState(0);
  const refresh = useCallback(() => setAsked((n) => n + 1), []);
  const controller = useRef<Dictation | null>(null);
  if (!controller.current)
    controller.current = new Dictation({
      getUserMedia: () =>
        navigator.mediaDevices.getUserMedia({ audio: true, video: false }),
      createRecorder: (stream, type) =>
        new MediaRecorder(
          stream as MediaStream,
          type ? { mimeType: type } : undefined,
        ) as unknown as RecorderLike,
      isTypeSupported: (type) => MediaRecorder.isTypeSupported(type),
      upload: (file, signal) => latest.current.upload(file, signal),
      transcribe: (path, signal) => {
        const rpc = latest.current.rpc;
        return rpc
          ? transcribe(rpc, path, { signal })
          : Promise.reject(Error("The connection closed."));
      },
      discard: (path) =>
        void latest.current.rpc?.("dictation_discard", { path }).catch(() => {}),
      paste: (pane, text) => latest.current.paste(pane, text),
      onState: setState,
      onError: (message) => latest.current.onError(message),
      onNotice: (message) => latest.current.onNotice(message),
    });
  const { rpc, revision } = options;
  const offered = !!rpc;
  useEffect(() => {
    if (!offered) {
      setStatus(null);
      return;
    }
    let current = true;
    const load = () =>
      latest.current
        .rpc?.("dictation_status")
        .then((value) => {
          if (current) setStatus(readDictationStatus(value));
        })
        // A failed request keeps what was known (a recording goes on); the
        // next one asks again.
        .catch(() => {});
    load();
    const timer = setInterval(load, STATUS_REFRESH_MS);
    return () => {
      current = false;
      clearInterval(timer);
    };
  }, [offered, revision, asked]);
  const dictation = controller.current;
  if (status) {
    dictation.deps.maxSeconds = status.maxSeconds;
    dictation.deps.maxBytes = status.maxBytes;
  }
  const reason = !status
    ? ""
    : !status.available
      ? status.reason
      : options.uploadUnavailable
        ? `Dictation sends the recording as an upload: ${options.uploadUnavailable}`
        : !recordingSupported()
          ? "This browser cannot record audio here (it needs MediaRecorder and microphone access over HTTPS)."
          : "";
  const available = !!status?.available && !reason;
  // Losing the connection or the configuration ends a recording.
  useEffect(() => {
    if (!available) dictation.cancel();
  }, [available, dictation]);
  useEffect(() => () => dictation.cancel(), [dictation]);
  // Escape cancels while recording or transcribing, before the terminal
  // (or anything else) sees it.
  const busy = state.phase !== "idle";
  useEffect(() => {
    if (!busy) return;
    const handler = (event: KeyboardEvent) => {
      if (
        event.key !== "Escape" ||
        event.ctrlKey ||
        event.altKey ||
        event.metaKey ||
        event.isComposing
      )
        return;
      event.preventDefault();
      event.stopImmediatePropagation();
      dictation.cancel();
      latest.current.onNotice("Dictation cancelled");
    };
    window.addEventListener("keydown", handler, true);
    return () => window.removeEventListener("keydown", handler, true);
  }, [busy, dictation]);
  return {
    status,
    available,
    reason,
    state,
    toggle: (pane) => {
      if (available || state.phase !== "idle") dictation.toggle(pane);
      else if (reason) latest.current.onError(reason);
    },
    cancel: () => dictation.cancel(),
    refresh,
  };
}

/** Re-renders every half second while `on`, for a running clock. */
function useTicking(on: boolean) {
  const [, setTick] = useState(0);
  useEffect(() => {
    if (!on) return;
    const timer = setInterval(() => setTick((n) => n + 1), 500);
    return () => clearInterval(timer);
  }, [on]);
}

/** The microphone of a terminal's header (and of the touch key bar):
 * idle, a microphone; recording, a red dot with the elapsed time (a click
 * stops and transcribes); transcribing, a spinner. A recording for another
 * terminal shows here as busy. */
export function DictationButton({
  control,
  pane,
  label,
  className = "icon-btn",
}: {
  control: DictationControl;
  pane: number;
  /** The terminal's name, for the button's label. */
  label: string;
  className?: string;
}) {
  const { state } = control;
  const mine = state.phase !== "idle" && state.pane === pane;
  const elsewhere = state.phase !== "idle" && !mine;
  useTicking(mine && state.phase === "recording");
  if (!control.available && state.phase === "idle") return null;
  const phase = mine ? state.phase : "idle";
  const title =
    phase === "recording"
      ? "Stop and transcribe (Ctrl-B m); Escape cancels"
      : phase === "transcribing"
        ? "Transcribing… (Escape cancels)"
        : phase === "starting"
          ? "Waiting for the microphone… (click again to cancel)"
          : elsewhere
            ? "Dictating into another terminal"
            : "Dictate into this terminal (Ctrl-B m): the recording is sent to OpenAI and the text pasted without Enter";
  return (
    <button
      type="button"
      className={`${className} dictation-btn`}
      data-dictation={phase}
      title={title}
      aria-label={
        phase === "recording"
          ? `Stop dictating into ${label}`
          : phase === "transcribing"
            ? `Transcribing for ${label}`
            : `Dictate into ${label}`
      }
      aria-pressed={phase === "recording"}
      disabled={elsewhere || phase === "transcribing"}
      onPointerDown={(event) => event.preventDefault()}
      onMouseDown={(event) => event.preventDefault()}
      onClick={(event) => {
        event.stopPropagation();
        control.toggle(pane);
      }}
    >
      {phase === "recording" && state.phase === "recording" ? (
        <>
          <span className="dictation-dot" aria-hidden />
          <span className="dictation-time">
            {formatElapsed(Date.now() - state.started)}
          </span>
        </>
      ) : phase === "transcribing" ? (
        <Icon name="loader-circle" size="sm" className="spin" />
      ) : (
        <Icon name="mic" size="sm" />
      )}
    </button>
  );
}

/** Settings → Dictation: whether dictation is on, and why not. Read-only:
 * the key and the model are configured on the server only. */
export function DictationSettings({ control }: { control: DictationControl }) {
  const { status, refresh } = control;
  // Opening this section asks again: the key settings may have just changed.
  useEffect(() => refresh(), [refresh]);
  return (
    <>
      <h3>Dictation</h3>
      {!status ? (
        <p className="setting-hint">
          This server's kelpmux web-bridge does not offer dictation. Install
          matching KelpMux versions to use it.
        </p>
      ) : control.available ? (
        <p className="setting-hint">
          On. Each terminal's header has a microphone, and{" "}
          <kbd>Ctrl-B m</kbd> starts and stops a recording for the focused
          terminal (Escape cancels). The transcript is pasted into the
          terminal without Enter, so you can check it first.
        </p>
      ) : !status.keySource ? (
        // Not set up: no error, only how to turn it on.
        <p className="setting-hint" data-dictation-reason>
          Off. To turn it on, keep an OpenAI API key encrypted (with SOPS,
          for instance) and name the command that prints it as{" "}
          <span className="mono">openai_key_command</span>, or put the key
          in a file only you can read (
          <span className="mono">chmod 600</span>) and name that file as{" "}
          <span className="mono">openai_key_file</span>, under{" "}
          <span className="mono">[dictation]</span> in the KelpMux
          configuration file.
        </p>
      ) : (
        <div className="notice error" role="alert" data-dictation-reason>
          {control.reason}
        </div>
      )}
      {status && (
        <dl className="info-list">
          <dt>Service</dt>
          <dd>OpenAI speech to text</dd>
          <dt>Model</dt>
          <dd className="mono">{status.model || "—"}</dd>
          <dt>Language</dt>
          <dd>{status.language || "Detected"}</dd>
          {status.keySource === "command" && status.keyCommand ? (
            <>
              <dt>Key command</dt>
              <dd className="mono" data-dictation-key>
                {commandLine(status.keyCommand)}
              </dd>
            </>
          ) : (
            <>
              <dt>Key file</dt>
              <dd className="mono" data-dictation-key>
                {status.keyFile || "Not set"}
              </dd>
            </>
          )}
          <dt>Longest recording</dt>
          <dd>{Math.round(status.maxSeconds / 60)} minutes, 25 MB</dd>
        </dl>
      )}
      <p className="setting-hint">
        The recording is uploaded to the server over this SSH connection, and
        the server sends it to OpenAI to be transcribed: your voice leaves the
        server for OpenAI. The API key stays on the server; set it, the model
        and the language in <span className="mono">[dictation]</span> of the
        KelpMux configuration file (<span className="mono">kelpmux config
        path</span>).
      </p>
    </>
  );
}
