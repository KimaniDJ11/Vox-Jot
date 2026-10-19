//! X11's clipboard is a live selection owner, not a stored string. Own that
//! window and its transfers; XFixes revisions distinguish identical re-copies.
//! All connection/atom preparation and event serving run off the UI thread.
use crate::cancellation::{Cancellation, CancellationScope};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::{fd::AsRawFd, unix::net::UnixStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Property,
    SelectionNotifyEvent, SelectionRequestEvent, Window, WindowClass, SELECTION_NOTIFY_EVENT,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, CURRENT_TIME, NONE};

type Result<T> = std::result::Result<T, String>;
const READ_TIMEOUT: Duration = Duration::from_secs(4);
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_TEXT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Receipt {
    connection: uuid::Uuid,
    owner: Window,
    // Our window has a local write generation. External owners have an XFixes
    // event revision, including reassertions by the very same owner window.
    revision: u64,
    // A property event strictly newer than ownership is a timestamp fence for
    // ordinary CurrentTime/newer-input copies. Evidence, not owner identity.
    read_after_owner_time: bool,
}
impl PartialEq for Receipt {
    fn eq(&self, other: &Self) -> bool {
        self.connection == other.connection
            && self.owner == other.owner
            && self.revision == other.revision
    }
}
impl Eq for Receipt {}

#[derive(Debug)]
pub(crate) struct Snapshot {
    pub(crate) text: Option<String>,
    pub(crate) receipt: Receipt,
}

enum Request {
    Read(Arc<Cancellation>, mpsc::Sender<Result<Snapshot>>),
    Write(String, Arc<Cancellation>, mpsc::Sender<Result<Receipt>>),
    Restore(Receipt, String, mpsc::Sender<Result<bool>>),
    Stop,
}

pub(crate) struct Clipboard {
    session: uuid::Uuid,
    owned: Arc<AtomicU64>,
    requests: mpsc::Sender<Request>,
    wake: Arc<Mutex<UnixStream>>,
    worker: Mutex<Option<JoinHandle<()>>>,
    shutdown: Arc<Cancellation>,
}

impl Clipboard {
    /// Starts warm preparation without waiting on native startup/UI work.
    pub(crate) fn start(display: Option<String>) -> Result<Self> {
        let session = uuid::Uuid::new_v4();
        let owned = Arc::new(AtomicU64::new(0));
        let owned_worker = owned.clone();
        let (requests, received) = mpsc::channel();
        let (wake, mut wake_reader) = UnixStream::pair().map_err(err)?;
        wake.set_nonblocking(true).map_err(err)?;
        wake_reader.set_nonblocking(true).map_err(err)?;
        let wake = Arc::new(Mutex::new(wake));
        let worker = std::thread::Builder::new()
            .name("vox-jot-x11-clipboard".into())
            .spawn(move || {
                let mut native = Native::connect(display.as_deref());
                if let Ok(native) = &mut native {
                    native.id = session;
                    native.owned = owned_worker.clone();
                }
                loop {
                    let processed_request = if let Ok(request) = received.try_recv() {
                        match request {
                            Request::Stop => {
                                if let Ok(native) = &mut native {
                                    if let Err(error) = native.save_targets(&mut wake_reader) {
                                        log::warn!("X11 clipboard manager handoff: {error}");
                                    }
                                }
                                return;
                            }
                            Request::Read(cancel, reply) => {
                                let result = match &mut native {
                                    Ok(native) => native.read(&cancel, &mut wake_reader),
                                    Err(error) => Err(error.clone()),
                                };
                                let _ = reply.send(result);
                            }
                            Request::Write(text, cancel, reply) => {
                                let result = match &mut native {
                                    Ok(native) => native.write(text, &cancel, CURRENT_TIME),
                                    Err(error) => Err(error.clone()),
                                };
                                let _ = reply.send(result);
                            }
                            Request::Restore(receipt, text, reply) => {
                                let result = match &mut native {
                                    Ok(native) => native.restore(receipt, text),
                                    Err(error) => Err(error.clone()),
                                };
                                let _ = reply.send(result);
                            }
                        }
                        true
                    } else {
                        false
                    };
                    match &mut native {
                        Ok(context) => {
                            if let Err(error) = context.drain().and_then(|_| {
                                if processed_request {
                                    return Ok(());
                                }
                                let deadline = context
                                    .transfers
                                    .values()
                                    .map(|transfer| transfer.deadline)
                                    .min();
                                context
                                    .wait(&mut wake_reader, deadline, &Cancellation::default())
                                    .map(|_| ())
                            }) {
                                // A dead connection invalidates every receipt. Do not
                                // reconnect and replay clipboard writes automatically.
                                native = Err(error);
                                owned_worker.store(0, Ordering::Release);
                            }
                        }
                        Err(_) => match received.recv() {
                            Ok(Request::Stop) | Err(_) => return,
                            Ok(request) => {
                                let error = native.as_ref().err().unwrap().clone();
                                match request {
                                    Request::Read(_, reply) => {
                                        let _ = reply.send(Err(error));
                                    }
                                    Request::Write(_, _, reply) => {
                                        let _ = reply.send(Err(error));
                                    }
                                    Request::Restore(_, _, reply) => {
                                        let _ = reply.send(Err(error));
                                    }
                                    Request::Stop => unreachable!(),
                                }
                            }
                        },
                    }
                }
            })
            .map_err(err)?;
        Ok(Self {
            session,
            owned,
            requests,
            wake,
            worker: Mutex::new(Some(worker)),
            shutdown: Arc::new(Cancellation::default()),
        })
    }

    fn wake(&self) {
        let _ = self
            .wake
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .write(&[1]);
    }

    fn receive<T>(&self, request: Request, reply: mpsc::Receiver<Result<T>>) -> Result<T> {
        self.requests
            .send(request)
            .map_err(|_| "The X11 clipboard service stopped.")?;
        self.wake();
        reply
            .recv()
            .map_err(|_| "The X11 clipboard worker stopped.".to_string())?
    }

    pub(crate) fn read(&self, cancellation: &Cancellation) -> Result<Snapshot> {
        let scope = CancellationScope::child(cancellation);
        let token = scope.token();
        let child = Arc::downgrade(&token);
        let _shutdown = self.shutdown.subscribe(move || {
            if let Some(child) = child.upgrade() {
                child.cancel();
            }
        });
        let wake = self.wake.clone();
        let _registration = token.subscribe(move || {
            let _ = wake.lock().unwrap_or_else(|e| e.into_inner()).write(&[1]);
        });
        let (reply, received) = mpsc::channel();
        self.receive(Request::Read(token, reply), received)
    }

    pub(crate) fn write(&self, text: String, cancellation: &Cancellation) -> Result<Receipt> {
        let scope = CancellationScope::child(cancellation);
        let token = scope.token();
        let child = Arc::downgrade(&token);
        let _shutdown = self.shutdown.subscribe(move || {
            if let Some(child) = child.upgrade() {
                child.cancel();
            }
        });
        let (reply, received) = mpsc::channel();
        self.receive(Request::Write(text, token, reply), received)
    }

    /// Compare and restore on the native owner, without reading plaintext or
    /// accepting a later identical copy as ours. Errors leave recovery pending.
    pub(crate) fn restore(&self, receipt: Receipt, text: String) -> Result<bool> {
        let (reply, received) = mpsc::channel();
        self.receive(Request::Restore(receipt, text, reply), received)
    }

    pub(crate) fn stop(&self) {
        self.owned.store(0, Ordering::Release);
        self.shutdown.cancel();
        let mut worker = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(worker) = worker.take() {
            let _ = self.requests.send(Request::Stop);
            self.wake();
            if worker.join().is_err() {
                log::warn!("The X11 clipboard worker panicked during shutdown.");
            }
        }
    }
    pub(crate) fn is_owned(&self, receipt: Receipt) -> bool {
        receipt.connection == self.session
            && receipt.revision != 0
            && self.owned.load(Ordering::Acquire) == receipt.revision
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Atoms {
    clipboard: Atom,
    property: Atom,
    targets: Atom,
    timestamp: Atom,
    incr: Atom,
    manager: Atom,
    save_targets: Atom,
    formats: Vec<Atom>,
}

struct Transfer {
    target: Atom,
    bytes: Arc<Vec<u8>>,
    offset: usize,
    deadline: Instant,
}

struct Native {
    owned: Arc<AtomicU64>,
    connection: RustConnection,
    id: uuid::Uuid,
    window: Window,
    atoms: Atoms,
    text: Arc<Vec<u8>>,
    write_generation: u64,
    external_revision: u64,
    selection_timestamp: u32,
    transfers: HashMap<(Window, Atom), Transfer>,
    incoming: Vec<Event>,
    chunk_bytes: usize,
}

impl Native {
    fn connect(display: Option<&str>) -> Result<Self> {
        let (connection, screen) =
            x11rb::connect(display).map_err(|e| format!("X11 clipboard connection: {e}"))?;
        connection
            .xfixes_query_version(5, 0)
            .map_err(err)?
            .reply()
            .map_err(err)?;
        let root = connection.setup().roots[screen].root;
        let window = connection.generate_id().map_err(err)?;
        connection
            .create_window(
                COPY_DEPTH_FROM_PARENT,
                window,
                root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )
            .map_err(err)?
            .check()
            .map_err(err)?;
        let names = [
            "CLIPBOARD",
            "VOX_JOT_CLIPBOARD",
            "TARGETS",
            "TIMESTAMP",
            "INCR",
            "CLIPBOARD_MANAGER",
            "SAVE_TARGETS",
            "UTF8_STRING",
            "text/plain;charset=utf-8",
            "text/plain;charset=UTF-8",
            "STRING",
            "TEXT",
            "text/plain",
        ];
        let cookies = names
            .iter()
            .map(|name| connection.intern_atom(false, name.as_bytes()).map_err(err))
            .collect::<Result<Vec<_>>>()?;
        let values = cookies
            .into_iter()
            .map(|cookie| cookie.reply().map(|reply| reply.atom).map_err(err))
            .collect::<Result<Vec<_>>>()?;
        let atoms = Atoms {
            clipboard: values[0],
            property: values[1],
            targets: values[2],
            timestamp: values[3],
            incr: values[4],
            manager: values[5],
            save_targets: values[6],
            formats: values[7..].to_vec(),
        };
        connection
            .xfixes_select_selection_input(
                window,
                atoms.clipboard,
                SelectionEventMask::SET_SELECTION_OWNER
                    | SelectionEventMask::SELECTION_WINDOW_DESTROY
                    | SelectionEventMask::SELECTION_CLIENT_CLOSE,
            )
            .map_err(err)?
            .check()
            .map_err(err)?;
        let chunk_bytes = (connection.maximum_request_bytes().saturating_sub(128)).min(64 * 1024);
        Ok(Self {
            owned: Arc::new(AtomicU64::new(0)),
            connection,
            id: uuid::Uuid::new_v4(),
            window,
            atoms,
            text: Arc::new(Vec::new()),
            write_generation: 0,
            external_revision: 0,
            selection_timestamp: 0,
            transfers: HashMap::new(),
            incoming: Vec::new(),
            chunk_bytes,
        })
    }

    fn receipt(&mut self) -> Result<Receipt> {
        // This is also the ordering fence already required to read a foreign
        // selection. Drain all preceding XFixes notifications before comparing.
        let owner = self
            .connection
            .get_selection_owner(self.atoms.clipboard)
            .map_err(err)?
            .reply()
            .map_err(err)?
            .owner;
        self.drain()?;
        Ok(Receipt {
            connection: self.id,
            owner,
            revision: if owner == self.window {
                self.write_generation
            } else {
                self.external_revision
            },
            read_after_owner_time: false,
        })
    }

    fn write(
        &mut self,
        text: String,
        cancellation: &Cancellation,
        timestamp: u32,
    ) -> Result<Receipt> {
        if cancellation.is_cancelled() {
            return Err("Clipboard write cancelled.".into());
        }
        self.replace_text(text)?;
        self.connection
            .set_selection_owner(self.window, self.atoms.clipboard, timestamp)
            .map_err(err)?;
        self.connection.flush().map_err(err)?;
        self.owned.store(self.write_generation, Ordering::Release);
        Ok(Receipt {
            connection: self.id,
            owner: self.window,
            revision: self.write_generation,
            read_after_owner_time: false,
        })
    }

    fn restore(&mut self, expected: Receipt, text: String) -> Result<bool> {
        if self.receipt()? != expected {
            return Ok(false);
        }
        if expected.owner == self.window {
            // Do not reacquire the selection. A user copy after the check must
            // win, including another client copying in the same millisecond.
            // Existing INCR readers retain their original immutable snapshot.
            self.replace_text(text)?;
            return Ok(true);
        }
        // X11 has millisecond timestamps rather than a selection CAS. Reclaim
        // only after a data event proves the server has advanced beyond this
        // ownership timestamp. A subsequent CurrentTime/newer-input copy has
        // a newer timestamp and rejects our old conditional write. X11 clients
        // explicitly reusing old timestamps do not provide a native atomic CAS.
        // No extra native request, server grab or timed wait is necessary.
        if !expected.read_after_owner_time {
            return Err("The clipboard changed too recently to safely restore it.".into());
        }
        let timestamp = self.selection_timestamp;
        if timestamp == CURRENT_TIME {
            return Err("X11 clipboard ownership timestamp is unavailable.".into());
        }
        self.write(text, &Cancellation::default(), timestamp)?;
        Ok(true)
    }

    fn replace_text(&mut self, text: String) -> Result<()> {
        if text.len() > MAX_TEXT_BYTES {
            return Err("Clipboard text exceeds 64 MiB.".into());
        }
        self.text = Arc::new(text.into_bytes());
        self.write_generation = self.write_generation.wrapping_add(1);
        self.owned.store(self.write_generation, Ordering::Release);
        Ok(())
    }

    fn read(&mut self, cancellation: &Cancellation, wake: &mut UnixStream) -> Result<Snapshot> {
        if cancellation.is_cancelled() {
            return Err("Clipboard read cancelled.".into());
        }
        self.incoming.clear();
        let receipt = self.receipt()?;
        if receipt.owner == NONE {
            return Ok(Snapshot {
                text: None,
                receipt,
            });
        }
        if receipt.owner == self.window {
            return Ok(Snapshot {
                text: Some(String::from_utf8(self.text.as_ref().clone()).map_err(err)?),
                receipt,
            });
        }
        let reader = self.connection.generate_id().map_err(err)?;
        self.connection
            .create_window(
                COPY_DEPTH_FROM_PARENT,
                reader,
                self.connection.setup().roots[0].root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )
            .map_err(err)?;
        let result = self.read_foreign(receipt, reader, cancellation, wake);
        // Always retire a requestor, including cancellation/timeout/INCR failure.
        let cleanup = self
            .connection
            .destroy_window(reader)
            .map_err(err)
            .and_then(|_| self.connection.flush().map_err(err));
        match result {
            Ok(snapshot) => cleanup.map(|_| snapshot),
            Err(error) => Err(error),
        }
    }

    fn read_foreign(
        &mut self,
        mut receipt: Receipt,
        reader: Window,
        cancellation: &Cancellation,
        wake: &mut UnixStream,
    ) -> Result<Snapshot> {
        let deadline = Instant::now() + READ_TIMEOUT;
        for target in self.atoms.formats.clone() {
            self.connection
                .delete_property(reader, self.atoms.property)
                .map_err(err)?;
            self.connection
                .convert_selection(
                    reader,
                    self.atoms.clipboard,
                    target,
                    self.atoms.property,
                    CURRENT_TIME,
                )
                .map_err(err)?;
            self.connection.flush().map_err(err)?;
            let notification = loop {
                self.drain()?;
                if self.external_revision != receipt.revision {
                    return Err("The clipboard changed while reading text.".into());
                }
                if let Some(index) = self.incoming.iter().position(|event| {
                    matches!(event, Event::SelectionNotify(event)
                    if event.requestor == reader && event.selection == self.atoms.clipboard && event.target == target)
                }) {
                    let Event::SelectionNotify(event) = self.incoming.remove(index) else {
                        unreachable!()
                    };
                    break event;
                }
                self.wait_for_transfer(wake, deadline, cancellation)?;
            };
            if notification.property == NONE {
                continue;
            }
            let property = self
                .connection
                .get_property(
                    false,
                    reader,
                    self.atoms.property,
                    AtomEnum::ANY,
                    0,
                    (MAX_TEXT_BYTES / 4) as u32,
                )
                .map_err(err)?
                .reply()
                .map_err(err)?;
            let mut actual_type = property.type_;
            if actual_type != self.atoms.incr
                && (!self.atoms.formats.contains(&actual_type) || property.format != 8)
            {
                continue;
            }
            let bytes = if actual_type == self.atoms.incr {
                self.drain()?;
                self.incoming.retain(|event| !matches!(event, Event::PropertyNotify(event) if event.window == reader));
                self.connection
                    .delete_property(reader, self.atoms.property)
                    .map_err(err)?;
                self.connection.flush().map_err(err)?;
                let mut bytes = Vec::new();
                loop {
                    self.drain()?;
                    if self.external_revision != receipt.revision {
                        return Err("The clipboard changed during text transfer.".into());
                    }
                    if let Some(index) = self.incoming.iter().position(|event| matches!(event, Event::PropertyNotify(event)
                        if event.window == reader && event.atom == self.atoms.property && event.state == Property::NEW_VALUE)) {
                        let Event::PropertyNotify(event) = self.incoming.remove(index) else { unreachable!() };
                        receipt.read_after_owner_time |= newer_timestamp(event.time, self.selection_timestamp);
                        let chunk = self.connection.get_property(true, reader, self.atoms.property, AtomEnum::ANY, 0, (MAX_TEXT_BYTES / 4) as u32).map_err(err)?.reply().map_err(err)?;
                        if actual_type == self.atoms.incr { actual_type = chunk.type_; }
                        if chunk.format != 8 || chunk.type_ != actual_type || !self.atoms.formats.contains(&actual_type) {
                            return Err("The clipboard owner sent an invalid text transfer.".into());
                        }
                        if chunk.bytes_after != 0 || bytes.len() + chunk.value.len() > MAX_TEXT_BYTES { return Err("Clipboard text exceeds 64 MiB.".into()); }
                        if chunk.value.is_empty() { break; }
                        bytes.extend(chunk.value);
                    } else { self.wait_for_transfer(wake, deadline, cancellation)?; }
                }
                bytes
            } else {
                if property.bytes_after != 0 {
                    return Err("Clipboard text exceeds 64 MiB.".into());
                }
                property.value
            };
            self.drain()?;
            if self.external_revision != receipt.revision {
                return Err("The clipboard changed while reading text.".into());
            }
            receipt.read_after_owner_time |= self.incoming.iter().any(|event| matches!(event,
                Event::PropertyNotify(event) if event.window == reader && event.atom == self.atoms.property
                    && event.state == Property::NEW_VALUE && newer_timestamp(event.time, self.selection_timestamp)));
            // Owners may answer a UTF-8 request with their actual STRING type.
            // Decode the declared property encoding, never arbitrary MIME bytes.
            let text = if actual_type == u32::from(AtomEnum::STRING) {
                bytes.into_iter().map(char::from).collect()
            } else {
                String::from_utf8(bytes).map_err(|_| "Clipboard text is not valid UTF-8.")?
            };
            return Ok(Snapshot {
                text: Some(text),
                receipt,
            });
        }
        Ok(Snapshot {
            text: None,
            receipt,
        })
    }

    fn serve(&mut self, request: SelectionRequestEvent) -> Result<()> {
        let property = if request.property == NONE {
            request.target
        } else {
            request.property
        };
        let mut response = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property: NONE,
        };
        if request.selection == self.atoms.clipboard && request.owner == self.window {
            if request.target == self.atoms.targets {
                let mut targets = self.atoms.formats.clone();
                targets.extend([self.atoms.targets, self.atoms.timestamp]);
                self.connection
                    .change_property32(
                        PropMode::REPLACE,
                        request.requestor,
                        property,
                        AtomEnum::ATOM,
                        &targets,
                    )
                    .map_err(err)?;
                response.property = property;
            } else if request.target == self.atoms.timestamp {
                self.connection
                    .change_property32(
                        PropMode::REPLACE,
                        request.requestor,
                        property,
                        AtomEnum::INTEGER,
                        &[self.selection_timestamp],
                    )
                    .map_err(err)?;
                response.property = property;
            } else if self.atoms.formats.contains(&request.target) {
                // TEXT is a polymorphic request; declare the encoding actually
                // served instead of incorrectly labelling UTF-8 bytes as TEXT.
                let encoding = if request.target == self.atoms.formats[4] {
                    self.atoms.formats[0]
                } else {
                    request.target
                };
                let bytes = if request.target == u32::from(AtomEnum::STRING) {
                    Arc::new(
                        String::from_utf8_lossy(&self.text)
                            .chars()
                            .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
                            .collect(),
                    )
                } else {
                    self.text.clone()
                };
                if bytes.len() <= self.chunk_bytes {
                    self.connection
                        .change_property8(
                            PropMode::REPLACE,
                            request.requestor,
                            property,
                            encoding,
                            &bytes,
                        )
                        .map_err(err)?;
                    response.property = property;
                } else if self.transfers.len() < 8 {
                    self.connection
                        .change_window_attributes(
                            request.requestor,
                            &x11rb::protocol::xproto::ChangeWindowAttributesAux::new()
                                .event_mask(EventMask::PROPERTY_CHANGE),
                        )
                        .map_err(err)?;
                    self.connection
                        .change_property32(
                            PropMode::REPLACE,
                            request.requestor,
                            property,
                            self.atoms.incr,
                            &[bytes.len() as u32],
                        )
                        .map_err(err)?;
                    self.transfers.insert(
                        (request.requestor, property),
                        Transfer {
                            target: encoding,
                            bytes,
                            offset: 0,
                            deadline: Instant::now() + TRANSFER_TIMEOUT,
                        },
                    );
                    response.property = property;
                }
            }
        }
        self.connection
            .send_event(false, request.requestor, EventMask::NO_EVENT, response)
            .map_err(err)?;
        self.connection.flush().map_err(err)
    }

    fn drain(&mut self) -> Result<()> {
        self.transfers
            .retain(|_, transfer| transfer.deadline > Instant::now());
        while let Some(event) = self.connection.poll_for_event().map_err(err)? {
            match event {
                Event::XfixesSelectionNotify(event) => {
                    self.owned.store(
                        if event.owner == self.window {
                            self.write_generation
                        } else {
                            0
                        },
                        Ordering::Release,
                    );
                    self.external_revision = self.external_revision.wrapping_add(1);
                    self.selection_timestamp = event.selection_timestamp;
                }
                Event::SelectionRequest(event) => self.serve(event)?,
                Event::PropertyNotify(event)
                    if event.state == Property::DELETE && event.window != self.window =>
                {
                    if let Some(transfer) = self.transfers.get_mut(&(event.window, event.atom)) {
                        let end = (transfer.offset + self.chunk_bytes).min(transfer.bytes.len());
                        self.connection
                            .change_property8(
                                PropMode::REPLACE,
                                event.window,
                                event.atom,
                                transfer.target,
                                &transfer.bytes[transfer.offset..end],
                            )
                            .map_err(err)?;
                        if end == transfer.offset {
                            self.transfers.remove(&(event.window, event.atom));
                        } else {
                            transfer.offset = end;
                        }
                        self.connection.flush().map_err(err)?;
                    }
                }
                Event::SelectionNotify(_) | Event::PropertyNotify(_) => {
                    if self.incoming.len() < 1024 {
                        self.incoming.push(event);
                    }
                }
                // A requestor may vanish mid-INCR; its BadWindow is local to
                // that transfer, not a reason to kill the clipboard owner.
                Event::Error(error) => log::debug!("X11 clipboard client error: {error:?}"),
                _ => (),
            }
        }
        Ok(())
    }

    fn wait(
        &self,
        wake: &mut UnixStream,
        deadline: Option<Instant>,
        cancellation: &Cancellation,
    ) -> Result<bool> {
        loop {
            if cancellation.is_cancelled() {
                return Err("Clipboard read cancelled.".into());
            }
            let timeout =
                deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
            if timeout == Some(Duration::ZERO) {
                return Ok(false);
            }
            let timeout_ms = timeout.map_or(-1, |timeout| {
                timeout.as_millis().max(1).min(i32::MAX as u128) as i32
            });
            let mut fds = [
                libc::pollfd {
                    fd: self.connection.stream().as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: wake.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            let status = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, timeout_ms) };
            if status < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err(error));
            }
            if fds[1].revents != 0 {
                let mut bytes = [0; 128];
                while wake.read(&mut bytes).is_ok_and(|count| count != 0) {}
            }
            if cancellation.is_cancelled() {
                return Err("Clipboard read cancelled.".into());
            }
            if fds[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                return Err("The X11 clipboard server disconnected.".into());
            }
            if status != 0 {
                return Ok(true);
            }
        }
    }

    fn wait_for_transfer(
        &self,
        wake: &mut UnixStream,
        deadline: Instant,
        cancellation: &Cancellation,
    ) -> Result<()> {
        if self.wait(wake, Some(deadline), cancellation)? {
            Ok(())
        } else {
            Err("The X11 clipboard owner did not respond in time.".into())
        }
    }

    fn save_targets(&mut self, wake: &mut UnixStream) -> Result<()> {
        if self.receipt()?.owner != self.window {
            return Ok(());
        }
        let manager = self
            .connection
            .get_selection_owner(self.atoms.manager)
            .map_err(err)?
            .reply()
            .map_err(err)?
            .owner;
        if manager == NONE {
            return Ok(());
        }
        self.connection
            .change_property32(
                PropMode::REPLACE,
                self.window,
                self.atoms.property,
                AtomEnum::ATOM,
                &[self.atoms.formats[0]],
            )
            .map_err(err)?;
        self.connection
            .convert_selection(
                self.window,
                self.atoms.manager,
                self.atoms.save_targets,
                self.atoms.property,
                CURRENT_TIME,
            )
            .map_err(err)?;
        self.connection.flush().map_err(err)?;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.drain()?;
            if let Some(index) = self.incoming.iter().position(|event| matches!(event, Event::SelectionNotify(event) if event.selection == self.atoms.manager)) {
                let Event::SelectionNotify(event) = self.incoming.remove(index) else { unreachable!() };
                return if event.property == NONE { Err("Clipboard manager rejected SAVE_TARGETS.".into()) } else { Ok(()) };
            }
            self.wait_for_transfer(wake, deadline, &Cancellation::default())?;
        }
    }
}

fn err(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn newer_timestamp(after: u32, before: u32) -> bool {
    let elapsed = after.wrapping_sub(before);
    elapsed != 0 && elapsed < (1 << 31)
}

#[cfg(test)]
#[path = "x11_clipboard_tests.rs"]
mod tests;
