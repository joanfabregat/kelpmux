//! Dictation in the web client: speech to text with OpenAI's transcription
//! API, as the bridge's user, so the API key never reaches the browser or
//! the web relay.
//!
//! # The clip
//!
//! The browser records a clip and uploads it with KelpServer's ordinary
//! upload stream requests (the same transport as files dropped onto a
//! terminal), into a private batch folder of the server's upload folder,
//! named `kelpmux-dictation.<webm|mp4|m4a|ogg>`. `dictation_transcribe`
//! then names that file. [`take_clip`] accepts only such a file: a regular
//! file with one link, owned by this user, in a folder owned by this user
//! with no permissions for group or others, opened without following a
//! symbolic link at either level and without blocking. It reads the file
//! into memory (at most [`MAX_CLIP_BYTES`], OpenAI's file limit) and
//! removes it at once, with its batch folder when that is left empty, so
//! the audio stays on disk only between the upload and this request.
//!
//! # The key
//!
//! `[dictation]` in `config.toml` names the key file
//! (`user_config::DictationSettings`). [`read_key`] reads it for each
//! transcription, and only when it is a regular file (not a symbolic link)
//! owned by this user with no permissions for group or others. The key is
//! sent to OpenAI's API only, over HTTPS with certificate verification and
//! never through a proxy; it is never returned, logged or written, and
//! errors never quote it (OpenAI's own messages are filtered, see
//! [`answer`]).
//!
//! # Transcribing
//!
//! One transcription per bridge runs at a time, on a thread of its own, as
//! one `multipart/form-data` request ([`form`]) limited to [`TIMEOUT`].
//! `dictation_transcribe` answers at once with a job number;
//! `dictation_result` answers when the job is done, or after [`WAIT`] with
//! `{"done": false}`, so the browser's request timeout never cuts a long
//! transcription short.
use super::user_config::DictationSettings;
use crate::Result;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    ffi::CString,
    fs::{File, OpenOptions},
    io::Read,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::{Component, Path},
    sync::{Arc, Condvar, Mutex},
    thread,
    time::Duration,
};

/// OpenAI's transcription endpoint.
const ENDPOINT: &str = "https://api.openai.com/v1/audio/transcriptions";
/// Largest clip, in bytes: OpenAI's file limit (25 MB).
pub const MAX_CLIP_BYTES: u64 = 25_000_000;
/// Longest clip the web client records, in seconds.
pub const MAX_CLIP_SECONDS: u64 = 300;
/// How long one transcription may take, sending the clip included.
pub const TIMEOUT: Duration = Duration::from_secs(60);
/// How long `dictation_result` waits for a running transcription.
pub const WAIT: Duration = Duration::from_secs(10);
/// The name the web client gives a clip, before its extension.
pub const CLIP_STEM: &str = "kelpmux-dictation";
/// Clip extensions and the content type each is sent to OpenAI with:
/// Chrome and Firefox record WebM, Safari MP4.
const CLIP_TYPES: &[(&str, &str)] = &[
    ("webm", "audio/webm"),
    ("mp4", "audio/mp4"),
    ("m4a", "audio/mp4"),
    ("ogg", "audio/ogg"),
];
/// Largest key file read.
const MAX_KEY_FILE: u64 = 4096;
/// Longest accepted key.
const MAX_KEY: usize = 1024;
/// Largest OpenAI answer read.
const MAX_ANSWER: u64 = 1024 * 1024;
/// Longest transcript returned, in bytes: one 64 KiB paste.
const MAX_TEXT: usize = 64 * 1024;
/// Finished transcriptions kept until their result is asked for.
const KEPT: usize = 4;
/// `dictation_result` requests waiting at once.
const MAX_WAITERS: usize = 4;

/// Where the settings come from: the live user configuration's
/// `[dictation]`, `None` when there is no configuration (dictation is off).
pub type Settings = Arc<dyn Fn() -> Option<DictationSettings> + Send + Sync>;
/// Answers a request later.
pub type Reply = Box<dyn FnOnce(std::result::Result<Value, String>) + Send>;

/// A clip read from its upload, ready to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clip {
    /// The file name sent to OpenAI (`dictation.webm`), from the extension.
    pub file_name: String,
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
}

/// Why dictation is off when no key file is configured.
fn off() -> String {
    "dictation is off: set dictation.openai_key_file in the KelpMux configuration (kelpmux config path)".into()
}

/// A key as OpenAI issues them: printable ASCII without spaces.
fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= MAX_KEY && key.bytes().all(|b| b.is_ascii_graphic())
}

fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() }
}

/// The API key from the key file, or why it cannot be used. The file must
/// be a regular file (a symbolic link is refused) owned by this user, with
/// no permissions for group or others, holding the key alone on its first
/// non-empty line. Errors name the file, never its contents.
pub fn read_key(path: &Path) -> std::result::Result<String, String> {
    let shown = path.display();
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .map_err(|error| match error.raw_os_error() {
            Some(libc::ENOENT) => format!("the OpenAI key file {shown} does not exist"),
            Some(libc::ELOOP) => {
                format!("the OpenAI key file {shown} is a symbolic link; name the file itself")
            }
            Some(libc::EACCES) => format!("the OpenAI key file {shown} cannot be read"),
            _ => format!("the OpenAI key file {shown} cannot be opened: {error}"),
        })?;
    let meta = file
        .metadata()
        .map_err(|_| format!("the OpenAI key file {shown} cannot be read"))?;
    if !meta.file_type().is_file() {
        return Err(format!("the OpenAI key file {shown} is not a regular file"));
    }
    if meta.uid() != euid() {
        return Err(format!("the OpenAI key file {shown} is not owned by you"));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(format!(
            "the OpenAI key file {shown} is open to other users (mode {:04o}); make it private with chmod 600",
            meta.mode() & 0o7777
        ));
    }
    if meta.len() > MAX_KEY_FILE {
        return Err(format!(
            "the OpenAI key file {shown} is larger than 4 KiB; it should hold the key alone"
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_KEY_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| format!("the OpenAI key file {shown} cannot be read"))?;
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| format!("the OpenAI key file {shown} is not text"))?;
    let key = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .ok_or_else(|| format!("the OpenAI key file {shown} is empty"))?;
    if !valid_key(key) {
        return Err(format!(
            "the OpenAI key file {shown} does not hold a key on its first line (printable characters without spaces)"
        ));
    }
    Ok(key.to_owned())
}

/// Whether dictation can be used with these settings: `Ok` when a key file
/// is configured and holds a usable key, else why not.
pub fn availability(settings: &DictationSettings) -> std::result::Result<(), String> {
    let path = settings.key_file.as_deref().ok_or_else(off)?;
    read_key(path).map(|_| ())
}

/// The content type of a clip extension, when it is one the web client
/// records.
fn clip_type(name: &str) -> Option<(&'static str, &'static str)> {
    let extension = name.strip_prefix(CLIP_STEM)?.strip_prefix('.')?;
    CLIP_TYPES
        .iter()
        .find(|(known, _)| *known == extension)
        .copied()
}

fn open_dir(path: &Path, follow: bool) -> std::io::Result<OwnedFd> {
    let flags = libc::O_RDONLY
        | libc::O_DIRECTORY
        | libc::O_CLOEXEC
        | if follow { 0 } else { libc::O_NOFOLLOW };
    Ok(OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(path)?
        .into())
}

fn stat_at(dir: &OwnedFd, name: &CString) -> std::io::Result<libc::stat> {
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `dir` is an open descriptor, `name` a NUL-terminated string
    // and `stat` points to writable memory of the right size.
    let result = unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: fstatat succeeded, so it filled `stat`.
    Ok(unsafe { stat.assume_init() })
}

/// Removes `name` in `dir`; failures are left to the server's retention.
fn unlink_at(dir: &OwnedFd, name: &CString, flags: libc::c_int) {
    // SAFETY: `dir` is an open descriptor and `name` NUL-terminated.
    unsafe {
        libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), flags);
    }
}

/// Reads the clip the web client uploaded to `path` and removes it, with
/// its batch folder when that is left empty. Only a file named
/// `kelpmux-dictation.<extension>` is accepted, as a regular file with one
/// link owned by this user, in a folder of this user's with no permissions
/// for group or others (a KelpServer upload batch); neither is followed
/// through a symbolic link. An empty clip or one larger than
/// [`MAX_CLIP_BYTES`] is removed and refused.
pub fn take_clip(path: &str) -> std::result::Result<Clip, String> {
    let invalid = || "the recording's path is not a dictation upload".to_owned();
    if path.is_empty()
        || path.len() > 4096
        || !path.starts_with('/')
        || path.chars().any(char::is_control)
        || path.split('/').any(|part| part == "." || part == "..")
    {
        return Err(invalid());
    }
    let path = Path::new(path);
    if !path
        .components()
        .skip(1)
        .all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(invalid());
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(invalid)?;
    let (extension, content_type) = clip_type(name).ok_or_else(invalid)?;
    let folder = path.parent().ok_or_else(invalid)?;
    let batch = folder.file_name().ok_or_else(invalid)?;
    let dir = open_dir(folder, false)
        .map_err(|_| "the recording's upload folder cannot be opened".to_owned())?;
    let dir_meta = File::from(dir.try_clone().map_err(|e| e.to_string())?)
        .metadata()
        .map_err(|e| e.to_string())?;
    if dir_meta.uid() != euid() || dir_meta.mode() & 0o077 != 0 {
        return Err("the recording's upload folder is not a private folder of yours".into());
    }
    let c_name = CString::new(name).map_err(|_| invalid())?;
    // SAFETY: `dir` is an open descriptor and `c_name` NUL-terminated; the
    // returned descriptor is owned below.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            c_name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err("the recording was not found; it may have been transcribed already".into());
    }
    // SAFETY: `fd` was just opened and is owned by nothing else.
    let file = unsafe { File::from_raw_fd(fd) };
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.file_type().is_file() || meta.uid() != euid() || meta.nlink() != 1 {
        return Err(invalid());
    }
    let remove = || {
        unlink_at(&dir, &c_name, 0);
        // The batch folder too, when it is still the one opened and empty.
        let (Some(parent), Ok(batch)) = (folder.parent(), CString::new(batch.as_bytes())) else {
            return;
        };
        let Ok(parent) = open_dir(parent, true) else {
            return;
        };
        if stat_at(&parent, &batch)
            .is_ok_and(|stat| stat.st_dev == dir_meta.dev() && stat.st_ino == dir_meta.ino())
        {
            unlink_at(&parent, &batch, libc::AT_REMOVEDIR);
        }
    };
    if meta.len() == 0 {
        remove();
        return Err("the recording is empty".into());
    }
    if meta.len() > MAX_CLIP_BYTES {
        remove();
        return Err(
            "the recording is larger than OpenAI's 25 MB limit; record a shorter clip".into(),
        );
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    let read = file.take(MAX_CLIP_BYTES + 1).read_to_end(&mut bytes);
    remove();
    read.map_err(|_| "the recording could not be read".to_owned())?;
    if bytes.len() as u64 != meta.len() {
        return Err("the recording changed while it was read".into());
    }
    Ok(Clip {
        file_name: format!("dictation.{extension}"),
        content_type,
        bytes,
    })
}

/// A random multipart boundary.
fn boundary() -> std::result::Result<String, String> {
    let mut bytes = [0u8; 16];
    // SAFETY: writes at most `bytes.len()` bytes into `bytes`.
    let n = unsafe { libc::getrandom(bytes.as_mut_ptr().cast(), bytes.len(), 0) };
    if n != bytes.len() as isize {
        return Err("no randomness available".into());
    }
    Ok(format!(
        "kelpmux-{}",
        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ))
}

/// The `multipart/form-data` body of a transcription request: the model,
/// the language when one is set, `response_format=json` and the clip. The
/// model and language were checked by `user_config` (letters, digits and
/// a few punctuation marks), the file name and content type come from a
/// fixed table, and the boundary is random, so no field can break out of
/// its part.
pub fn form(boundary: &str, settings: &DictationSettings, clip: &Clip) -> Vec<u8> {
    let mut body = Vec::with_capacity(clip.bytes.len() + 1024);
    let mut field = |name: &str, value: &str| {
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
            .as_bytes(),
        );
    };
    field("model", &settings.model);
    if let Some(language) = &settings.language {
        field("language", language);
    }
    field("response_format", "json");
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
            clip.file_name, clip.content_type
        )
        .as_bytes(),
    );
    body.extend_from_slice(&clip.bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

/// A transcript as pasted: control characters and line breaks become
/// spaces (a paste must never press Enter), runs of whitespace one space,
/// trimmed, at most one 64 KiB paste.
pub fn clean_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(MAX_TEXT));
    for word in text
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
    {
        if out.len() + usize::from(!out.is_empty()) + word.len() > MAX_TEXT {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// OpenAI's error message, without control characters, at most 300
/// characters, and without anything that looks like a key: OpenAI quotes a
/// masked part of a wrong key, so words with `sk-` or `*`, and any longer
/// word found in the key, are dropped.
fn openai_message(body: &[u8], key: &str) -> String {
    let value: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let message: String = value["error"]["message"]
        .as_str()
        .unwrap_or("")
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(300)
        .collect();
    message
        .split_whitespace()
        .map(|word| {
            let bare = word.trim_matches(|c: char| !c.is_ascii_alphanumeric());
            if word.contains("sk-") || word.contains('*') || (bare.len() >= 6 && key.contains(bare))
            {
                "[redacted]"
            } else {
                word
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The transcript of a successful answer, or what went wrong. Errors say
/// what OpenAI said (filtered by [`openai_message`]), except for a refused
/// key, whose message would quote part of it.
pub fn answer(code: u16, body: &[u8], key: &str) -> std::result::Result<String, String> {
    if (200..300).contains(&code) {
        let value: Value =
            serde_json::from_slice(body).map_err(|_| "OpenAI sent an invalid answer".to_owned())?;
        let text = value["text"]
            .as_str()
            .ok_or_else(|| "OpenAI's answer has no transcript".to_owned())?;
        return Ok(clean_text(text));
    }
    let message = openai_message(body, key);
    let detail = if message.is_empty() {
        String::new()
    } else {
        format!(": {message}")
    };
    Err(match code {
        401 => "OpenAI refused the API key (HTTP 401); check the key in dictation.openai_key_file"
            .into(),
        403 => format!("OpenAI refused the request (HTTP 403){detail}"),
        404 => format!(
            "OpenAI does not know the model or endpoint (HTTP 404){detail}; check dictation.model"
        ),
        413 => "the recording is too large for OpenAI (HTTP 413)".into(),
        429 => format!("OpenAI's rate limit or quota was reached (HTTP 429){detail}"),
        400..=499 => format!("OpenAI could not transcribe the recording (HTTP {code}){detail}"),
        500..=599 => format!("OpenAI failed (HTTP {code}){detail}; try again"),
        _ => format!("OpenAI returned HTTP {code}{detail}"),
    })
}

#[derive(Default)]
struct JobState {
    next: u64,
    running: Option<u64>,
    finished: VecDeque<(u64, std::result::Result<String, String>)>,
    waiters: usize,
}
impl JobState {
    fn take(&mut self, id: u64) -> Option<std::result::Result<String, String>> {
        let index = self.finished.iter().position(|(job, _)| *job == id)?;
        self.finished.remove(index).map(|(_, outcome)| outcome)
    }
}

#[derive(Default)]
struct Jobs {
    state: Mutex<JobState>,
    changed: Condvar,
}
impl Jobs {
    fn lock(&self) -> std::sync::MutexGuard<'_, JobState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn done(outcome: std::result::Result<String, String>) -> std::result::Result<Value, String> {
    outcome.map(|text| json!({"done": true, "text": text}))
}

/// Dictation for one bridge: its settings, the HTTPS client and the
/// running transcription.
pub struct Dictation {
    settings: Settings,
    endpoint: String,
    agent: ureq::Agent,
    jobs: Arc<Jobs>,
}
impl Dictation {
    /// Dictation with OpenAI's API: HTTPS only, certificates verified with
    /// the bundled WebPKI roots, no proxy, no redirects, [`TIMEOUT`].
    pub fn new(settings: Settings) -> Self {
        Self::with(ENDPOINT, true, settings)
    }
    /// Dictation with a local stand-in for OpenAI's API (tests).
    pub fn local(endpoint: &str, settings: Settings) -> Self {
        Self::with(endpoint, false, settings)
    }
    fn with(endpoint: &str, https_only: bool, settings: Settings) -> Self {
        use ureq::tls::{TlsConfig, TlsProvider};
        Self {
            settings,
            endpoint: endpoint.into(),
            agent: ureq::Agent::config_builder()
                .tls_config(TlsConfig::builder().provider(TlsProvider::Rustls).build())
                .https_only(https_only)
                .max_redirects(0)
                // Never a proxy from the environment: the key goes to
                // OpenAI directly.
                .proxy(None)
                .http_status_as_error(false)
                .timeout_global(Some(TIMEOUT))
                .build()
                .into(),
            jobs: Arc::default(),
        }
    }
    fn settings(&self) -> DictationSettings {
        (self.settings)().unwrap_or_default()
    }
    /// `dictation_status`: whether dictation can be used, and if not why;
    /// the model, the language and the clip limits. Never the key.
    pub fn status(&self) -> Value {
        let settings = self.settings();
        let reason = availability(&settings).err();
        json!({
            "available": reason.is_none(),
            "reason": reason,
            "provider": "openai",
            "key_file": settings.key_file,
            "model": settings.model,
            "language": settings.language,
            "max_bytes": MAX_CLIP_BYTES,
            "max_seconds": MAX_CLIP_SECONDS,
        })
    }
    /// Sends `clip` to OpenAI and returns the transcript (on the caller's
    /// thread).
    pub fn send(
        &self,
        settings: &DictationSettings,
        key: &str,
        clip: &Clip,
    ) -> std::result::Result<String, String> {
        send(&self.agent, &self.endpoint, settings, key, clip)
    }
    /// `dictation_transcribe {"path": …}`: takes the uploaded clip (see
    /// [`take_clip`]; it is removed whatever happens next), reads the key
    /// and starts the transcription on its own thread. Answers
    /// `{"job": n}` at once; one transcription runs at a time.
    pub fn transcribe(&self, p: &Value) -> Result<Value> {
        let path = p["path"].as_str().ok_or("path required")?;
        let clip = take_clip(path)?;
        let settings = self.settings();
        let key = read_key(settings.key_file.as_deref().ok_or_else(off)?)?;
        let id = {
            let mut state = self.jobs.lock();
            if state.running.is_some() {
                return Err("a transcription is already running; wait for it to finish".into());
            }
            state.next += 1;
            state.running = Some(state.next);
            state.next
        };
        let jobs = self.jobs.clone();
        let agent = self.agent.clone();
        let endpoint = self.endpoint.clone();
        thread::spawn(move || {
            let outcome = send(&agent, &endpoint, &settings, &key, &clip);
            drop(key);
            let mut state = jobs.lock();
            state.running = None;
            state.finished.push_back((id, outcome));
            while state.finished.len() > KEPT {
                state.finished.pop_front();
            }
            jobs.changed.notify_all();
        });
        Ok(json!({"job": id}))
    }
    /// `dictation_discard {"path": …}`: removes an uploaded clip that is not
    /// to be transcribed (the recording was cancelled after its upload),
    /// with the same checks as `dictation_transcribe`. Nothing is sent.
    pub fn discard(&self, p: &Value) -> Result<Value> {
        let path = p["path"].as_str().ok_or("path required")?;
        drop(take_clip(path)?);
        Ok(json!({}))
    }
    /// `dictation_result {"job": n}`: `reply` answers with `{"done": true,
    /// "text": …}` (or the transcription's error) once the job is done, or
    /// with `{"done": false}` after [`WAIT`].
    pub fn result(&self, p: &Value, reply: Reply) -> Result<()> {
        let id = p["job"]
            .as_u64()
            .filter(|id| *id > 0)
            .ok_or("job required")?;
        {
            let mut state = self.jobs.lock();
            if let Some(outcome) = state.take(id) {
                drop(state);
                reply(done(outcome));
                return Ok(());
            }
            if state.running != Some(id) {
                return Err("this transcription is no longer known; record again".into());
            }
            if state.waiters >= MAX_WAITERS {
                drop(state);
                reply(Ok(json!({"done": false})));
                return Ok(());
            }
            state.waiters += 1;
        }
        let jobs = self.jobs.clone();
        thread::spawn(move || {
            let state = jobs.lock();
            let (mut state, _) = jobs
                .changed
                .wait_timeout_while(state, WAIT, |state| state.running == Some(id))
                .unwrap_or_else(|e| e.into_inner());
            state.waiters -= 1;
            let outcome = state.take(id);
            drop(state);
            reply(outcome.map_or_else(|| Ok(json!({"done": false})), done));
        });
        Ok(())
    }
}

/// One transcription request.
fn send(
    agent: &ureq::Agent,
    endpoint: &str,
    settings: &DictationSettings,
    key: &str,
    clip: &Clip,
) -> std::result::Result<String, String> {
    let boundary = boundary()?;
    let body = form(&boundary, settings, clip);
    let response = agent
        .post(endpoint)
        .header("Authorization", format!("Bearer {key}"))
        .header(
            "Content-Type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .header("Accept", "application/json")
        .header("User-Agent", "KelpMux")
        .send(&body[..]);
    let mut response = response.map_err(|error| match error {
        ureq::Error::Timeout(_) => format!(
            "OpenAI did not answer within {} seconds; try a shorter recording or try again",
            TIMEOUT.as_secs()
        ),
        _ => "OpenAI could not be reached; check the network and try again".to_owned(),
    })?;
    let code = response.status().as_u16();
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_ANSWER + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "OpenAI's answer was interrupted".to_owned())?;
    if bytes.len() as u64 > MAX_ANSWER {
        return Err("OpenAI's answer exceeds its size limit".into());
    }
    answer(code, &bytes, key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        os::unix::fs::{PermissionsExt, symlink},
        path::PathBuf,
        sync::atomic::{AtomicU64, Ordering},
    };

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "kelpmux-dictation-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn private(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }
    const KEY: &str = "sk-test-0123456789abcdefghij";

    #[test]
    fn key_files_must_be_private_regular_files_of_this_user() {
        let temp = Temp::new();
        let off = availability(&DictationSettings::default()).unwrap_err();
        assert!(off.contains("dictation.openai_key_file"), "{off}");

        let key = temp.0.join("openai-key");
        let missing = read_key(&key).unwrap_err();
        assert!(missing.contains("does not exist"), "{missing}");

        fs::write(&key, format!("\n  {KEY}  \nsecond line\n")).unwrap();
        private(&key, 0o644);
        let open = read_key(&key).unwrap_err();
        assert!(
            open.contains("mode 0644") && open.contains("chmod 600"),
            "{open}"
        );
        private(&key, 0o640);
        assert!(read_key(&key).unwrap_err().contains("mode 0640"));
        private(&key, 0o600);
        assert_eq!(read_key(&key).unwrap(), KEY);
        private(&key, 0o400);
        assert_eq!(read_key(&key).unwrap(), KEY);
        let settings = DictationSettings {
            key_file: Some(key.clone()),
            ..DictationSettings::default()
        };
        assert_eq!(availability(&settings), Ok(()));

        // Unreadable: no read permission for its owner.
        private(&key, 0o200);
        let unreadable = read_key(&key);
        private(&key, 0o600);
        // Root reads anything; everyone else is refused.
        if euid() != 0 {
            assert!(unreadable.unwrap_err().contains("cannot be read"));
        }

        let link = temp.0.join("link");
        symlink(&key, &link).unwrap();
        let linked = read_key(&link).unwrap_err();
        assert!(linked.contains("symbolic link"), "{linked}");

        let folder = temp.0.join("folder");
        fs::create_dir(&folder).unwrap();
        private(&folder, 0o700);
        assert!(
            read_key(&folder)
                .unwrap_err()
                .contains("not a regular file")
        );

        for (contents, problem) in [
            ("", "is empty"),
            ("\n \n", "is empty"),
            ("two words\n", "does not hold a key"),
        ] {
            fs::write(&key, contents).unwrap();
            let error = read_key(&key).unwrap_err();
            assert!(error.contains(problem), "{contents:?}: {error}");
        }
        fs::write(&key, vec![b'k'; 5000]).unwrap();
        assert!(read_key(&key).unwrap_err().contains("4 KiB"));
        // No error ever quotes the file's contents.
        fs::write(&key, "sk-secret-value extra\n").unwrap();
        assert!(!read_key(&key).unwrap_err().contains("sk-secret"));
    }

    /// A clip uploaded as KelpServer does: a private batch folder holding
    /// one private file.
    fn upload(root: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let batch = root.join("batch-1");
        fs::create_dir_all(&batch).unwrap();
        private(&batch, 0o700);
        let path = batch.join(name);
        fs::write(&path, bytes).unwrap();
        private(&path, 0o600);
        path
    }

    #[test]
    fn clips_are_read_once_and_removed_with_their_batch_folder() {
        let temp = Temp::new();
        let path = upload(&temp.0, "kelpmux-dictation.webm", b"\x1a\x45\xdf\xa3audio");
        let clip = take_clip(path.to_str().unwrap()).unwrap();
        assert_eq!(clip.file_name, "dictation.webm");
        assert_eq!(clip.content_type, "audio/webm");
        assert_eq!(clip.bytes, b"\x1a\x45\xdf\xa3audio");
        assert!(!path.exists());
        assert!(
            !temp.0.join("batch-1").exists(),
            "the empty batch folder goes too"
        );
        let again = take_clip(path.to_str().unwrap()).unwrap_err();
        assert!(
            again.contains("not found") || again.contains("cannot be opened"),
            "{again}"
        );

        for (name, kind) in [
            ("kelpmux-dictation.mp4", "audio/mp4"),
            ("kelpmux-dictation.m4a", "audio/mp4"),
            ("kelpmux-dictation.ogg", "audio/ogg"),
        ] {
            let path = upload(&temp.0, name, b"x");
            assert_eq!(
                take_clip(path.to_str().unwrap()).unwrap().content_type,
                kind
            );
        }

        // A batch folder holding something else stays.
        let path = upload(&temp.0, "kelpmux-dictation.webm", b"x");
        fs::write(temp.0.join("batch-1/other"), b"keep").unwrap();
        take_clip(path.to_str().unwrap()).unwrap();
        assert!(temp.0.join("batch-1/other").exists());
        fs::remove_file(temp.0.join("batch-1/other")).unwrap();

        // Empty and oversized clips are removed and refused.
        let path = upload(&temp.0, "kelpmux-dictation.webm", b"");
        assert!(
            take_clip(path.to_str().unwrap())
                .unwrap_err()
                .contains("empty")
        );
        assert!(!path.exists());
        let path = upload(&temp.0, "kelpmux-dictation.webm", b"x");
        fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(MAX_CLIP_BYTES + 1)
            .unwrap();
        assert!(
            take_clip(path.to_str().unwrap())
                .unwrap_err()
                .contains("25 MB")
        );
        assert!(!path.exists());
    }

    #[test]
    fn only_dictation_uploads_are_taken() {
        let temp = Temp::new();
        let keep = upload(&temp.0, "notes.txt", b"keep");
        let open_folder = temp.0.join("open");
        fs::create_dir(&open_folder).unwrap();
        private(&open_folder, 0o755);
        let in_open_folder = open_folder.join("kelpmux-dictation.webm");
        fs::write(&in_open_folder, b"x").unwrap();
        let target = upload(&temp.0, "kelpmux-dictation.ogg", b"x");
        let linked = temp.0.join("batch-1/kelpmux-dictation.webm");
        symlink(&target, &linked).unwrap();
        let hard = temp.0.join("batch-1/kelpmux-dictation.mp4");
        fs::hard_link(&keep, &hard).unwrap();
        let batch_link = temp.0.join("batch-link");
        symlink(temp.0.join("batch-1"), &batch_link).unwrap();
        let wrong_type = upload(&temp.0, "kelpmux-dictation.wav", b"x");
        for path in [
            String::new(),
            "relative/kelpmux-dictation.webm".into(),
            keep.display().to_string(),
            format!(
                "{}/../batch-1/kelpmux-dictation.ogg",
                temp.0.join("batch-1").display()
            ),
            format!(
                "{}/./kelpmux-dictation.ogg",
                temp.0.join("batch-1").display()
            ),
            in_open_folder.display().to_string(),
            linked.display().to_string(),
            hard.display().to_string(),
            batch_link
                .join("kelpmux-dictation.ogg")
                .display()
                .to_string(),
            wrong_type.display().to_string(),
            "/kelpmux-dictation.webm".into(),
            format!("{}\n", target.display()),
        ] {
            assert!(take_clip(&path).is_err(), "{path:?}");
        }
        // Nothing refused was removed.
        for path in [&keep, &in_open_folder, &target, &hard, &wrong_type] {
            assert!(path.exists(), "{}", path.display());
        }
        assert!(fs::symlink_metadata(&linked).is_ok());
    }

    #[test]
    fn the_form_holds_the_settings_and_the_clip() {
        let clip = Clip {
            file_name: "dictation.webm".into(),
            content_type: "audio/webm",
            bytes: b"\x00\x01audio\r\n--".to_vec(),
        };
        let settings = DictationSettings {
            key_file: Some("/k".into()),
            model: "gpt-4o-transcribe".into(),
            language: Some("fr".into()),
        };
        let body = form("kelpmux-b", &settings, &clip);
        let mut expected = b"--kelpmux-b\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\ngpt-4o-transcribe\r\n--kelpmux-b\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\nfr\r\n--kelpmux-b\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\njson\r\n--kelpmux-b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"dictation.webm\"\r\nContent-Type: audio/webm\r\n\r\n".to_vec();
        expected.extend_from_slice(&clip.bytes);
        expected.extend_from_slice(b"\r\n--kelpmux-b--\r\n");
        assert_eq!(body, expected);
        // Without a language the model detects it: no language part.
        let body = form("b", &DictationSettings::default(), &clip);
        assert!(!String::from_utf8_lossy(&body).contains("\"language\""));
        let (a, b) = (boundary().unwrap(), boundary().unwrap());
        assert!(a.starts_with("kelpmux-") && a.len() == 40 && a != b);
    }

    #[test]
    fn answers_become_one_line_and_errors_never_quote_the_key() {
        assert_eq!(
            answer(
                200,
                br#"{"text":"  Hello,\nworld.\r\n\u001b[201~ rm -rf /\ttab  "}"#,
                KEY
            ),
            Ok("Hello, world. [201~ rm -rf / tab".into())
        );
        assert_eq!(answer(200, br#"{"text":""}"#, KEY), Ok(String::new()));
        assert!(answer(200, b"<html>", KEY).unwrap_err().contains("invalid"));
        assert!(
            answer(200, br#"{"usage":{}}"#, KEY)
                .unwrap_err()
                .contains("no transcript")
        );
        let long = "word ".repeat(20_000);
        let text = answer(200, json!({ "text": long }).to_string().as_bytes(), KEY).unwrap();
        assert!(text.len() <= MAX_TEXT && text.ends_with("word"));

        let refused = answer(
            401,
            br#"{"error":{"message":"Incorrect API key provided: sk-test-0***********ghij. You can find your API key at https://platform.openai.com/account/api-keys.","type":"invalid_request_error","code":"invalid_api_key"}}"#,
            KEY,
        )
        .unwrap_err();
        assert!(
            refused.contains("HTTP 401") && !refused.contains("sk-"),
            "{refused}"
        );
        // Any other message is shown without key-like words.
        let quoted = answer(
            400,
            format!(r#"{{"error":{{"message":"Bad key {KEY} or sk-abc***xyz or 0123456789abcdefghij."}}}}"#)
                .as_bytes(),
            KEY,
        )
        .unwrap_err();
        assert!(
            quoted.contains("HTTP 400") && quoted.contains("Bad key"),
            "{quoted}"
        );
        assert!(
            !quoted.contains("sk-") && !quoted.contains("0123456789"),
            "{quoted}"
        );
        let quota = answer(
            429,
            br#"{"error":{"message":"You exceeded your current quota.","code":"insufficient_quota"}}"#,
            KEY,
        )
        .unwrap_err();
        assert!(quota.contains("quota") && quota.contains("429"), "{quota}");
        assert!(
            answer(404, b"{}", KEY)
                .unwrap_err()
                .contains("dictation.model")
        );
        assert!(answer(503, b"", KEY).unwrap_err().contains("try again"));
        assert!(answer(413, b"", KEY).unwrap_err().contains("too large"));
        let control =
            answer(400, b"{\"error\":{\"message\":\"a\\u001b[31mb\\nc\"}}", KEY).unwrap_err();
        assert!(!control.chars().any(char::is_control), "{control:?}");
    }

    /// A request the stand-in received: its request line, headers (names in
    /// lowercase) and body.
    type Seen = (String, Vec<(String, String)>, Vec<u8>);

    /// A local stand-in for OpenAI: answers each request with `status` and
    /// `body`, and hands back what it received.
    fn fake(status: u16, body: &'static str) -> (String, std::sync::mpsc::Receiver<Seen>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!(
            "http://{}/v1/audio/transcriptions",
            listener.local_addr().unwrap()
        );
        let (sender, receiver) = std::sync::mpsc::channel();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let mut headers = Vec::new();
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    let header = header.trim_end();
                    if header.is_empty() {
                        break;
                    }
                    let (name, value) = header.split_once(':').unwrap();
                    headers.push((name.trim().to_lowercase(), value.trim().to_owned()));
                }
                let length: usize = headers
                    .iter()
                    .find(|(name, _)| name == "content-length")
                    .map_or(0, |(_, value)| value.parse().unwrap());
                let mut request = vec![0; length];
                reader.read_exact(&mut request).unwrap();
                let mut stream = stream;
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sender.send((line.trim_end().to_owned(), headers, request));
            }
        });
        (base, receiver)
    }

    #[test]
    fn transcriptions_post_the_clip_with_the_key_and_answer_by_job() {
        let temp = Temp::new();
        let key = temp.0.join("key");
        fs::write(&key, format!("{KEY}\n")).unwrap();
        private(&key, 0o600);
        let settings = DictationSettings {
            key_file: Some(key.clone()),
            model: "gpt-4o-mini-transcribe".into(),
            language: Some("en".into()),
        };
        let (endpoint, requests) = fake(200, r#"{"text":"ls -la\nnext line"}"#);
        let shared = settings.clone();
        let dictation = Dictation::local(&endpoint, Arc::new(move || Some(shared.clone())));
        let status = dictation.status();
        assert_eq!(status["available"], true, "{status}");
        assert_eq!(status["model"], "gpt-4o-mini-transcribe");
        assert_eq!(status["max_bytes"], 25_000_000);
        assert!(!status.to_string().contains(KEY));

        let path = upload(
            &temp.0,
            "kelpmux-dictation.mp4",
            b"\x00\x00\x00\x20ftypmp42",
        );
        let started = dictation
            .transcribe(&json!({"path": path.to_str().unwrap()}))
            .unwrap();
        assert!(!path.exists(), "the clip is removed once read");
        let job = started["job"].as_u64().unwrap();
        let (sender, replies) = std::sync::mpsc::channel();
        dictation
            .result(
                &json!({"job": job}),
                Box::new(move |reply| sender.send(reply).unwrap()),
            )
            .unwrap();
        let reply = replies.recv_timeout(Duration::from_secs(20)).unwrap();
        assert_eq!(reply, Ok(json!({"done": true, "text": "ls -la next line"})));

        let (line, headers, body) = requests.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(line, "POST /v1/audio/transcriptions HTTP/1.1");
        let header = |name: &str| {
            headers
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        assert_eq!(header("authorization"), format!("Bearer {KEY}"));
        let boundary = header("content-type")
            .strip_prefix("multipart/form-data; boundary=")
            .unwrap()
            .to_owned();
        let clip = Clip {
            file_name: "dictation.mp4".into(),
            content_type: "audio/mp4",
            bytes: b"\x00\x00\x00\x20ftypmp42".to_vec(),
        };
        assert_eq!(body, form(&boundary, &settings, &clip));
        // The result is delivered once.
        assert!(
            dictation
                .result(&json!({"job": job}), Box::new(|_| {}))
                .is_err()
        );
        assert!(dictation.result(&json!({}), Box::new(|_| {})).is_err());
    }

    #[test]
    fn failed_transcriptions_and_missing_keys_are_explained() {
        let temp = Temp::new();
        let key = temp.0.join("key");
        let settings = DictationSettings {
            key_file: Some(key.clone()),
            ..DictationSettings::default()
        };
        let (endpoint, _requests) = fake(
            401,
            r#"{"error":{"message":"Incorrect API key provided: sk-test-0***ghij.","code":"invalid_api_key"}}"#,
        );
        let shared = settings.clone();
        let dictation = Dictation::local(&endpoint, Arc::new(move || Some(shared.clone())));
        // No key file yet: unavailable, and a clip sent anyway is removed.
        let status = dictation.status();
        assert_eq!(status["available"], false);
        assert!(
            status["reason"]
                .as_str()
                .unwrap()
                .contains("does not exist")
        );
        let path = upload(&temp.0, "kelpmux-dictation.webm", b"x");
        let error = dictation
            .transcribe(&json!({"path": path.to_str().unwrap()}))
            .unwrap_err()
            .to_string();
        assert!(error.contains("does not exist"), "{error}");
        assert!(!path.exists());

        fs::write(&key, KEY).unwrap();
        private(&key, 0o600);
        let path = upload(&temp.0, "kelpmux-dictation.webm", b"x");
        let job = dictation
            .transcribe(&json!({"path": path.to_str().unwrap()}))
            .unwrap()["job"]
            .as_u64()
            .unwrap();
        let (sender, replies) = std::sync::mpsc::channel();
        dictation
            .result(
                &json!({"job": job}),
                Box::new(move |reply| sender.send(reply).unwrap()),
            )
            .unwrap();
        let error = replies
            .recv_timeout(Duration::from_secs(20))
            .unwrap()
            .unwrap_err();
        assert!(
            error.contains("HTTP 401") && !error.contains("sk-"),
            "{error}"
        );

        // Dictation off: no configuration at all.
        let off = Dictation::local(&endpoint, Arc::new(|| None));
        assert_eq!(off.status()["available"], false);
        let path = upload(&temp.0, "kelpmux-dictation.webm", b"x");
        let error = off
            .transcribe(&json!({"path": path.to_str().unwrap()}))
            .unwrap_err()
            .to_string();
        assert!(error.contains("dictation is off"), "{error}");
        assert!(!path.exists());
    }

    #[test]
    fn the_real_client_only_speaks_https() {
        let temp = Temp::new();
        let key = temp.0.join("key");
        fs::write(&key, KEY).unwrap();
        private(&key, 0o600);
        let settings = DictationSettings {
            key_file: Some(key),
            ..DictationSettings::default()
        };
        // An `http://` endpoint is refused before anything is sent; the
        // real endpoint is HTTPS.
        let dictation = Dictation::with("http://127.0.0.1:9/", true, Arc::new(|| None));
        let clip = Clip {
            file_name: "dictation.webm".into(),
            content_type: "audio/webm",
            bytes: b"x".to_vec(),
        };
        assert!(dictation.send(&settings, KEY, &clip).is_err());
        assert!(ENDPOINT.starts_with("https://api.openai.com/"));
    }
}
