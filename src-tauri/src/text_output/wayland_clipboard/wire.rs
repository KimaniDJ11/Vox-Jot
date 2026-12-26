//! Private inherited-socket protocol. Text is bounded UTF-8 chunks, never JSON.
use super::{err, Result, MAX_TEXT};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

pub(super) const CHUNK: usize = 16 * 1024;
const HEADER: usize = 40;
pub(super) const HELLO: u8 = 1;
pub(super) const WELCOME: u8 = 2;
pub(super) const READ: u8 = 3;
pub(super) const BEGIN: u8 = 4;
pub(super) const DATA: u8 = 5;
pub(super) const COMMIT: u8 = 6;
pub(super) const RESTORE: u8 = 7;
pub(super) const CANCEL: u8 = 8;
pub(super) const DETACH: u8 = 9;
pub(super) const REPLY: u8 = 10;
pub(super) const LOST: u8 = 11;
pub(super) const ERROR: u16 = 1;
pub(super) const WELCOME_FAILURE: u16 = 0x8000;
pub(super) const OWN: u16 = 2;
pub(super) const TEXT: u16 = 4;
pub(super) const PREVIOUS: u16 = 8;

#[derive(Debug)]
pub(super) struct Frame {
    pub op: u8,
    pub flags: u16,
    pub id: u64,
    pub a: u64,
    pub b: u64,
    pub data: Vec<u8>,
}
impl Frame {
    pub fn new(op: u8, id: u64) -> Self {
        Self {
            op,
            flags: 0,
            id,
            a: 0,
            b: 0,
            data: Vec::new(),
        }
    }
    fn encode(&self) -> Result<Vec<u8>> {
        if self.data.len() > CHUNK {
            return Err("Clipboard protocol frame exceeds its limit.".into());
        }
        let mut bytes = Vec::with_capacity(HEADER + self.data.len());
        bytes.extend_from_slice(b"VJCB");
        bytes.extend_from_slice(&[1, self.op]);
        bytes.extend_from_slice(&self.flags.to_le_bytes());
        bytes.extend_from_slice(&self.id.to_le_bytes());
        bytes.extend_from_slice(&self.a.to_le_bytes());
        bytes.extend_from_slice(&self.b.to_le_bytes());
        bytes.extend_from_slice(&(self.data.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&0_u32.to_le_bytes());
        bytes.extend_from_slice(&self.data);
        Ok(bytes)
    }
}

pub(super) struct Wire {
    pub stream: UnixStream,
    incoming: Vec<u8>,
    outgoing: VecDeque<Vec<u8>>,
    offset: usize,
}
impl Wire {
    pub fn new(stream: UnixStream) -> Result<Self> {
        stream.set_nonblocking(true).map_err(err)?;
        Ok(Self {
            stream,
            incoming: Vec::new(),
            outgoing: VecDeque::new(),
            offset: 0,
        })
    }
    pub fn fd(&self) -> RawFd {
        self.stream.as_raw_fd()
    }
    pub fn wants_write(&self) -> bool {
        !self.outgoing.is_empty()
    }
    pub fn queued(&self) -> usize {
        self.outgoing.len()
    }
    pub fn queue(&mut self, frame: Frame) -> Result<()> {
        if self.outgoing.len() >= 128 {
            return Err("Clipboard control queue exceeded its limit.".into());
        }
        self.outgoing.push_back(frame.encode()?);
        Ok(())
    }
    pub fn flush(&mut self) -> Result<()> {
        while let Some(frame) = self.outgoing.front() {
            match self.stream.write(&frame[self.offset..]) {
                Ok(0) => return Err("Clipboard helper disconnected during write.".into()),
                Ok(count) => {
                    self.offset += count;
                    if self.offset == frame.len() {
                        self.outgoing.pop_front();
                        self.offset = 0;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(err(e)),
            }
        }
        Ok(())
    }
    /// Read only one bounded frame ahead. An idle/hostile peer cannot make the
    /// process allocate an unbounded stream before validation/cancellation.
    pub fn receive(&mut self) -> Result<Option<Frame>> {
        loop {
            let required = if self.incoming.len() < HEADER {
                HEADER
            } else {
                if &self.incoming[..4] != b"VJCB"
                    || self.incoming[4] != 1
                    || self.incoming[36..40] != [0; 4]
                {
                    return Err("Unsupported clipboard helper protocol.".into());
                }
                let count = u32::from_le_bytes(self.incoming[32..36].try_into().unwrap()) as usize;
                if count > CHUNK {
                    return Err("Clipboard helper frame exceeds its limit.".into());
                }
                HEADER + count
            };
            if self.incoming.len() == required && required >= HEADER {
                // A header alone still needs its declared body.
                let count = u32::from_le_bytes(self.incoming[32..36].try_into().unwrap()) as usize;
                if required == HEADER && count > 0 {
                    continue;
                }
                let bytes = std::mem::take(&mut self.incoming);
                return Ok(Some(Frame {
                    op: bytes[5],
                    flags: u16::from_le_bytes(bytes[6..8].try_into().unwrap()),
                    id: u64::from_le_bytes(bytes[8..16].try_into().unwrap()),
                    a: u64::from_le_bytes(bytes[16..24].try_into().unwrap()),
                    b: u64::from_le_bytes(bytes[24..32].try_into().unwrap()),
                    data: bytes[HEADER..].to_vec(),
                }));
            }
            let mut bytes = [0; CHUNK];
            let count = (required - self.incoming.len()).min(CHUNK);
            match self.stream.read(&mut bytes[..count]) {
                Ok(0) => return Err("Clipboard helper disconnected.".into()),
                Ok(count) => self.incoming.extend_from_slice(&bytes[..count]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(None),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(err(e)),
            }
        }
    }
}

pub(super) fn bounded_length(value: u64) -> Result<usize> {
    let value = usize::try_from(value).map_err(err)?;
    if value > MAX_TEXT {
        return Err("Clipboard text exceeds the 64 MiB limit.".into());
    }
    Ok(value)
}
pub(super) fn poll(fds: &mut [libc::pollfd], deadline: Option<Instant>) -> Result<()> {
    loop {
        let timeout = deadline
            .map(|end| {
                end.saturating_duration_since(Instant::now())
                    .as_millis()
                    .min(i32::MAX as u128) as i32
            })
            .unwrap_or(-1);
        let count = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, timeout) };
        if count >= 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            return Err(err(e));
        }
    }
}
pub(super) fn fd(fd: RawFd, events: i16) -> libc::pollfd {
    libc::pollfd {
        fd,
        events,
        revents: 0,
    }
}
pub(super) fn nonblocking(fd: RawFd) -> Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(err(std::io::Error::last_os_error()));
    }
    Ok(())
}
pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
