//! App-owned warm Wayland selection process. Its private inherited channel is
//! unrelated to the public Local API. A helper never simulates input or replays.
use crate::cancellation::{Cancellation, CancellationScope};
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

mod helper;
mod protocol;
#[cfg(test)]
mod tests;
mod wire;
use wire::*;
type Result<T> = std::result::Result<T, String>;
const MAX_TEXT: usize = 64 * 1024 * 1024;
#[cfg(target_os = "linux")]
pub(crate) const HELPER_ARGUMENT: &str = "--vox-jot-private-wayland-clipboard-v1";
fn err(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Receipt {
    session: uuid::Uuid,
    generation: u64,
    owned: bool,
}
pub(crate) struct Snapshot {
    pub text: Option<String>,
    pub receipt: Receipt,
}
enum Operation {
    Ready,
    Read,
    Write {
        text: String,
        previous: Option<String>,
    },
    Restore {
        receipt: Receipt,
        text: String,
    },
}
struct Reply {
    flags: u16,
    generation: u64,
    text: Option<String>,
}
#[derive(Default)]
struct Completion {
    // Queued -> running or abandoned. Only an unstarted operation can return
    // early; a started write must drain and return its committed receipt.
    phase: AtomicU8,
    result: Mutex<Option<Result<Reply>>>,
    changed: Condvar,
}
impl Completion {
    fn finish(&self, value: Result<Reply>) {
        let mut result = self.result.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(self.phase.load(Ordering::Acquire), 0 | 1) {
            *result = Some(value);
            self.phase.store(3, Ordering::Release);
            self.changed.notify_all();
        }
    }
}
enum Request {
    Run(Option<Operation>, Arc<Cancellation>, Arc<Completion>),
    Stop,
}
impl Drop for Request {
    fn drop(&mut self) {
        if let Self::Run(_, _, completion) = self {
            if matches!(completion.phase.load(Ordering::Acquire), 0 | 1) {
                completion.finish(Err(
                    "The Wayland clipboard worker stopped before completion; text was not replayed.".into(),
                ));
            }
        }
    }
}
pub(crate) struct Clipboard {
    session: uuid::Uuid,
    requests: mpsc::Sender<Request>,
    wake: Arc<Mutex<UnixStream>>,
    worker: Mutex<Option<JoinHandle<()>>>,
    shutdown: Arc<Cancellation>,
    owned: Arc<AtomicU64>,
}

impl Clipboard {
    #[cfg(target_os = "linux")]
    pub(crate) fn start() -> Result<Self> {
        Self::launch(Command::new(std::env::current_exe().map_err(err)?).arg(HELPER_ARGUMENT))
    }

    fn launch(command: &mut Command) -> Result<Self> {
        let (parent, child_socket) = UnixStream::pair().map_err(err)?;
        let (wake, wake_reader) = UnixStream::pair().map_err(err)?;
        wake.set_nonblocking(true).map_err(err)?;
        wake_reader.set_nonblocking(true).map_err(err)?;
        let owned = Arc::new(AtomicU64::new(0));
        let owned_worker = owned.clone();
        let session = uuid::Uuid::new_v4();
        command
            .stdin(Stdio::from(OwnedFd::from(child_socket)))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .env_remove("WAYLAND_SOCKET");
        #[cfg(test)]
        command.stderr(Stdio::inherit());
        let child = command
            .spawn()
            .map_err(|e| format!("Could not start the app's Wayland clipboard helper: {e}"))?;
        let child = StartingChild(Some(child));
        let (sent, received) = mpsc::channel();
        let worker = std::thread::Builder::new()
            .name("vox-jot-wayland-clipboard".into())
            .spawn(move || {
                serve_parent(parent, child, session, owned_worker, received, wake_reader)
            })
            .map_err(err)?;
        Ok(Self {
            session,
            requests: sent,
            wake: Arc::new(Mutex::new(wake)),
            worker: Mutex::new(Some(worker)),
            shutdown: Arc::new(Cancellation::default()),
            owned,
        })
    }
    fn run(&self, operation: Operation, cancellation: &Cancellation) -> Result<Reply> {
        let scope = CancellationScope::child(cancellation);
        let token = scope.token();
        let weak = Arc::downgrade(&token);
        let _shutdown = self.shutdown.subscribe(move || {
            if let Some(token) = weak.upgrade() {
                token.cancel();
            }
        });
        let wake = self.wake.clone();
        let completion = Arc::new(Completion::default());
        let changed = completion.clone();
        let _cancel = token.subscribe(move || {
            let _ = wake.lock().unwrap_or_else(|e| e.into_inner()).write(&[1]);
            let _lock = changed.result.lock().unwrap_or_else(|e| e.into_inner());
            changed.changed.notify_all();
        });
        self.requests
            .send(Request::Run(
                Some(operation),
                token.clone(),
                completion.clone(),
            ))
            .map_err(|_| "The Wayland clipboard worker stopped.".to_string())?;
        let _ = self
            .wake
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .write(&[1]);
        let mut result = completion.result.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(result) = result.take() {
                return result;
            }
            if token.is_cancelled()
                && completion
                    .phase
                    .compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                return Err("Clipboard operation cancelled before it started.".into());
            }
            result = completion
                .changed
                .wait(result)
                .unwrap_or_else(|e| e.into_inner());
        }
    }
    /// Warm readiness/capability check. Called by background setup, never input.
    pub(crate) fn ready(&self) -> Result<()> {
        self.run(Operation::Ready, &Cancellation::default())
            .map(|_| ())
    }
    pub(crate) fn read(&self, token: &Cancellation) -> Result<Snapshot> {
        let reply = self.run(Operation::Read, token)?;
        Ok(Snapshot {
            text: reply.text,
            receipt: Receipt {
                session: self.session,
                generation: reply.generation,
                owned: reply.flags & OWN != 0,
            },
        })
    }
    pub(crate) fn write(
        &self,
        text: String,
        previous: Option<String>,
        token: &Cancellation,
    ) -> Result<Receipt> {
        let reply = self.run(Operation::Write { text, previous }, token)?;
        Ok(Receipt {
            session: self.session,
            generation: reply.generation,
            owned: true,
        })
    }
    pub(crate) fn restore(&self, receipt: Receipt, text: String) -> Result<bool> {
        if receipt.session != self.session {
            return Ok(false);
        }
        self.run(
            Operation::Restore { receipt, text },
            &Cancellation::default(),
        )
        .map(|reply| reply.flags & OWN != 0)
    }
    /// Cache only: no new compositor request/wait on the input path.
    pub(crate) fn is_owned(&self, receipt: Receipt) -> bool {
        receipt.session == self.session
            && receipt.owned
            && receipt.generation != 0
            && self.owned.load(Ordering::Acquire) == receipt.generation
    }
    pub(crate) fn stop(&self) {
        self.shutdown.cancel();
        if let Some(worker) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = self.requests.send(Request::Stop);
            let _ = self
                .wake
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .write(&[1]);
            let _ = worker.join();
        }
    }
}
impl Drop for Clipboard {
    fn drop(&mut self) {
        self.stop();
    }
}

struct StartingChild(Option<Child>);
impl StartingChild {
    fn reap(mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.wait();
        }
    }
}
impl Drop for StartingChild {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
fn serve_parent(
    parent: UnixStream,
    child: StartingChild,
    session: uuid::Uuid,
    owned_worker: Arc<AtomicU64>,
    received: mpsc::Receiver<Request>,
    mut wake_reader: UnixStream,
) {
    let mut transport = Transport::connect(parent, child, session, owned_worker.clone());
    let mut sequence = 0;
    loop {
        while let Ok(mut request) = received.try_recv() {
            match &mut request {
                Request::Stop => {
                    if let Ok(transport) = &mut transport {
                        transport.detach();
                    }
                    return;
                }
                Request::Run(operation, token, completion) => {
                    if completion
                        .phase
                        .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                        .is_err()
                    {
                        continue;
                    }
                    sequence += 1;
                    let result = match &mut transport {
                        Ok(transport) => transport.request(
                            sequence,
                            operation.take().unwrap(),
                            token,
                            &mut wake_reader,
                        ),
                        Err(error) => Err(error.clone()),
                    };
                    let broken = transport.as_ref().is_ok_and(|transport| transport.broken);
                    completion.finish(result);
                    if broken {
                        transport = Err(
                            "The Wayland clipboard connection stopped; text was not replayed."
                                .into(),
                        );
                    }
                }
            }
        }
        let mut fds = vec![fd(
            std::os::fd::AsRawFd::as_raw_fd(&wake_reader),
            libc::POLLIN,
        )];
        if let Ok(transport) = &transport {
            fds.push(fd(transport.wire.fd(), libc::POLLIN));
        }
        if poll(&mut fds, None).is_err() {
            return;
        }
        let mut buffer = [0; 128];
        let _ = wake_reader.read(&mut buffer);
        if let Ok(transport) = &mut transport {
            if let Err(error) = transport.drain_idle() {
                owned_worker.store(0, Ordering::Release);
                transport.broken = true;
                log::warn!("Wayland clipboard stopped: {error}");
            }
        }
        if transport.as_ref().is_ok_and(|transport| transport.broken) {
            transport =
                Err("The Wayland clipboard connection stopped; text was not replayed.".into());
        }
    }
}

struct Transport {
    wire: Wire,
    child: Option<Child>,
    owned: Arc<AtomicU64>,
    broken: bool,
}
impl Transport {
    fn connect(
        stream: UnixStream,
        mut child: StartingChild,
        session: uuid::Uuid,
        owned: Arc<AtomicU64>,
    ) -> Result<Self> {
        let mut value = Self {
            wire: Wire::new(stream)?,
            child: child.0.take(),
            owned,
            broken: false,
        };
        let mut hello = Frame::new(HELLO, 0);
        hello.data.extend_from_slice(session.as_bytes());
        value.wire.queue(hello)?;
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        loop {
            value.wire.flush()?;
            if let Some(frame) = value.wire.receive()? {
                if frame.op == WELCOME
                    && frame.data == session.as_bytes()
                    && frame.a == u64::from(value.child.as_ref().unwrap().id())
                    && frame.b == MAX_TEXT as u64
                    && matches!(frame.flags, 1 | 2)
                {
                    return Ok(value);
                }
                return Err(if frame.op == WELCOME && frame.flags == WELCOME_FAILURE {
                    String::from_utf8_lossy(&frame.data).into_owned()
                } else {
                    "Wayland helper session/protocol negotiation failed.".into()
                });
            }
            if Instant::now() >= deadline {
                return Err("Wayland clipboard preparation timed out.".into());
            }
            poll(
                &mut [fd(
                    value.wire.fd(),
                    libc::POLLIN
                        | if value.wire.wants_write() {
                            libc::POLLOUT
                        } else {
                            0
                        },
                )],
                Some(deadline),
            )?;
        }
    }
    fn notice(&self, frame: &Frame) -> Result<()> {
        if frame.op != LOST {
            return Err("Unexpected Wayland clipboard response.".into());
        }
        let _ = self
            .owned
            .compare_exchange(frame.a, 0, Ordering::AcqRel, Ordering::Acquire);
        Ok(())
    }
    fn drain_idle(&mut self) -> Result<()> {
        while let Some(frame) = self.wire.receive()? {
            self.notice(&frame)?;
        }
        Ok(())
    }
    fn request(
        &mut self,
        id: u64,
        operation: Operation,
        token: &Cancellation,
        wake: &mut UnixStream,
    ) -> Result<Reply> {
        if token.is_cancelled() {
            return Err("Clipboard operation cancelled.".into());
        }
        let (first, bodies) = match operation {
            Operation::Ready => {
                return Ok(Reply {
                    flags: 0,
                    generation: 0,
                    text: None,
                })
            }
            Operation::Read => (Frame::new(READ, id), Vec::new()),
            Operation::Write { text, previous } => {
                bounded_length(text.len() as u64)?;
                if let Some(previous) = &previous {
                    bounded_length(previous.len() as u64)?;
                }
                let mut frame = Frame::new(BEGIN, id);
                frame.a = text.len() as u64;
                frame.b = previous.as_ref().map_or(0, |v| v.len()) as u64;
                if previous.is_some() {
                    frame.flags = PREVIOUS;
                }
                (
                    frame,
                    vec![
                        (0, text.into_bytes()),
                        (PREVIOUS, previous.unwrap_or_default().into_bytes()),
                    ],
                )
            }
            Operation::Restore { receipt, text } => {
                bounded_length(text.len() as u64)?;
                let mut frame = Frame::new(RESTORE, id);
                frame.a = receipt.generation;
                frame.b = text.len() as u64;
                frame.flags = if receipt.owned { OWN } else { 0 };
                (frame, vec![(0, text.into_bytes())])
            }
        };
        let upload = first.op != READ;
        self.wire.queue(first)?;
        let mut bodies = bodies.into_iter();
        let mut body = bodies.next();
        let mut offset = 0;
        let mut committed = !upload;
        let mut cancelling = false;
        let mut deadline = Instant::now() + REQUEST_TIMEOUT;
        let mut text = Vec::new();
        let mut completed = false;
        let result = (|| loop {
            // Finish at most one partially sent frame before cancellation.
            if token.is_cancelled() && !cancelling {
                cancelling = true;
                self.wire.queue(Frame::new(CANCEL, id))?;
                deadline = Instant::now() + Duration::from_secs(1);
            }
            if !cancelling && !committed && !self.wire.wants_write() {
                while body
                    .as_ref()
                    .is_some_and(|(_, bytes)| offset == bytes.len())
                {
                    body = bodies.next();
                    offset = 0;
                }
                if let Some((flags, bytes)) = &body {
                    let end = (offset + CHUNK).min(bytes.len());
                    let mut frame = Frame::new(DATA, id);
                    frame.flags = *flags;
                    frame.data.extend_from_slice(&bytes[offset..end]);
                    offset = end;
                    self.wire.queue(frame)?;
                } else {
                    self.wire.queue(Frame::new(COMMIT, id))?;
                    committed = true;
                }
            }
            self.wire.flush()?;
            while let Some(frame) = self.wire.receive()? {
                if frame.op == LOST {
                    self.notice(&frame)?;
                    continue;
                }
                if frame.id != id {
                    return Err("Wayland clipboard response belongs to another operation.".into());
                }
                if frame.op == DATA {
                    if text.len() + frame.data.len() > MAX_TEXT {
                        return Err("Wayland clipboard reply exceeds its limit.".into());
                    }
                    if !cancelling {
                        text.extend_from_slice(&frame.data);
                    }
                } else if frame.op == REPLY {
                    if frame.flags & ERROR != 0 {
                        completed = true;
                        return Err(String::from_utf8_lossy(&frame.data).into_owned());
                    }
                    // A write that already committed is returned even if cancel
                    // followed it, so the caller can register/restore its receipt.
                    let text = if frame.flags & TEXT != 0 {
                        if cancelling {
                            completed = true;
                            return Err("Clipboard read cancelled.".into());
                        }
                        if frame.b != text.len() as u64 {
                            return Err("Incomplete clipboard reply.".into());
                        }
                        Some(String::from_utf8(text).map_err(err)?)
                    } else {
                        None
                    };
                    if frame.flags & OWN != 0 {
                        self.owned.store(frame.a, Ordering::Release);
                    }
                    completed = true;
                    return Ok(Reply {
                        flags: frame.flags,
                        generation: frame.a,
                        text,
                    });
                } else {
                    return Err("Unexpected Wayland clipboard response.".into());
                }
            }
            if Instant::now() >= deadline {
                return Err("Wayland clipboard operation timed out; no text was replayed.".into());
            }
            if !cancelling && !committed && !self.wire.wants_write() {
                continue;
            }
            let mut fds = [
                fd(
                    self.wire.fd(),
                    libc::POLLIN
                        | if self.wire.wants_write() {
                            libc::POLLOUT
                        } else {
                            0
                        },
                ),
                fd(std::os::fd::AsRawFd::as_raw_fd(wake), libc::POLLIN),
            ];
            poll(&mut fds, Some(deadline))?;
            let mut buffer = [0; 128];
            let _ = wake.read(&mut buffer);
        })();
        // A declared protocol error is a completed response; transport timeouts
        // and malformed/disconnected streams invalidate the owned session.
        if result.is_err() && !completed {
            self.broken = true;
            self.owned.store(0, Ordering::Release);
        }
        result
    }
    fn detach(&mut self) {
        if self.broken {
            return;
        }
        // EOF is also a recovery instruction. The helper restores a staged
        // source locally and serves the resulting clipboard until replaced.
        let _ = self.wire.queue(Frame::new(DETACH, 0));
        let _ = self.wire.flush();
        let _ = self.wire.stream.shutdown(std::net::Shutdown::Both);
        if let Some(child) = self.child.take() {
            let child = StartingChild(Some(child));
            if let Err(error) = std::thread::Builder::new()
                .name("vox-jot-clipboard-reaper".into())
                .spawn(move || child.reap())
            {
                log::warn!("Could not retain the Wayland clipboard after exit: {error}");
            }
        }
    }
}
impl Drop for Transport {
    fn drop(&mut self) {
        self.owned.store(0, Ordering::Release);
        if let Some(mut child) = self.child.take() {
            // Kill only our owned process. There is no port/PID adoption or
            // application-wide signal and no retry of uncertain mutations.
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub(crate) fn run_helper() -> i32 {
    use std::os::fd::FromRawFd;
    // Only a connected inherited Unix socket is accepted, never a file/stdin
    // command interface. No credentials or clipboard text enter argv/logs.
    let stream = unsafe { UnixStream::from_raw_fd(0) };
    if stream.peer_addr().is_err() {
        return 2;
    }
    #[cfg(target_os = "linux")]
    {
        let mut credentials: libc::ucred = unsafe { std::mem::zeroed() };
        let mut length = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        if unsafe {
            libc::getsockopt(
                0,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut credentials as *mut libc::ucred).cast(),
                &mut length,
            )
        } != 0
            || credentials.uid != unsafe { libc::geteuid() }
            || credentials.pid != unsafe { libc::getppid() }
        {
            return 2;
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let mut uid = 0;
        let mut gid = 0;
        if unsafe { libc::getpeereid(0, &mut uid, &mut gid) } != 0
            || uid != unsafe { libc::geteuid() }
        {
            return 2;
        }
    }
    match helper::serve(stream) {
        Ok(()) => 0,
        Err(error) => {
            #[cfg(test)]
            eprintln!("Private clipboard helper error: {error}");
            log::warn!("Private clipboard helper stopped: {error}");
            1
        }
    }
}
