//! One native event loop owns offers, sources, FD transfers and recovery. No
//! callback blocks on a consumer, parent upload, model, database or UI thread.
use super::protocol::{self, Device, Manager, Offer, Source};
use super::wire::*;
use super::{err, Result, MAX_TEXT};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant};
use wayland_client::{Connection, QueueHandle};

const FORMATS: &[&str] = &[
    "text/plain;charset=utf-8",
    "text/plain;charset=UTF-8",
    "UTF8_STRING",
    "text/plain",
    "TEXT",
    "STRING",
];
struct OwnedSelection {
    source: Source,
    text: Arc<Vec<u8>>,
    previous: Option<Arc<Vec<u8>>>,
}
struct SendTransfer {
    fd: File,
    text: Arc<Vec<u8>>,
    offset: usize,
    deadline: Instant,
}
struct Upload {
    id: u64,
    length: usize,
    previous_length: usize,
    text: Vec<u8>,
    previous: Option<Vec<u8>>,
    restore: Option<(u64, bool)>,
}
struct Incoming {
    id: u64,
    fd: UnixStream,
    text: Vec<u8>,
    revision: u64,
    latin1: bool,
    deadline: Instant,
}
enum Pending {
    Upload(Upload),
    Read(u64),
    Incoming(Incoming),
    Write(u64),
    Restore {
        id: u64,
        revision: u64,
        text: Vec<u8>,
    },
}
struct Body {
    id: u64,
    text: Arc<Vec<u8>>,
    offset: usize,
    flags: u16,
    generation: u64,
}

pub(super) struct State {
    pub globals: Vec<(u32, String, u32)>,
    pub seat_id: Option<u32>,
    pub manager: Option<Manager>,
    pub device: Option<Device>,
    pub offers: HashMap<Offer, Vec<String>>,
    pub failed: Option<String>,
    selected: Option<Offer>,
    revision: u64,
    current: u64,
    sources: HashMap<u64, OwnedSelection>,
    transfers: Vec<SendTransfer>,
    pending: Option<Pending>,
    body: Option<Body>,
    ipc: Option<Wire>,
    completed: u64,
}
impl State {
    fn new(ipc: Wire) -> Self {
        Self {
            globals: Vec::new(),
            seat_id: None,
            manager: None,
            device: None,
            offers: HashMap::new(),
            failed: None,
            selected: None,
            revision: 0,
            current: 0,
            sources: HashMap::new(),
            transfers: Vec::new(),
            pending: None,
            body: None,
            ipc: Some(ipc),
            completed: 0,
        }
    }
    fn queue(&mut self, frame: Frame) {
        if let Some(ipc) = &mut self.ipc {
            if let Err(error) = ipc.queue(frame) {
                self.failed = Some(error);
            }
        }
    }
    pub fn offer(&mut self, offer: Offer) {
        if self.offers.len() >= 64 {
            self.failed = Some("Wayland clipboard offer inventory exceeded its limit.".into());
        } else {
            self.offers.entry(offer).or_default();
        }
    }
    pub fn format(&mut self, offer: Offer, mime: String) {
        let formats = self.offers.entry(offer).or_default();
        if formats.len() >= 128 || mime.len() > 256 {
            self.failed = Some("Wayland clipboard format inventory exceeded its limit.".into());
        } else {
            formats.push(mime);
        }
    }
    fn failure(&mut self, id: u64, error: impl AsRef<str>) {
        self.completed = id;
        let mut frame = Frame::new(REPLY, id);
        frame.flags = ERROR;
        frame.data.extend_from_slice(
            error
                .as_ref()
                .as_bytes()
                .split_at(error.as_ref().len().min(CHUNK))
                .0,
        );
        self.queue(frame);
    }
    fn reply(&mut self, id: u64, flags: u16, generation: u64) {
        self.completed = id;
        let mut frame = Frame::new(REPLY, id);
        frame.flags = flags;
        frame.a = generation;
        self.queue(frame);
    }
    fn text(&mut self, id: u64, flags: u16, generation: u64, text: Arc<Vec<u8>>) {
        self.body = Some(Body {
            id,
            flags: flags | TEXT,
            generation,
            text,
            offset: 0,
        });
    }
    fn pump_body(&mut self) {
        if self.ipc.as_ref().is_none_or(|ipc| ipc.queued() > 0) {
            return;
        }
        if let Some(mut body) = self.body.take() {
            let current = if body.flags & OWN != 0 {
                self.current == body.generation
            } else {
                self.revision == body.generation
            };
            if !current {
                self.failure(
                    body.id,
                    "The clipboard changed while its text was being read.",
                );
                return;
            }
            if body.offset < body.text.len() {
                let end = (body.offset + CHUNK).min(body.text.len());
                let mut frame = Frame::new(DATA, body.id);
                frame.data.extend_from_slice(&body.text[body.offset..end]);
                body.offset = end;
                self.queue(frame);
                self.body = Some(body);
            } else {
                self.completed = body.id;
                let mut frame = Frame::new(REPLY, body.id);
                frame.flags = body.flags;
                frame.a = body.generation;
                frame.b = body.text.len() as u64;
                self.queue(frame);
            }
        }
    }
    pub fn selection(&mut self, offer: Option<Offer>) {
        self.revision = self.revision.wrapping_add(1);
        if let Some(old) = self.selected.take() {
            if Some(&old) != offer.as_ref() {
                self.discard_offer(old);
            }
        }
        self.selected = offer;
    }
    pub fn discard_offer(&mut self, offer: Offer) {
        self.offers.remove(&offer);
        offer.destroy();
    }
    pub fn lost(&mut self, generation: u64) {
        if let Some(old) = self.sources.remove(&generation) {
            old.source.destroy();
        }
        if self.current == generation {
            self.current = 0;
            let mut frame = Frame::new(LOST, 0);
            frame.a = generation;
            self.queue(frame);
        }
    }
    pub fn send(&mut self, generation: u64, mime: &str, fd: OwnedFd) {
        let Some(source) = self.sources.get(&generation) else {
            return;
        };
        if self.transfers.len() >= 8
            || !FORMATS.contains(&mime)
            || nonblocking(fd.as_raw_fd()).is_err()
        {
            return;
        }
        let text = if mime == "STRING" {
            let Ok(text) = std::str::from_utf8(&source.text) else {
                return;
            };
            let Some(bytes) = text
                .chars()
                .map(|character| u8::try_from(u32::from(character)).ok())
                .collect::<Option<Vec<_>>>()
            else {
                return;
            };
            Arc::new(bytes)
        } else {
            source.text.clone()
        };
        self.transfers.push(SendTransfer {
            fd: File::from(fd),
            text,
            offset: 0,
            deadline: Instant::now() + Duration::from_secs(30),
        });
    }
    fn create_source(
        &mut self,
        id: u64,
        text: Vec<u8>,
        previous: Option<Vec<u8>>,
        qh: &QueueHandle<Self>,
    ) {
        if self.sources.len() >= 4 {
            self.failed = Some("The compositor did not release retired clipboard sources.".into());
            return;
        }
        let source = self.manager.as_ref().unwrap().source(qh, id);
        for mime in FORMATS {
            if *mime != "STRING"
                || std::str::from_utf8(&text).is_ok_and(|v| v.chars().all(|c| u32::from(c) <= 255))
            {
                source.offer(mime);
            }
        }
        self.device.as_ref().unwrap().set(&source);
        self.sources.insert(
            id,
            OwnedSelection {
                source,
                text: Arc::new(text),
                previous: previous.map(Arc::new),
            },
        );
        self.current = id;
    }
    pub fn synced(&mut self, id: u64, conn: &Connection, qh: &QueueHandle<Self>) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        match pending {
            Pending::Read(expected) if expected == id => {
                if let Some(owned) = self.sources.get(&self.current) {
                    self.text(id, OWN, self.current, owned.text.clone());
                    return;
                }
                let Some(offer) = self.selected.clone() else {
                    self.reply(id, 0, self.revision);
                    return;
                };
                let mime = FORMATS
                    .iter()
                    .find(|mime| {
                        self.offers
                            .get(&offer)
                            .is_some_and(|formats| formats.iter().any(|format| format == **mime))
                    })
                    .copied();
                let Some(mime) = mime else {
                    self.reply(id, 0, self.revision);
                    return;
                };
                match UnixStream::pair() {
                    Ok((reader, writer)) => {
                        if let Err(error) = reader.set_nonblocking(true) {
                            self.failure(id, err(error));
                            return;
                        }
                        offer.receive(mime, writer.as_fd());
                        drop(writer);
                        self.pending = Some(Pending::Incoming(Incoming {
                            id,
                            fd: reader,
                            text: Vec::new(),
                            revision: self.revision,
                            latin1: mime == "STRING",
                            deadline: Instant::now() + Duration::from_secs(4),
                        }));
                    }
                    Err(error) => self.failure(id, err(error)),
                }
            }
            Pending::Write(expected) if expected == id => {
                if self.current == id {
                    self.reply(id, OWN, id);
                } else {
                    self.failure(id,"Clipboard ownership was rejected or superseded before the write completed.");
                }
            }
            Pending::Restore {
                id: expected,
                revision,
                text,
            } if expected == id => {
                if revision != self.revision {
                    self.reply(id, 0, 0);
                    return;
                }
                // data-control has no server-side compare/set. The fresh sync
                // rejects already-observed changes; no native atomic CAS is
                // claimed for an external offer racing this request.
                self.create_source(id, text, None, qh);
                self.pending = Some(Pending::Write(id));
                conn.display().sync(qh, id);
            }
            pending => self.pending = Some(pending),
        }
    }
    fn request(&mut self, frame: Frame, conn: &Connection, qh: &QueueHandle<Self>) -> Result<()> {
        if frame.op == DETACH {
            self.disconnect();
            return Ok(());
        }
        if frame.op == CANCEL {
            if frame.id <= self.completed {
                return Ok(());
            }
            if let Some(body) = self.body.take() {
                if body.id != frame.id {
                    self.body = Some(body);
                }
            }
            let pending = self.pending.take();
            match pending {
                Some(Pending::Write(id)) if id == frame.id && self.current == id => {
                    self.reply(id, OWN, id)
                }
                Some(pending) if pending_id(&pending) != frame.id => {
                    self.pending = Some(pending);
                    return Err("Clipboard cancellation belongs to another request.".into());
                }
                _ => self.failure(frame.id, "Clipboard operation cancelled."),
            }
            return Ok(());
        }
        match frame.op {
            READ if self.pending.is_none() && self.body.is_none() => {
                self.pending = Some(Pending::Read(frame.id));
                conn.display().sync(qh, frame.id);
            }
            BEGIN | RESTORE if self.pending.is_none() && self.body.is_none() => {
                let restore = (frame.op == RESTORE).then_some((frame.a, frame.flags & OWN != 0));
                let length = bounded_length(if restore.is_some() { frame.b } else { frame.a })?;
                let previous_length = if restore.is_some() {
                    0
                } else {
                    bounded_length(frame.b)?
                };
                self.pending = Some(Pending::Upload(Upload {
                    id: frame.id,
                    length,
                    previous_length,
                    text: Vec::new(),
                    previous: (frame.op == BEGIN && frame.flags & PREVIOUS != 0).then(Vec::new),
                    restore,
                }));
            }
            DATA => {
                let Some(Pending::Upload(upload)) = &mut self.pending else {
                    return Err("Clipboard data arrived outside an upload.".into());
                };
                if upload.id != frame.id {
                    return Err("Clipboard upload belongs to another request.".into());
                }
                let (buffer, limit) = if frame.flags & PREVIOUS != 0 {
                    (
                        upload
                            .previous
                            .as_mut()
                            .ok_or("Unexpected clipboard recovery text.")?,
                        upload.previous_length,
                    )
                } else {
                    (&mut upload.text, upload.length)
                };
                if buffer.len() + frame.data.len() > limit {
                    return Err("Clipboard upload exceeds its declared length.".into());
                }
                buffer.extend(frame.data);
            }
            COMMIT => {
                let Some(Pending::Upload(upload)) = self.pending.take() else {
                    return Err("Clipboard commit arrived outside an upload.".into());
                };
                if upload.id != frame.id
                    || upload.length != upload.text.len()
                    || upload.previous.as_ref().map_or(0, Vec::len) != upload.previous_length
                    || std::str::from_utf8(&upload.text).is_err()
                    || upload
                        .previous
                        .as_ref()
                        .is_some_and(|v| std::str::from_utf8(v).is_err())
                {
                    return Err("Incomplete or invalid UTF-8 clipboard upload.".into());
                }
                if let Some((expected, owned)) = upload.restore {
                    if owned {
                        if self.current == expected {
                            let source = self.sources.get_mut(&expected).unwrap();
                            source.text = Arc::new(upload.text);
                            source.previous = None;
                            // Update cached serving bytes only. Never reclaim a
                            // newer external selection, even between events.
                            self.reply(frame.id, OWN, expected);
                        } else {
                            self.reply(frame.id, 0, 0);
                        }
                    } else {
                        self.pending = Some(Pending::Restore {
                            id: frame.id,
                            revision: expected,
                            text: upload.text,
                        });
                        conn.display().sync(qh, frame.id);
                    }
                } else {
                    self.create_source(frame.id, upload.text, upload.previous, qh);
                    self.pending = Some(Pending::Write(frame.id));
                    conn.display().sync(qh, frame.id);
                }
            }
            _ => return Err("Invalid or overlapping clipboard request.".into()),
        }
        Ok(())
    }
    fn receive_text(&mut self) {
        let mut incoming = match self.pending.take() {
            Some(Pending::Incoming(v)) => v,
            other => {
                self.pending = other;
                return;
            }
        };
        if incoming.revision != self.revision {
            self.failure(
                incoming.id,
                "The clipboard changed while its text was being read.",
            );
            return;
        }
        if Instant::now() >= incoming.deadline {
            self.failure(incoming.id, "Clipboard text transfer timed out.");
            return;
        }
        let mut bytes = [0; CHUNK];
        // Bounded work per turn; native ownership/cancel events stay responsive.
        for _ in 0..4 {
            match incoming.fd.read(&mut bytes) {
                Ok(0) => {
                    let text = if incoming.latin1 {
                        incoming
                            .text
                            .iter()
                            .map(|byte| char::from(*byte))
                            .collect::<String>()
                            .into_bytes()
                    } else {
                        incoming.text
                    };
                    if text.len() > MAX_TEXT || std::str::from_utf8(&text).is_err() {
                        self.failure(
                            incoming.id,
                            "The clipboard text encoding or length is unsupported.",
                        );
                    } else {
                        self.text(incoming.id, 0, incoming.revision, Arc::new(text));
                    }
                    return;
                }
                Ok(count) => {
                    if incoming.text.len() + count > MAX_TEXT {
                        self.failure(incoming.id, "Clipboard text exceeds the 64 MiB limit.");
                        return;
                    }
                    incoming.text.extend_from_slice(&bytes[..count]);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    self.failure(incoming.id, err(e));
                    return;
                }
            }
        }
        self.pending = Some(Pending::Incoming(incoming));
    }
    fn send_text(&mut self) {
        self.transfers.retain_mut(|transfer| {
            if Instant::now() >= transfer.deadline {
                return false;
            }
            for _ in 0..4 {
                let end = (transfer.offset + CHUNK).min(transfer.text.len());
                match transfer.fd.write(&transfer.text[transfer.offset..end]) {
                    Ok(count) => {
                        transfer.offset += count;
                        if transfer.offset == transfer.text.len() {
                            return false;
                        }
                        if count == 0 {
                            return false;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return true,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => return false,
                }
            }
            true
        });
    }
    fn disconnect(&mut self) {
        self.ipc = None;
        self.body = None;
        self.pending = None;
        if let Some(source) = self.sources.get_mut(&self.current) {
            if let Some(previous) = source.previous.take() {
                source.text = previous;
            }
        }
    }
}
fn pending_id(pending: &Pending) -> u64 {
    match pending {
        Pending::Upload(v) => v.id,
        Pending::Read(id) | Pending::Write(id) => *id,
        Pending::Incoming(v) => v.id,
        Pending::Restore { id, .. } => *id,
    }
}

pub(super) fn serve(stream: UnixStream) -> Result<()> {
    let mut ipc = Wire::new(stream)?;
    let end = Instant::now() + REQUEST_TIMEOUT;
    let hello = loop {
        if let Some(frame) = ipc.receive()? {
            break frame;
        }
        if Instant::now() >= end {
            return Err("Clipboard handshake timed out.".into());
        }
        poll(&mut [fd(ipc.fd(), libc::POLLIN)], Some(end))?;
    };
    if hello.op != HELLO || hello.id != 0 || hello.data.len() != 16 {
        return Err("Invalid private clipboard handshake.".into());
    }
    let mut state = State::new(ipc);
    let prepared = (|| {
        let connection = Connection::connect_to_env().map_err(err)?;
        let mut queue = connection.new_event_queue();
        let qh = queue.handle();
        let registry = connection.display().get_registry(&qh, ());
        queue.roundtrip(&mut state).map_err(err)?;
        protocol::bind(&mut state, &registry, &qh)?;
        queue.roundtrip(&mut state).map_err(err)?;
        if let Some(error) = state.failed.take() {
            return Err(error);
        }
        Ok((connection, queue))
    })();
    let (connection, mut queue) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            let mut frame = Frame::new(WELCOME, 0);
            frame.flags = WELCOME_FAILURE;
            frame.data = error.as_bytes()[..error.len().min(CHUNK)].to_vec();
            state.queue(frame);
            while state.ipc.as_ref().unwrap().wants_write() && Instant::now() < end {
                state.ipc.as_mut().unwrap().flush()?;
                poll(
                    &mut [fd(state.ipc.as_ref().unwrap().fd(), libc::POLLOUT)],
                    Some(end),
                )?;
            }
            return Err(error);
        }
    };
    let qh = queue.handle();
    let mut welcome = Frame::new(WELCOME, 0);
    welcome.a = u64::from(std::process::id());
    welcome.b = MAX_TEXT as u64;
    welcome.flags = state.manager.as_ref().unwrap().capability();
    welcome.data = hello.data;
    state.queue(welcome);
    loop {
        queue.dispatch_pending(&mut state).map_err(err)?;
        if let Some(error) = state.failed.take() {
            return Err(error);
        }
        if let Some(ipc) = &mut state.ipc {
            let received = ipc.receive();
            match received {
                Ok(Some(frame)) => {
                    state.request(frame, &connection, &qh)?;
                }
                Ok(None) => {}
                Err(_) => state.disconnect(),
            }
        }
        state.receive_text();
        state.send_text();
        state.pump_body();
        if let Some(ipc) = &mut state.ipc {
            if ipc.flush().is_err() {
                state.disconnect();
            }
        }
        if state.ipc.is_none() && state.current == 0 && state.transfers.is_empty() {
            return Ok(());
        }
        let flush_blocked = match connection.flush() {
            Ok(()) => false,
            Err(wayland_client::backend::WaylandError::Io(ref io))
                if io.kind() == std::io::ErrorKind::WouldBlock =>
            {
                true
            }
            Err(e) => return Err(err(e)),
        };
        let Some(guard) = queue.prepare_read() else {
            continue;
        };
        let mut fds = vec![fd(
            connection.as_fd().as_raw_fd(),
            libc::POLLIN | if flush_blocked { libc::POLLOUT } else { 0 },
        )];
        if let Some(ipc) = &state.ipc {
            fds.push(fd(
                ipc.fd(),
                libc::POLLIN | if ipc.wants_write() { libc::POLLOUT } else { 0 },
            ));
        }
        if let Some(Pending::Incoming(incoming)) = &state.pending {
            fds.push(fd(incoming.fd.as_raw_fd(), libc::POLLIN));
        }
        for transfer in &state.transfers {
            fds.push(fd(transfer.fd.as_raw_fd(), libc::POLLOUT));
        }
        let mut deadline = state
            .transfers
            .iter()
            .map(|v| v.deadline)
            .chain(if let Some(Pending::Incoming(v)) = &state.pending {
                Some(v.deadline)
            } else {
                None
            })
            .min();
        // Buffered output needs the next bounded chunk, without a fixed wait.
        if state.body.is_some() && state.ipc.as_ref().is_some_and(|v| !v.wants_write()) {
            deadline = Some(Instant::now());
        }
        poll(&mut fds, deadline)?;
        if fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(ref io))
                    if io.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(err(error)),
            }
        } else {
            drop(guard);
        }
    }
}
