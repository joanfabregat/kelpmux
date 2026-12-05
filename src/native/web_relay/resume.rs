//! Resumable relay connections (#156).
//!
//! A dropped WebSocket (a Wi-Fi change, a sleeping laptop, a short outage)
//! no longer ends the SSH session. The relay keeps its TCP connection to
//! sshd for a grace period and holds, within a fixed bound, what sshd sends;
//! the browser keeps its SSH session in memory, reconnects with a resume
//! token, and both sides resend the bytes the other has not acknowledged.
//! SSH, end to end between browser OpenSSH and sshd, never sees the cut.
//!
//! The WebSocket carries small binary frames instead of raw SSH bytes, one
//! frame per message (`web-core/src/resumable.ts` is the browser's side):
//!
//! | Type | Name    | Body                         | Direction                  |
//! | ---- | ------- | ---------------------------- | -------------------------- |
//! | 1    | HELLO   | version                      | browser: a new connection  |
//! | 2    | RESUME  | version, token, received u64 | browser: resume one        |
//! | 3    | TOKEN   | token                        | relay, once the gate passed|
//! | 4    | RESUMED | new token, received u64      | relay: answer to RESUME    |
//! | 5    | DATA    | offset u64, bytes            | both                       |
//! | 6    | ACK     | received u64                 | both; also the heartbeat   |
//! | 7    | END     | reason                       | both: over, never resumed  |
//!
//! Integers are big-endian; tokens are 32 bytes. Each direction is one byte
//! stream numbered from 0: DATA names the offset of its first byte, ACK and
//! the `received` fields count the bytes received so far. The sender keeps
//! bytes until they are acknowledged; after a resume it sends again from
//! the peer's `received`, and the receiver drops bytes it already has.
//!
//! Security: the token only reaches SSH ciphertext. It is 32 bytes from the
//! OS CSPRNG, sent over the WebSocket (TLS), only once the connection passed
//! the host-key gate, compared in constant time, single use (a RESUME
//! replaces it, RESUMED carries the next one) and refused once its connection
//! ended or stayed detached past the grace period. A RESUME names no target:
//! it can only reattach the TCP connection the token belongs to. Someone who
//! steals a token can take the connection over, which ends the session at
//! worst: they cannot read SSH traffic, and bytes they inject fail SSH's MAC
//! check at sshd, which then closes the connection.
use super::{BUFFER, HostKeyGate, MESSAGE, bridge_error};
use crate::Result;
use ring::rand::{SecureRandom, SystemRandom};
use std::{
    collections::VecDeque,
    io::{ErrorKind, Read, Write},
    net::TcpStream,
    os::fd::AsRawFd,
    sync::{Mutex, mpsc},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tungstenite::{Message, WebSocket};

/// The framing's version, in HELLO and RESUME.
pub(super) const VERSION: u8 = 1;
const HELLO: u8 = 1;
const RESUME: u8 = 2;
const TOKEN: u8 = 3;
const RESUMED: u8 = 4;
const DATA: u8 = 5;
const ACK: u8 = 6;
const END: u8 = 7;
/// END reasons: the SSH connection ended (sshd closed it, or the browser
/// did), a RESUME the relay cannot honour, a frame that breaks the protocol.
pub(super) const CLOSED: u8 = 0;
pub(super) const REFUSED: u8 = 1;
pub(super) const PROTOCOL: u8 = 2;
/// Largest DATA payload the relay sends, as the browser does: with its
/// 9-byte header a frame stays well under the 64 KiB message limit.
const CHUNK: usize = 32 * 1024;
pub(super) type Token = [u8; 32];

/// One frame, borrowed from the message it was decoded from.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Frame<'a> {
    Hello {
        version: u8,
    },
    Resume {
        version: u8,
        token: Token,
        received: u64,
    },
    Token(Token),
    Resumed {
        token: Token,
        received: u64,
    },
    Data {
        offset: u64,
        bytes: &'a [u8],
    },
    Ack(u64),
    End(u8),
}
fn number(bytes: &[u8]) -> u64 {
    u64::from_be_bytes(bytes.try_into().expect("eight bytes"))
}
fn token_at(bytes: &[u8]) -> Token {
    bytes.try_into().expect("32 bytes")
}
impl<'a> Frame<'a> {
    /// The frame a message holds; `None` for anything malformed (unknown
    /// type, wrong length, empty DATA).
    pub(super) fn decode(message: &'a [u8]) -> Option<Self> {
        let (&kind, body) = message.split_first()?;
        Some(match (kind, body.len()) {
            (HELLO, 1) => Frame::Hello { version: body[0] },
            (RESUME, 41) => Frame::Resume {
                version: body[0],
                token: token_at(&body[1..33]),
                received: number(&body[33..]),
            },
            (TOKEN, 32) => Frame::Token(token_at(body)),
            (RESUMED, 40) => Frame::Resumed {
                token: token_at(&body[..32]),
                received: number(&body[32..]),
            },
            (DATA, n) if n > 8 => Frame::Data {
                offset: number(&body[..8]),
                bytes: &body[8..],
            },
            (ACK, 8) => Frame::Ack(number(body)),
            (END, 1) => Frame::End(body[0]),
            _ => return None,
        })
    }
    pub(super) fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(48);
        match self {
            Frame::Hello { version } => out.extend([HELLO, *version]),
            Frame::Resume {
                version,
                token,
                received,
            } => {
                out.extend([RESUME, *version]);
                out.extend(token);
                out.extend(received.to_be_bytes());
            }
            Frame::Token(token) => {
                out.push(TOKEN);
                out.extend(token);
            }
            Frame::Resumed { token, received } => {
                out.push(RESUMED);
                out.extend(token);
                out.extend(received.to_be_bytes());
            }
            Frame::Data { offset, bytes } => {
                out.push(DATA);
                out.extend(offset.to_be_bytes());
                out.extend_from_slice(bytes);
            }
            Frame::Ack(received) => {
                out.push(ACK);
                out.extend(received.to_be_bytes());
            }
            Frame::End(reason) => out.extend([END, *reason]),
        }
        out
    }
}

/// The relay's bounds and timings for resumable connections.
#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    /// How long a dropped connection stays resumable.
    pub grace: Duration,
    /// Longest silence towards an attached browser: an ACK goes out then.
    pub heartbeat: Duration,
    /// Silence from the browser after which its WebSocket counts as dropped.
    pub silence: Duration,
    /// sshd bytes held that the browser has not acknowledged. While the
    /// browser is attached the relay stops reading sshd at this bound until
    /// acknowledgements free room; while it is away, more ends the
    /// connection.
    pub held: usize,
    /// Dropped connections held at once; a further drop ends at once.
    pub detached: usize,
}
/// 4 MiB held per connection: four times the relay's 1 MiB `BUFFER` (its
/// WebSocket write queue and its queue towards sshd), and twice the 2 MiB
/// window browser OpenSSH grants its one session channel
/// (`CHAN_SES_WINDOW_DEFAULT`). sshd cannot send more channel data than that
/// window before the browser answers, so a cut of any length stays under
/// the bound with room for packet overhead, keepalives and a rekey. 16 held
/// connections (64 MiB at most) is half the relay's 32 SSH connections, so
/// dropped ones never take every slot from new sign-ins.
pub(super) const LIMITS: Limits = Limits {
    grace: Duration::from_secs(120),
    heartbeat: Duration::from_secs(5),
    silence: Duration::from_secs(15),
    held: 4 * 1024 * 1024,
    detached: 16,
};

/// A browser's resumed WebSocket, handed to the thread that owns the
/// connection, with the bytes the browser received and its next token.
pub(super) struct Attach {
    ws: WebSocket<TcpStream>,
    received: u64,
    token: Token,
}
struct Entry {
    id: u64,
    token: Token,
    handover: mpsc::Sender<Attach>,
    /// Set while the browser is away: when the token stops being valid.
    expires: Option<Instant>,
}
/// Connections that passed the host-key gate, by token. Each one is relayed
/// by its own thread, which keeps it while the browser is away; a RESUME on
/// another connection finds it here and hands its WebSocket over.
pub(super) struct Resume {
    limits: Limits,
    links: Mutex<(u64, Vec<Entry>)>,
}
fn new_token() -> Result<Token> {
    let mut token = [0; 32];
    SystemRandom::new()
        .fill(&mut token)
        .map_err(|_| "the OS random number generator failed")?;
    Ok(token)
}
impl Resume {
    pub(super) fn new(limits: Limits) -> Self {
        Self {
            limits,
            links: Mutex::new((0, Vec::new())),
        }
    }
    fn register(&self, handover: mpsc::Sender<Attach>) -> Result<(u64, Token)> {
        let token = new_token()?;
        let mut links = self.links.lock().unwrap();
        links.0 += 1;
        let id = links.0;
        links.1.push(Entry {
            id,
            token,
            handover,
            expires: None,
        });
        Ok((id, token))
    }
    /// The browser went away: its token stays valid for the grace period,
    /// unless the relay already holds as many dropped connections as it may.
    fn detach(&self, id: u64) -> bool {
        let mut links = self.links.lock().unwrap();
        if links.1.iter().filter(|e| e.expires.is_some()).count() >= self.limits.detached {
            return false;
        }
        let expires = Instant::now() + self.limits.grace;
        for entry in links.1.iter_mut().filter(|e| e.id == id) {
            entry.expires = Some(expires);
        }
        true
    }
    fn attached(&self, id: u64) {
        for entry in self.links.lock().unwrap().1.iter_mut() {
            if entry.id == id {
                entry.expires = None;
            }
        }
    }
    fn remove(&self, id: u64) {
        self.links.lock().unwrap().1.retain(|e| e.id != id);
    }
    /// The connection a RESUME's token names, if it is alive: its handover
    /// and the token that replaces this one, which is spent. Every entry is
    /// compared in constant time.
    fn take(&self, token: &Token) -> Option<(mpsc::Sender<Attach>, Token)> {
        let fresh = new_token().ok()?;
        let now = Instant::now();
        let mut links = self.links.lock().unwrap();
        let mut found = None;
        for (index, entry) in links.1.iter().enumerate() {
            if bool::from(entry.token.ct_eq(token)) {
                found = Some(index);
            }
        }
        let entry = &mut links.1[found?];
        if entry.expires.is_some_and(|expires| now >= expires) {
            return None;
        }
        entry.token = fresh;
        Some((entry.handover.clone(), fresh))
    }
    /// Connections held, and how many of them have no browser.
    #[cfg(test)]
    fn counts(&self) -> (usize, usize) {
        let links = self.links.lock().unwrap();
        let detached = links.1.iter().filter(|e| e.expires.is_some()).count();
        (links.1.len(), detached)
    }
}

/// Sends END and the WebSocket close, waiting at most two seconds: the
/// connection is over and will not be resumed.
pub(super) fn end(ws: &mut WebSocket<TcpStream>, reason: u8) {
    let _ = ws.get_mut().set_nonblocking(false);
    let _ = ws.get_mut().set_write_timeout(Some(Duration::from_secs(2)));
    let _ = ws.write(Message::Binary(Frame::End(reason).encode().into()));
    let _ = ws.close(None);
    let _ = ws.flush();
}

/// A RESUME: hands the WebSocket to the connection the token names, or
/// refuses it with END.
pub(super) fn resume(
    mut ws: WebSocket<TcpStream>,
    token: Token,
    received: u64,
    resume: &Resume,
) -> Result<()> {
    let Some((handover, token)) = resume.take(&token) else {
        end(&mut ws, REFUSED);
        return Ok(());
    };
    ws.get_mut().set_nonblocking(true)?;
    ws.get_mut().set_nodelay(true)?;
    // The connection ended between the lookup and the handover.
    if let Err(mpsc::SendError(attach)) = handover.send(Attach {
        ws,
        received,
        token,
    }) {
        end(&mut { attach.ws }, REFUSED);
    }
    Ok(())
}

/// A new connection, after HELLO: relays it until it ends, through any
/// number of drops and resumes.
pub(super) fn relay(
    ws: WebSocket<TcpStream>,
    tcp: TcpStream,
    host_key: &str,
    resume: &Resume,
) -> Result<()> {
    let (sender, handover) = mpsc::channel();
    let now = Instant::now();
    Link {
        resume,
        limits: resume.limits,
        tcp,
        gate: HostKeyGate::new(host_key)?,
        ws: Some(ws),
        blocked: false,
        handover,
        sender: Some(sender),
        id: None,
        token: None,
        down: VecDeque::new(),
        down_base: 0,
        down_sent: 0,
        up: Vec::new(),
        up_received: 0,
        up_acked: 0,
        heard: now,
        said: now,
        detached: None,
        upstream_closed: false,
        done: false,
    }
    .run()
}

enum Queued {
    Yes,
    Full,
    Broken,
}
/// Queues one frame on a nonblocking WebSocket. `Full`: its write buffer
/// (`BUFFER`) has no room, try again later.
fn queue(ws: &mut WebSocket<TcpStream>, frame: Vec<u8>) -> Queued {
    match ws.write(Message::Binary(frame.into())) {
        Ok(()) => Queued::Yes,
        Err(tungstenite::Error::Io(e)) if e.kind() == ErrorKind::WouldBlock => Queued::Yes,
        Err(tungstenite::Error::WriteBufferFull(_)) => Queued::Full,
        Err(_) => Queued::Broken,
    }
}

/// One relayed SSH connection: sshd's TCP connection and, while the browser
/// is there, its WebSocket.
struct Link<'a> {
    resume: &'a Resume,
    limits: Limits,
    tcp: TcpStream,
    gate: HostKeyGate,
    ws: Option<WebSocket<TcpStream>>,
    /// The WebSocket had bytes it could not write at the last flush.
    blocked: bool,
    handover: mpsc::Receiver<Attach>,
    /// Given to the registry once the host-key gate passed.
    sender: Option<mpsc::Sender<Attach>>,
    id: Option<u64>,
    /// A token not yet queued to the browser.
    token: Option<Token>,
    /// sshd's bytes the browser has not acknowledged, from `down_base`.
    down: VecDeque<u8>,
    down_base: u64,
    /// The next offset to send on the current WebSocket.
    down_sent: u64,
    /// The browser's bytes not yet written to sshd.
    up: Vec<u8>,
    up_received: u64,
    up_acked: u64,
    heard: Instant,
    said: Instant,
    detached: Option<Instant>,
    upstream_closed: bool,
    done: bool,
}
impl Drop for Link<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id {
            self.resume.remove(id);
        }
    }
}
impl Link<'_> {
    fn run(&mut self) -> Result<()> {
        let started = Instant::now();
        let mut buffer = vec![0u8; CHUNK];
        loop {
            while let Ok(attach) = self.handover.try_recv() {
                self.attach(attach)?;
            }
            self.read_browser()?;
            self.write_upstream();
            self.read_upstream(&mut buffer)?;
            if self.gate.checked && self.id.is_none() {
                let sender = self.sender.take().expect("registered once");
                let (id, token) = self.resume.register(sender)?;
                self.id = Some(id);
                self.token = Some(token);
            }
            self.write_browser()?;
            let now = Instant::now();
            if !self.done && self.ws.is_some() && now - self.heard >= self.limits.silence {
                self.detach()?;
            }
            if self.done
                || self
                    .detached
                    .is_some_and(|at| now - at >= self.limits.grace)
            {
                return Ok(());
            }
            if !self.gate.checked && started.elapsed() > Duration::from_secs(15) {
                return Err("SSH host-key verification timed out".into());
            }
            self.wait()?;
        }
    }
    /// The browser went away. Before the host-key gate passed there is no
    /// token, so the connection ends as it always did.
    fn detach(&mut self) -> Result<()> {
        self.ws = None;
        self.blocked = false;
        let Some(id) = self.id else {
            self.done = true;
            return Ok(());
        };
        if self.detached.is_none() {
            if !self.resume.detach(id) {
                return Err("too many dropped relay connections held".into());
            }
            self.detached = Some(Instant::now());
        }
        Ok(())
    }
    /// A resumed browser replaces whatever WebSocket was there (the relay
    /// may not have noticed the old one drop yet).
    fn attach(&mut self, attach: Attach) -> Result<()> {
        let Attach {
            mut ws,
            received,
            token,
        } = attach;
        let end_offset = self.down_base + self.down.len() as u64;
        if received < self.down_base || received > end_offset {
            end(&mut ws, PROTOCOL);
            return Err("resume offset outside the held bytes".into());
        }
        // What the browser received, it no longer needs.
        self.down.drain(..(received - self.down_base) as usize);
        self.down_base = received;
        self.down_sent = received;
        self.token = None;
        self.ws = None;
        let resumed = Frame::Resumed {
            token,
            received: self.up_received,
        };
        if !matches!(queue(&mut ws, resumed.encode()), Queued::Yes) {
            return self.detach();
        }
        let now = Instant::now();
        self.up_acked = self.up_received;
        self.heard = now;
        self.said = now;
        self.ws = Some(ws);
        self.blocked = true;
        if self.detached.take().is_some()
            && let Some(id) = self.id
        {
            self.resume.attached(id);
        }
        Ok(())
    }
    fn refuse(&mut self, why: &'static str) -> Result<()> {
        if let Some(ws) = self.ws.as_mut() {
            end(ws, PROTOCOL);
        }
        Err(why.into())
    }
    fn read_browser(&mut self) -> Result<()> {
        for _ in 0..8 {
            // A whole message must fit the queue towards sshd: otherwise
            // leave it in the socket, which slows the browser down.
            if self.done || self.up.len() + MESSAGE > BUFFER {
                break;
            }
            let Some(ws) = self.ws.as_mut() else { break };
            match ws.read() {
                Ok(Message::Binary(data)) => {
                    self.heard = Instant::now();
                    self.receive(&data)?;
                }
                Ok(Message::Ping(_) | Message::Pong(_)) => self.heard = Instant::now(),
                // A WebSocket closed without END: the page may come back.
                Ok(Message::Close(_)) => self.detach()?,
                Ok(_) => return self.refuse("binary relay frames required"),
                Err(tungstenite::Error::Io(e)) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => self.detach()?,
            }
        }
        Ok(())
    }
    fn receive(&mut self, message: &[u8]) -> Result<()> {
        match Frame::decode(message) {
            Some(Frame::Data { offset, bytes }) => {
                if offset > self.up_received {
                    return self.refuse("relay data out of order");
                }
                // Bytes resent after a resume that sshd already has.
                let skip = self.up_received - offset;
                if skip < bytes.len() as u64 {
                    let fresh = &bytes[skip as usize..];
                    self.up.extend_from_slice(fresh);
                    self.up_received += fresh.len() as u64;
                }
            }
            Some(Frame::Ack(offset)) => {
                if offset > self.down_sent {
                    return self.refuse("relay acknowledgement beyond the bytes sent");
                }
                if offset > self.down_base {
                    self.down.drain(..(offset - self.down_base) as usize);
                    self.down_base = offset;
                }
            }
            Some(Frame::End(_)) => self.done = true,
            _ => return self.refuse("unexpected relay frame"),
        }
        Ok(())
    }
    /// sshd stopped reading or closed: what it already sent still reaches
    /// the browser, then END.
    fn close_upstream(&mut self) {
        self.upstream_closed = true;
        self.up.clear();
    }
    fn write_upstream(&mut self) {
        if self.up.is_empty() || self.upstream_closed {
            return;
        }
        match self.tcp.write(&self.up) {
            Ok(0) => self.close_upstream(),
            Ok(n) => {
                self.up.drain(..n);
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(_) => self.close_upstream(),
        }
    }
    fn read_upstream(&mut self, buffer: &mut [u8]) -> Result<()> {
        for _ in 0..8 {
            if self.upstream_closed {
                break;
            }
            let room = if self.detached.is_some() {
                buffer.len()
            } else {
                self.limits
                    .held
                    .saturating_sub(self.down.len())
                    .min(buffer.len())
            };
            if room == 0 {
                break;
            }
            match self.tcp.read(&mut buffer[..room]) {
                Ok(0) => self.close_upstream(),
                Ok(n) => {
                    let verified = self
                        .gate
                        .receive(&buffer[..n])
                        .inspect_err(|error| bridge_error("relay.ssh_handshake", error))?;
                    self.down.extend(verified);
                    if self.detached.is_some() && self.down.len() > self.limits.held {
                        return Err("relay buffer limit reached while the browser was away".into());
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => self.close_upstream(),
            }
        }
        Ok(())
    }
    fn write_browser(&mut self) -> Result<()> {
        let Some(ws) = self.ws.as_mut() else {
            return Ok(());
        };
        let mut broken = false;
        if let Some(token) = self.token {
            match queue(ws, Frame::Token(token).encode()) {
                Queued::Yes => {
                    self.token = None;
                    self.said = Instant::now();
                }
                Queued::Full => {}
                Queued::Broken => broken = true,
            }
        }
        let held_end = self.down_base + self.down.len() as u64;
        while !broken && self.down_sent < held_end {
            let start = (self.down_sent - self.down_base) as usize;
            let stop = self.down.len().min(start + CHUNK);
            let mut frame = Vec::with_capacity(9 + stop - start);
            frame.push(DATA);
            frame.extend(self.down_sent.to_be_bytes());
            frame.extend(self.down.range(start..stop));
            match queue(ws, frame) {
                Queued::Yes => {
                    self.down_sent += (stop - start) as u64;
                    self.said = Instant::now();
                }
                Queued::Full => break,
                Queued::Broken => broken = true,
            }
        }
        if !broken
            && (self.up_acked != self.up_received || self.said.elapsed() >= self.limits.heartbeat)
        {
            match queue(ws, Frame::Ack(self.up_received).encode()) {
                Queued::Yes => {
                    self.up_acked = self.up_received;
                    self.said = Instant::now();
                }
                Queued::Full => {}
                Queued::Broken => broken = true,
            }
        }
        if !broken && self.upstream_closed && self.token.is_none() && self.down_sent == held_end {
            end(ws, CLOSED);
            self.done = true;
            return Ok(());
        }
        if !broken {
            match ws.flush() {
                Ok(()) => self.blocked = false,
                Err(tungstenite::Error::Io(e)) if e.kind() == ErrorKind::WouldBlock => {
                    self.blocked = true
                }
                Err(_) => broken = true,
            }
        }
        if broken {
            self.detach()?;
        }
        Ok(())
    }
    /// Waits for either leg, at most 10 ms: a handover arrives on a channel
    /// and the timers need checking.
    fn wait(&self) -> Result<()> {
        let mut fds = [libc::pollfd {
            fd: -1,
            events: 0,
            revents: 0,
        }; 2];
        let mut count = 0;
        if let Some(ws) = &self.ws {
            fds[count] = libc::pollfd {
                fd: ws.get_ref().as_raw_fd(),
                events: libc::POLLIN | if self.blocked { libc::POLLOUT } else { 0 },
                revents: 0,
            };
            count += 1;
        }
        let reading = !self.upstream_closed
            && (self.detached.is_some() || self.down.len() < self.limits.held);
        let events = if reading { libc::POLLIN } else { 0 }
            | if self.up.is_empty() || self.upstream_closed {
                0
            } else {
                libc::POLLOUT
            };
        if events != 0 {
            fds[count] = libc::pollfd {
                fd: self.tcp.as_raw_fd(),
                events,
                revents: 0,
            };
            count += 1;
        }
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), count as libc::nfds_t, 10) };
        if ready < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() != ErrorKind::Interrupted {
                return Err(error.into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        Budget, serve,
        tests::{config, exchange, packet},
    };
    use super::*;
    use std::{
        net::{Shutdown, SocketAddr, TcpListener},
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };
    use tungstenite::client::IntoClientRequest;

    /// The frames' exact bytes, shared with web-core/test/resumable.test.mjs
    /// so the browser and the relay agree on the wire.
    #[test]
    fn frames_match_the_shared_vectors() {
        let vectors: [(Frame, &str); 7] = [
            (Frame::Hello { version: 1 }, "0101"),
            (
                Frame::Resume {
                    version: 1,
                    token: [0x11; 32],
                    received: 0x0010203040506070,
                },
                &format!("0201{}0010203040506070", "11".repeat(32)),
            ),
            (Frame::Token([0x22; 32]), &format!("03{}", "22".repeat(32))),
            (
                Frame::Resumed {
                    token: [0x33; 32],
                    received: 9,
                },
                &format!("04{}0000000000000009", "33".repeat(32)),
            ),
            (
                Frame::Data {
                    offset: 0x100,
                    bytes: b"hi",
                },
                "0500000000000001006869",
            ),
            (Frame::Ack(0x10000), "060000000000010000"),
            (Frame::End(REFUSED), "0701"),
        ];
        for (frame, hex) in vectors {
            let bytes = frame.encode();
            let encoded: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            assert_eq!(encoded, hex, "{frame:?}");
            assert_eq!(Frame::decode(&bytes), Some(frame));
        }
        for malformed in [
            &[][..],
            &[0, 1],
            &[HELLO],
            &[HELLO, 1, 1],
            &[RESUME, 1, 0],
            &[TOKEN, 0, 0],
            &[DATA, 0, 0, 0, 0, 0, 0, 0, 0],
            &[ACK, 0, 0, 0],
            &[END],
            &[8, 0],
        ] {
            assert_eq!(Frame::decode(malformed), None, "{malformed:?}");
        }
    }

    fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The sshd side of one relayed connection: what the relay wrote to it,
    /// and whether the relay closed it.
    struct Upstream {
        writer: TcpStream,
        received: Arc<Mutex<Vec<u8>>>,
        closed: Arc<AtomicBool>,
    }
    impl Upstream {
        fn send(&mut self, bytes: &[u8]) {
            self.writer.write_all(bytes).unwrap();
        }
        fn received(&self) -> Vec<u8> {
            self.received.lock().unwrap().clone()
        }
        fn closed(&self) -> bool {
            self.closed.load(Ordering::SeqCst)
        }
    }
    /// A fake sshd: answers each connection with `wire` (a handshake up to
    /// the host key the relay pins), then records what it receives.
    fn sshd(wire: Vec<u8>) -> (SocketAddr, mpsc::Receiver<Upstream>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            for socket in listener.incoming() {
                let Ok(mut socket) = socket else { continue };
                socket.write_all(&wire).unwrap();
                let received = Arc::new(Mutex::new(Vec::new()));
                let closed = Arc::new(AtomicBool::new(false));
                let mut reader = socket.try_clone().unwrap();
                let (into, ended) = (received.clone(), closed.clone());
                std::thread::spawn(move || {
                    let mut buffer = [0u8; 65536];
                    while let Ok(n @ 1..) = reader.read(&mut buffer) {
                        into.lock().unwrap().extend_from_slice(&buffer[..n]);
                    }
                    ended.store(true, Ordering::SeqCst);
                });
                if sender
                    .send(Upstream {
                        writer: socket,
                        received,
                        closed,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        (address, receiver)
    }
    fn handshake() -> Vec<u8> {
        exchange(
            &super::super::pinned_key(&config().ssh_host_key).unwrap(),
            32,
        )
    }
    /// A relay accepting connections like `run_with_assets`, with `limits`.
    fn start(target: SocketAddr, limits: Limits) -> (SocketAddr, Arc<Resume>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let resume = Arc::new(Resume::new(limits));
        let budget = Arc::new(Mutex::new(Budget::default()));
        let shared = resume.clone();
        std::thread::spawn(move || {
            for socket in listener.incoming() {
                let Ok(socket) = socket else { continue };
                let (resume, budget) = (shared.clone(), budget.clone());
                std::thread::spawn(move || {
                    let ip = socket.peer_addr().unwrap().ip();
                    assert!(budget.lock().unwrap().claim(ip));
                    let _ = serve(socket, &config(), target, &budget, &resume, &[]);
                    budget.lock().unwrap().release(ip);
                });
            }
        });
        (address, resume)
    }
    fn limits() -> Limits {
        Limits {
            grace: Duration::from_secs(10),
            heartbeat: Duration::from_millis(200),
            silence: Duration::from_secs(5),
            held: 64 * 1024,
            detached: 4,
        }
    }

    /// A browser's side of the framing, over a real WebSocket.
    struct Client {
        ws: WebSocket<TcpStream>,
        token: Option<Token>,
        /// sshd's stream as received, in order.
        down: Vec<u8>,
        /// The browser's whole stream (what it wrote, from offset 0).
        up: Vec<u8>,
        /// The relay's latest acknowledgement of `up`.
        acked: u64,
        acks: usize,
        resumed: Option<u64>,
        ended: Option<u8>,
        closed: bool,
    }
    impl Client {
        fn connect(address: SocketAddr, first: Vec<u8>) -> Self {
            let mut request = format!("ws://{address}/ssh").into_client_request().unwrap();
            request
                .headers_mut()
                .insert("Origin", config().origin.parse().unwrap());
            let socket = TcpStream::connect(address).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let (mut ws, _) = tungstenite::client(request, socket).unwrap();
            // Short reads from here on, so `pump` polls.
            ws.get_ref()
                .set_read_timeout(Some(Duration::from_millis(50)))
                .unwrap();
            ws.send(Message::Binary(first.into())).unwrap();
            Self {
                ws,
                token: None,
                down: Vec::new(),
                up: Vec::new(),
                acked: 0,
                acks: 0,
                resumed: None,
                ended: None,
                closed: false,
            }
        }
        fn hello(address: SocketAddr) -> Self {
            Self::connect(address, Frame::Hello { version: VERSION }.encode())
        }
        /// Resumes having received `down` of sshd's stream; `up` is the
        /// browser's whole stream so far.
        fn resume(address: SocketAddr, token: Token, down: &[u8], up: &[u8]) -> Self {
            let received = down.len() as u64;
            let mut client = Self::connect(
                address,
                Frame::Resume {
                    version: VERSION,
                    token,
                    received,
                }
                .encode(),
            );
            client.down = down.to_vec();
            client.up = up.to_vec();
            client.until("RESUMED or END", |c| {
                c.resumed.is_some() || c.ended.is_some() || c.closed
            });
            client
        }
        fn send(&mut self, frame: Frame) {
            self.ws
                .send(Message::Binary(frame.encode().into()))
                .unwrap();
        }
        /// Writes more of the browser's stream.
        fn write(&mut self, bytes: &[u8]) {
            let offset = self.up.len() as u64;
            self.up.extend_from_slice(bytes);
            self.send(Frame::Data { offset, bytes });
        }
        /// Sends the browser's stream again from `offset`.
        fn resend_from(&mut self, offset: u64) {
            let up = self.up.clone();
            for (index, chunk) in up[offset as usize..].chunks(1000).enumerate() {
                let offset = offset + (index * 1000) as u64;
                self.send(Frame::Data {
                    offset,
                    bytes: chunk,
                });
            }
        }
        fn ack(&mut self) {
            let received = self.down.len() as u64;
            self.send(Frame::Ack(received));
        }
        /// Handles one message, if one arrives within 50 ms.
        fn pump(&mut self) {
            match self.ws.read() {
                Ok(Message::Binary(data)) => match Frame::decode(&data).expect("valid frame") {
                    Frame::Token(token) => self.token = Some(token),
                    Frame::Resumed { token, received } => {
                        self.token = Some(token);
                        self.resumed = Some(received);
                    }
                    Frame::Data { offset, bytes } => {
                        // The relay continues exactly where the browser is:
                        // nothing lost, nothing twice.
                        assert_eq!(offset, self.down.len() as u64);
                        self.down.extend_from_slice(bytes);
                    }
                    Frame::Ack(received) => {
                        self.acked = received;
                        self.acks += 1;
                    }
                    Frame::End(reason) => self.ended = Some(reason),
                    frame => panic!("unexpected {frame:?}"),
                },
                Ok(_) => {}
                Err(tungstenite::Error::Io(e))
                    if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(_) => self.closed = true,
            }
        }
        fn until(&mut self, what: &str, condition: impl Fn(&Client) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !condition(self) {
                assert!(!self.closed, "connection closed waiting for {what}");
                assert!(Instant::now() < deadline, "timed out waiting for {what}");
                self.pump();
            }
        }
        /// Drops the connection without END or a WebSocket close, as a lost
        /// network does.
        fn cut(self) -> (Token, Vec<u8>, Vec<u8>) {
            self.ws.get_ref().shutdown(Shutdown::Both).unwrap();
            (self.token.expect("a token"), self.down, self.up)
        }
    }
    /// A connection through the handshake, with its token.
    fn connected(address: SocketAddr, sshd: &mpsc::Receiver<Upstream>) -> (Client, Upstream) {
        let wire = handshake();
        let mut client = Client::hello(address);
        client.write(b"SSH-2.0-browser\r\n");
        client.until("the handshake and the token", |c| {
            c.token.is_some() && c.down == wire
        });
        let upstream = sshd.recv_timeout(Duration::from_secs(5)).unwrap();
        (client, upstream)
    }

    #[test]
    fn tokens_are_single_use_and_expire() {
        let resume = Resume::new(Limits {
            grace: Duration::ZERO,
            detached: 1,
            ..limits()
        });
        let (sender, _receiver) = mpsc::channel();
        let (id, token) = resume.register(sender.clone()).unwrap();
        assert!(resume.take(&new_token().unwrap()).is_none(), "unknown");
        let (_, next) = resume.take(&token).expect("a live connection");
        assert_ne!(next, token);
        assert!(resume.take(&token).is_none(), "spent");
        // Away for the whole (zero) grace period: expired.
        assert!(resume.detach(id));
        assert!(resume.take(&next).is_none(), "expired");
        // At most `detached` dropped connections are held.
        let (other, _) = resume.register(sender).unwrap();
        assert!(!resume.detach(other));
        resume.remove(id);
        assert!(resume.detach(other));
        assert_eq!(resume.counts(), (1, 1));
    }

    #[test]
    fn a_drop_and_resume_keeps_both_streams_whole() {
        let (target, sshd) = sshd(handshake());
        let (address, resume) = start(target, limits());
        let (mut a, mut upstream) = connected(address, &sshd);
        a.write(b"first keys");
        upstream.send(b"server says hi");
        a.until("data both ways", |c| {
            c.down.ends_with(b"server says hi") && c.acked == c.up.len() as u64
        });
        a.ack();
        // The relay sends these, but the browser loses them in the cut.
        upstream.send(b"lost in the cut");
        a.until("bytes lost in the cut", |c| {
            c.down.ends_with(b"lost in the cut")
        });
        let seen = a.down.len() - b"lost in the cut".len();
        // Keys sent just before the cut: the relay may or may not get them.
        a.write(b" typed before the cut");
        let (token, down, mut up) = a.cut();
        eventually("the relay to notice the cut", || resume.counts() == (1, 1));
        upstream.send(b" while away");
        up.extend_from_slice(b" typed during the cut");
        let mut b = Client::resume(address, token, &down[..seen], &up);
        let held = b.resumed.expect("resumed");
        assert_ne!(b.token, Some(token), "a resume replaces the token");
        assert!(held >= b"SSH-2.0-browser\r\nfirst keys".len() as u64);
        assert!(held <= up.len() as u64);
        eventually("the relay to reattach", || resume.counts() == (1, 0));
        // Resent from further back than needed: the relay drops what it has.
        b.resend_from(held.saturating_sub(7));
        b.write(b" and after");
        b.until("the bytes held during the cut", |c| {
            c.down.ends_with(b" while away") && c.acked == c.up.len() as u64
        });
        upstream.send(b" after");
        b.until("new bytes", |c| c.down.ends_with(b" after"));
        let mut expected = handshake();
        expected.extend_from_slice(b"server says hilost in the cut while away after");
        assert_eq!(b.down, expected);
        let sent =
            b"SSH-2.0-browser\r\nfirst keys typed before the cut typed during the cut and after";
        eventually("sshd to receive every key once, in order", || {
            upstream.received() == sent
        });
        assert!(!upstream.closed());
    }

    #[test]
    fn reused_unknown_and_expired_tokens_are_refused() {
        let (target, sshd) = sshd(handshake());
        let (address, resume) = start(
            target,
            Limits {
                grace: Duration::from_millis(500),
                ..limits()
            },
        );
        let (a, upstream) = connected(address, &sshd);
        let (spent, down, up) = a.cut();
        let mut b = Client::resume(address, spent, &down, &up);
        assert!(b.resumed.is_some());
        let reused = Client::resume(address, spent, &down, &up);
        assert_eq!((reused.resumed, reused.ended), (None, Some(REFUSED)));
        let unknown = Client::resume(address, new_token().unwrap(), &down, &up);
        assert_eq!((unknown.resumed, unknown.ended), (None, Some(REFUSED)));
        // The refusals did not disturb the resumed connection.
        b.write(b"still here");
        b.until("the relay's acknowledgement", |c| {
            c.acked == c.up.len() as u64
        });
        eventually("sshd to receive it", || {
            upstream.received().ends_with(b"still here")
        });
        // Past the grace period the connection ends and its token with it.
        let (token, down, up) = b.cut();
        eventually("the relay to give the connection up", || {
            upstream.closed() && resume.counts() == (0, 0)
        });
        let expired = Client::resume(address, token, &down, &up);
        assert_eq!((expired.resumed, expired.ended), (None, Some(REFUSED)));
    }

    #[test]
    fn held_bytes_stay_bounded_and_an_overflow_ends_the_connection() {
        let (target, sshd) = sshd(handshake());
        let held = limits().held;
        let (address, resume) = start(target, limits());
        let (mut a, mut upstream) = connected(address, &sshd);
        // Attached: the relay stops reading sshd at the bound until the
        // browser acknowledges.
        let burst = vec![7u8; 3 * held];
        let writer = {
            let mut socket = upstream.writer.try_clone().unwrap();
            let burst = burst.clone();
            std::thread::spawn(move || socket.write_all(&burst).unwrap())
        };
        a.until("a full window", |c| c.down.len() >= held);
        std::thread::sleep(Duration::from_millis(300));
        for _ in 0..10 {
            a.pump();
        }
        assert!(a.down.len() <= held, "{} > {held}", a.down.len());
        // The rest arrives as acknowledgements free room.
        let total = handshake().len() + burst.len();
        let deadline = Instant::now() + Duration::from_secs(10);
        while a.down.len() < total {
            assert!(Instant::now() < deadline, "timed out waiting for the rest");
            a.ack();
            for _ in 0..4 {
                a.pump();
            }
        }
        assert_eq!(a.down.len(), total);
        writer.join().unwrap();
        // Detached: more than the bound ends the connection.
        a.ack();
        let (token, down, up) = a.cut();
        eventually("the relay to notice the cut", || resume.counts() == (1, 1));
        let _ = upstream.writer.write_all(&vec![8u8; held + 1]);
        eventually("the overflow to end the connection", || {
            upstream.closed() && resume.counts() == (0, 0)
        });
        let late = Client::resume(address, token, &down, &up);
        assert_eq!(late.ended, Some(REFUSED));
    }

    #[test]
    fn the_relay_holds_few_dropped_connections() {
        let (target, sshd) = sshd(handshake());
        let (address, resume) = start(
            target,
            Limits {
                detached: 1,
                ..limits()
            },
        );
        let (a, first) = connected(address, &sshd);
        let (b, second) = connected(address, &sshd);
        let (kept, kept_down, kept_up) = a.cut();
        eventually("the first drop to be held", || resume.counts() == (2, 1));
        let (dropped, dropped_down, dropped_up) = b.cut();
        eventually("the second drop to end", || {
            second.closed() && resume.counts() == (1, 1)
        });
        let refused = Client::resume(address, dropped, &dropped_down, &dropped_up);
        assert_eq!(refused.ended, Some(REFUSED));
        let resumed = Client::resume(address, kept, &kept_down, &kept_up);
        assert!(resumed.resumed.is_some());
        assert!(!first.closed());
    }

    #[test]
    fn heartbeats_flow_and_a_silent_browser_is_detached() {
        let (target, sshd) = sshd(handshake());
        let (address, resume) = start(
            target,
            Limits {
                heartbeat: Duration::from_millis(100),
                silence: Duration::from_millis(800),
                ..limits()
            },
        );
        let (mut a, upstream) = connected(address, &sshd);
        // The browser stays silent: the relay keeps sending heartbeats,
        // then gives up on the WebSocket but keeps the connection.
        let acks = a.acks;
        a.until("heartbeats", |c| c.acks >= acks + 3);
        let started = Instant::now();
        a.until("the relay to drop the silent WebSocket", |c| c.closed);
        assert!(started.elapsed() < Duration::from_secs(5));
        eventually("the connection to be held", || resume.counts() == (1, 1));
        assert!(!upstream.closed());
        let token = a.token.unwrap();
        let down = a.down.clone();
        let up = a.up.clone();
        let b = Client::resume(address, token, &down, &up);
        assert!(b.resumed.is_some());
    }

    #[test]
    fn only_framed_connections_past_the_gate_can_resume() {
        // A page from before this relay sends raw SSH: refused before any
        // connection to sshd.
        let (target, sshd) = sshd(handshake());
        let (address, resume) = start(target, limits());
        let mut raw = Client::connect(address, b"SSH-2.0-OpenSSH_10.0\r\n".to_vec());
        raw.until("the relay to close", |c| c.closed);
        assert!(sshd.recv_timeout(Duration::from_millis(300)).is_err());
        // Another framing version is refused with END.
        let mut other = Client::connect(address, Frame::Hello { version: 2 }.encode());
        other.until("END", |c| c.ended.is_some() || c.closed);
        assert_eq!(other.ended, Some(PROTOCOL));
        // END from the browser ends the connection at once.
        let (mut a, upstream) = connected(address, &sshd);
        a.send(Frame::End(CLOSED));
        eventually("sshd to see the end", || {
            upstream.closed() && resume.counts() == (0, 0)
        });
        // sshd closing: the browser gets what was sent, then END.
        let (mut b, mut upstream) = connected(address, &sshd);
        upstream.send(b"goodbye");
        upstream.writer.shutdown(Shutdown::Both).unwrap();
        b.until("END", |c| c.ended.is_some());
        assert!(b.down.ends_with(b"goodbye"));
        assert_eq!(b.ended, Some(CLOSED));
        // Before the host key is checked there is no token: a drop ends it.
        let mut early = b"SSH-2.0-test\r\n".to_vec();
        early.extend(packet(&[20, 0]));
        let (target, sshd) = self::sshd(early.clone());
        let (address, resume) = start(target, limits());
        let mut c = Client::hello(address);
        c.until("the banner", |c| c.down == early);
        let upstream = sshd.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(c.token, None);
        assert_eq!(resume.counts(), (0, 0));
        c.ws.get_ref().shutdown(Shutdown::Both).unwrap();
        eventually("sshd to see the end", || upstream.closed());
    }
}
