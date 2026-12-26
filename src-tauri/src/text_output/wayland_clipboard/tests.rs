//! Isolated native Unix-socket/Wayland protocol fixture. This is not a claim
//! about GNOME/KDE/wlroots desktop policy, native input, or the installed app.
use super::*;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::net::UnixListener;
use wayland_protocols::ext::data_control::v1::server as ext;
use wayland_protocols_wlr::data_control::v1::server as wlr;
use wayland_server::protocol::wl_seat;
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, New, Resource,
};

#[test]
#[ignore = "private managed subprocess entry, invoked by native fixture tests"]
fn private_helper_entry() {
    std::process::exit(run_helper());
}

#[test]
#[ignore = "independent unmodified wl-clipboard-rs process, invoked by native fixture tests"]
fn independent_paste_entry() {
    use wl_clipboard_rs::paste::{get_contents, ClipboardType, MimeType, Seat};
    let (mut pipe, _) =
        get_contents(ClipboardType::Regular, Seat::Unspecified, MimeType::Text).unwrap();
    let mut text = String::new();
    pipe.read_to_string(&mut text).unwrap();
    // Result goes to a separate test-only pipe/file, never the user's clipboard.
    std::fs::write(std::env::var_os("VOX_JOT_TEST_PASTE_RESULT").unwrap(), text).unwrap();
}

#[test]
#[ignore = "private crash/handshake fixture process entry, invoked by behavior tests"]
fn private_peer_entry() {
    let mode = std::env::var("VOX_JOT_TEST_PEER_MODE").unwrap();
    if mode == "parent_exit" {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args([
            "--ignored",
            "--exact",
            "text_output::wayland_clipboard::tests::private_helper_entry",
            "--nocapture",
        ]);
        let clipboard = Clipboard::launch(&mut command).unwrap();
        clipboard.ready().unwrap();
        clipboard
            .write(
                "temporary".into(),
                Some("original after crash".into()),
                &Cancellation::default(),
            )
            .unwrap();
        // OS EOF, with no destructors, Detach message, or clipboard cleanup.
        std::process::exit(0);
    }
    use std::os::fd::FromRawFd;
    let mut wire = Wire::new(unsafe { UnixStream::from_raw_fd(0) }).unwrap();
    let end = Instant::now() + Duration::from_secs(2);
    let hello = loop {
        if let Some(frame) = wire.receive().unwrap() {
            break frame;
        }
        assert!(Instant::now() < end);
        poll(&mut [fd(wire.fd(), libc::POLLIN)], Some(end)).unwrap();
    };
    let mut welcome = Frame::new(WELCOME, 0);
    welcome.flags = 1;
    welcome.a = u64::from(std::process::id());
    welcome.b = MAX_TEXT as u64;
    welcome.data = hello.data;
    match mode.as_str() {
        "nonce" => welcome.data[0] ^= 1,
        "pid" => welcome.a += 1,
        "capability" => welcome.flags = 0xff,
        _ => panic!("unknown test peer mode"),
    }
    wire.queue(welcome).unwrap();
    while wire.wants_write() {
        wire.flush().unwrap();
        poll(&mut [fd(wire.fd(), libc::POLLOUT)], Some(end)).unwrap();
    }
    std::process::exit(0);
}

#[derive(Clone)]
enum Source {
    Ext(ext::ext_data_control_source_v1::ExtDataControlSourceV1),
    Wlr(wlr::zwlr_data_control_source_v1::ZwlrDataControlSourceV1),
}
impl Source {
    fn cancel(&self) {
        match self {
            Self::Ext(v) => v.cancelled(),
            Self::Wlr(v) => v.cancelled(),
        }
    }
    fn send(&self, mime: String, fd: std::os::fd::BorrowedFd<'_>) {
        match self {
            Self::Ext(v) => v.send(mime, fd),
            Self::Wlr(v) => v.send(mime, fd),
        }
    }
    fn formats(&self) -> Vec<String> {
        match self {
            Self::Ext(v) => v
                .data::<Arc<Mutex<Vec<String>>>>()
                .unwrap()
                .lock()
                .unwrap()
                .clone(),
            Self::Wlr(v) => v
                .data::<Arc<Mutex<Vec<String>>>>()
                .unwrap()
                .lock()
                .unwrap()
                .clone(),
        }
    }
}
#[derive(Clone)]
enum Device {
    Ext(ext::ext_data_control_device_v1::ExtDataControlDeviceV1),
    Wlr(wlr::zwlr_data_control_device_v1::ZwlrDataControlDeviceV1),
}
#[derive(Clone)]
struct Selection {
    source: Option<Source>,
    text: Arc<Vec<u8>>,
    formats: Vec<String>,
    stall: bool,
}
enum Control {
    Set(Selection, mpsc::Sender<()>),
    Pause(bool, mpsc::Sender<()>),
    Stop,
}
struct ServerState {
    devices: Vec<Device>,
    selection: Option<Selection>,
    held: Vec<OwnedFd>,
    sets: Arc<AtomicU64>,
}
impl ServerState {
    fn announce(&self, device: &Device, handle: &DisplayHandle) {
        macro_rules! announce {
            ($device:expr,$off:path,$variant:ident) => {{
                let device = $device;
                if let Some(selection) = &self.selection {
                    let client = device.client().unwrap();
                    let offer = client
                        .create_resource::<$off, Selection, Self>(handle, 1, selection.clone())
                        .unwrap();
                    device.data_offer(&offer);
                    for mime in &selection.formats {
                        offer.offer(mime.clone());
                    }
                    device.selection(Some(&offer));
                } else {
                    device.selection(None);
                }
            }};
        }
        match device {
            Device::Ext(v) => announce!(
                v,
                ext::ext_data_control_offer_v1::ExtDataControlOfferV1,
                Ext
            ),
            Device::Wlr(v) => announce!(
                v,
                wlr::zwlr_data_control_offer_v1::ZwlrDataControlOfferV1,
                Wlr
            ),
        }
    }
    fn set(&mut self, selection: Option<Selection>, handle: &DisplayHandle) {
        if let Some(source) = self.selection.as_ref().and_then(|v| v.source.as_ref()) {
            source.cancel();
        }
        self.selection = selection;
        self.sets.fetch_add(1, Ordering::SeqCst);
        self.devices.retain(|v| match v {
            Device::Ext(d) => d.is_alive(),
            Device::Wlr(d) => d.is_alive(),
        });
        for device in &self.devices {
            self.announce(device, handle);
        }
    }
    fn receive(&mut self, selection: &Selection, mime: String, fd: OwnedFd) {
        if selection.stall {
            self.held.push(fd);
            return;
        }
        if let Some(source) = &selection.source {
            source.send(mime, fd.as_fd());
        } else {
            let text = selection.text.clone();
            std::thread::spawn(move || {
                let _ = std::fs::File::from(fd).write_all(&text);
            });
        }
    }
}
impl GlobalDispatch<wl_seat::WlSeat, ()> for ServerState {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        new: New<wl_seat::WlSeat>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        let seat = init.init(new, ());
        seat.capabilities(wl_seat::Capability::Keyboard);
        if seat.version() >= 2 {
            seat.name("seat0".into());
        }
    }
}
impl Dispatch<wl_seat::WlSeat, ()> for ServerState {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &wl_seat::WlSeat,
        _: wl_seat::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}
macro_rules! server_protocol {
    ($root:ident,$mm:ident,$mt:ident,$dm:ident,$dt:ident,$sm:ident,$st:ident,$om:ident,$ot:ident,$variant:ident) => {
        impl GlobalDispatch<$root::$mm::$mt, ()> for ServerState {
            fn bind(
                _: &mut Self,
                _: &DisplayHandle,
                _: &Client,
                new: New<$root::$mm::$mt>,
                _: &(),
                init: &mut DataInit<'_, Self>,
            ) {
                init.init(new, ());
            }
        }
        impl Dispatch<$root::$mm::$mt, ()> for ServerState {
            fn request(
                state: &mut Self,
                _: &Client,
                _: &$root::$mm::$mt,
                request: $root::$mm::Request,
                _: &(),
                handle: &DisplayHandle,
                init: &mut DataInit<'_, Self>,
            ) {
                match request {
                    $root::$mm::Request::CreateDataSource { id } => {
                        init.init(id, Arc::new(Mutex::new(Vec::<String>::new())));
                    }
                    $root::$mm::Request::GetDataDevice { id, .. } => {
                        let device = Device::$variant(init.init(id, ()));
                        state.announce(&device, handle);
                        state.devices.push(device);
                    }
                    _ => {}
                }
            }
        }
        impl Dispatch<$root::$dm::$dt, ()> for ServerState {
            fn request(
                state: &mut Self,
                _: &Client,
                _: &$root::$dm::$dt,
                request: $root::$dm::Request,
                _: &(),
                handle: &DisplayHandle,
                _: &mut DataInit<'_, Self>,
            ) {
                if let $root::$dm::Request::SetSelection { source } = request {
                    state.set(
                        source.map(|v| {
                            let source = Source::$variant(v);
                            Selection {
                                formats: source.formats(),
                                source: Some(source),
                                text: Arc::new(Vec::new()),
                                stall: false,
                            }
                        }),
                        handle,
                    );
                }
            }
        }
        impl Dispatch<$root::$sm::$st, Arc<Mutex<Vec<String>>>> for ServerState {
            fn request(
                _: &mut Self,
                _: &Client,
                _: &$root::$sm::$st,
                request: $root::$sm::Request,
                data: &Arc<Mutex<Vec<String>>>,
                _: &DisplayHandle,
                _: &mut DataInit<'_, Self>,
            ) {
                if let $root::$sm::Request::Offer { mime_type } = request {
                    data.lock().unwrap().push(mime_type);
                }
            }
        }
        impl Dispatch<$root::$om::$ot, Selection> for ServerState {
            fn request(
                state: &mut Self,
                _: &Client,
                _: &$root::$om::$ot,
                request: $root::$om::Request,
                data: &Selection,
                _: &DisplayHandle,
                _: &mut DataInit<'_, Self>,
            ) {
                if let $root::$om::Request::Receive { mime_type, fd } = request {
                    state.receive(data, mime_type, fd);
                }
            }
        }
    };
}
server_protocol!(
    ext,
    ext_data_control_manager_v1,
    ExtDataControlManagerV1,
    ext_data_control_device_v1,
    ExtDataControlDeviceV1,
    ext_data_control_source_v1,
    ExtDataControlSourceV1,
    ext_data_control_offer_v1,
    ExtDataControlOfferV1,
    Ext
);
server_protocol!(
    wlr,
    zwlr_data_control_manager_v1,
    ZwlrDataControlManagerV1,
    zwlr_data_control_device_v1,
    ZwlrDataControlDeviceV1,
    zwlr_data_control_source_v1,
    ZwlrDataControlSourceV1,
    zwlr_data_control_offer_v1,
    ZwlrDataControlOfferV1,
    Wlr
);

struct Server {
    directory: tempfile::TempDir,
    socket: std::path::PathBuf,
    control: mpsc::Sender<Control>,
    wake: Mutex<UnixStream>,
    worker: Option<JoinHandle<()>>,
    sets: Arc<AtomicU64>,
}
impl Server {
    fn start(protocol: Option<bool>) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let socket = directory.path().join("wayland-test");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let (wake, mut wake_reader) = UnixStream::pair().unwrap();
        wake_reader.set_nonblocking(true).unwrap();
        let (control, requests) = mpsc::channel();
        let sets = Arc::new(AtomicU64::new(0));
        let worker_sets = sets.clone();
        let worker = std::thread::spawn(move || {
            let mut display = Display::<ServerState>::new().unwrap();
            let mut handle = display.handle();
            handle.create_global::<ServerState, wl_seat::WlSeat, ()>(7, ());
            match protocol {
                Some(true) => {
                    handle.create_global::<ServerState,ext::ext_data_control_manager_v1::ExtDataControlManagerV1,()>(1,());
                }
                Some(false) => {
                    handle.create_global::<ServerState,wlr::zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,()>(2,());
                }
                None => {}
            }
            let mut state = ServerState {
                devices: Vec::new(),
                selection: None,
                held: Vec::new(),
                sets: worker_sets,
            };
            let mut paused = false;
            loop {
                while let Ok(command) = requests.try_recv() {
                    match command {
                        Control::Stop => return,
                        Control::Pause(value, done) => {
                            paused = value;
                            let _ = done.send(());
                        }
                        Control::Set(selection, done) => {
                            state.set(Some(selection), &handle);
                            display.flush_clients().unwrap();
                            let _ = done.send(());
                        }
                    }
                }
                while let Ok((stream, _)) = listener.accept() {
                    handle.insert_client(stream, Arc::new(())).unwrap();
                }
                if !paused {
                    display.dispatch_clients(&mut state).unwrap();
                    display.flush_clients().unwrap();
                }
                let mut fds = [
                    fd(listener.as_raw_fd(), libc::POLLIN),
                    fd(
                        display.as_fd().as_raw_fd(),
                        if paused { 0 } else { libc::POLLIN },
                    ),
                    fd(wake_reader.as_raw_fd(), libc::POLLIN),
                ];
                poll(&mut fds, None).unwrap();
                let mut b = [0; 128];
                let _ = wake_reader.read(&mut b);
            }
        });
        Self {
            directory,
            socket,
            control,
            wake: Mutex::new(wake),
            worker: Some(worker),
            sets,
        }
    }
    fn command(&self, command: Control) {
        self.control.send(command).unwrap();
        self.wake.lock().unwrap().write_all(&[1]).unwrap();
    }
    fn set(&self, text: &str, stall: bool) {
        self.set_formats(
            text.as_bytes(),
            vec!["text/plain;charset=utf-8".into()],
            stall,
        );
    }
    fn set_formats(&self, text: &[u8], formats: Vec<String>, stall: bool) {
        let (done, ready) = mpsc::channel();
        self.command(Control::Set(
            Selection {
                source: None,
                text: Arc::new(text.into()),
                formats,
                stall,
            },
            done,
        ));
        ready.recv_timeout(Duration::from_secs(2)).unwrap();
    }
    fn pause(&self, value: bool) {
        let (done, ready) = mpsc::channel();
        self.command(Control::Pause(value, done));
        ready.recv_timeout(Duration::from_secs(2)).unwrap();
    }
    fn child(&self, test: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([
                "--ignored",
                "--exact",
                test,
                "--test-threads=1",
                "--nocapture",
            ])
            .env("WAYLAND_DISPLAY", &self.socket)
            .env_remove("WAYLAND_SOCKET");
        command
    }
    fn clipboard(&self) -> Clipboard {
        let clipboard = Clipboard::launch(
            &mut self.child("text_output::wayland_clipboard::tests::private_helper_entry"),
        )
        .unwrap();
        clipboard.ready().unwrap();
        clipboard
    }
    fn paste(&self) -> String {
        let result = self
            .directory
            .path()
            .join(format!("paste-{}", uuid::Uuid::new_v4()));
        let mut child = self
            .child("text_output::wayland_clipboard::tests::independent_paste_entry")
            .env("VOX_JOT_TEST_PASTE_RESULT", &result)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let end = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            if Instant::now() > end {
                let _ = child.kill();
                let _ = child.wait();
                panic!("independent Wayland paste timed out");
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        std::fs::read_to_string(result).unwrap()
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.control.send(Control::Stop);
        let _ = self.wake.lock().unwrap().write_all(&[1]);
        if let Some(worker) = self.worker.take() {
            worker.join().unwrap();
        }
    }
}

#[test]
fn native_ext_clipboard_roundtrip_and_conditional_restoration() {
    let server = Server::start(Some(true));
    server.set("original", false);
    let clipboard = server.clipboard();
    let original = clipboard.read(&Cancellation::default()).unwrap();
    assert_eq!(original.text.as_deref(), Some("original"));
    let receipt = clipboard
        .write(
            "dictated café 雪".into(),
            Some("original".into()),
            &Cancellation::default(),
        )
        .unwrap();
    assert!(clipboard.is_owned(receipt));
    assert_eq!(server.paste(), "dictated café 雪");
    let sets = server.sets.load(Ordering::SeqCst);
    assert!(clipboard.restore(receipt, "original".into()).unwrap());
    assert_eq!(server.paste(), "original");
    assert_eq!(
        server.sets.load(Ordering::SeqCst),
        sets,
        "owned restore must not reclaim native selection"
    );
    clipboard.stop();
    server.set("done", false);
}
#[test]
fn native_wlr_identical_copy_invalidates_receipt_and_never_restores_over_it() {
    let server = Server::start(Some(false));
    let clipboard = server.clipboard();
    let receipt = clipboard
        .write("same".into(), Some("old".into()), &Cancellation::default())
        .unwrap();
    server.set("same", false);
    let snapshot = clipboard.read(&Cancellation::default()).unwrap();
    assert_eq!(snapshot.text.as_deref(), Some("same"));
    assert!(!clipboard.is_owned(receipt));
    assert!(!clipboard.restore(receipt, "old".into()).unwrap());
    assert_eq!(server.paste(), "same");
}
#[test]
fn native_parent_exit_recovers_staged_text_and_preserves_intentional_copy() {
    let server = Server::start(Some(true));
    let clipboard = server.clipboard();
    clipboard
        .write(
            "temporary".into(),
            Some("original".into()),
            &Cancellation::default(),
        )
        .unwrap();
    clipboard.stop();
    assert_eq!(server.paste(), "original");
    let clipboard = server.clipboard();
    clipboard
        .write("intentional".into(), None, &Cancellation::default())
        .unwrap();
    clipboard.stop();
    assert_eq!(server.paste(), "intentional");
    server.set("done", false);
}
#[test]
fn native_missing_protocol_fails_before_any_selection_mutation() {
    let server = Server::start(None);
    let clipboard = Clipboard::launch(
        &mut server.child("text_output::wayland_clipboard::tests::private_helper_entry"),
    )
    .unwrap();
    let error = clipboard.ready().unwrap_err();
    assert!(error.contains("data-control"), "{error}");
    assert_eq!(server.sets.load(Ordering::SeqCst), 0);
}
#[test]
fn native_stalled_offer_cancels_promptly_and_does_not_block_inference_admission() {
    let server = Server::start(Some(true));
    server.set("stalled", true);
    let clipboard = Arc::new(server.clipboard());
    let token = Arc::new(Cancellation::default());
    let copy = clipboard.clone();
    let cancel = token.clone();
    let worker = std::thread::spawn(move || copy.read(&cancel));
    std::thread::sleep(Duration::from_millis(30));
    let gate = Arc::new(crate::inference_admission::InferenceAdmission::default());
    let mut timings = Vec::new();
    for _ in 0..1000 {
        let start = Instant::now();
        let lease = gate
            .acquire(
                crate::inference_admission::Priority::Dictation,
                &Cancellation::default(),
            )
            .unwrap();
        drop(lease);
        timings.push(start.elapsed().as_nanos());
    }
    timings.sort_unstable();
    eprintln!("Wayland stalled-transfer concurrent inference admission: n=1000 p50={}ns p95={}ns max={}ns",timings[500],timings[950],timings[999]);
    let start = Instant::now();
    token.cancel();
    assert!(worker.join().unwrap().is_err());
    assert!(start.elapsed() < Duration::from_millis(400));
    server.set("ready", false);
    assert_eq!(
        clipboard
            .read(&Cancellation::default())
            .unwrap()
            .text
            .as_deref(),
        Some("ready")
    );
}
#[test]
fn native_wedged_compositor_bounds_cancel_and_keeps_session_reusable() {
    let server = Server::start(Some(false));
    let clipboard = Arc::new(server.clipboard());
    server.pause(true);
    let token = Arc::new(Cancellation::default());
    let copy = clipboard.clone();
    let cancel = token.clone();
    let worker = std::thread::spawn(move || copy.read(&cancel));
    std::thread::sleep(Duration::from_millis(20));
    let start = Instant::now();
    token.cancel();
    assert!(worker.join().unwrap().is_err());
    assert!(start.elapsed() < Duration::from_millis(400));
    server.pause(false);
    server.set("usable", false);
    assert_eq!(
        clipboard
            .read(&Cancellation::default())
            .unwrap()
            .text
            .as_deref(),
        Some("usable")
    );
}
#[test]
fn native_latin1_and_non_text_offers_are_honest() {
    let server = Server::start(Some(true));
    let clipboard = server.clipboard();
    assert!(clipboard
        .read(&Cancellation::default())
        .unwrap()
        .text
        .is_none());
    clipboard
        .write(String::new(), None, &Cancellation::default())
        .unwrap();
    assert_eq!(
        clipboard
            .read(&Cancellation::default())
            .unwrap()
            .text
            .as_deref(),
        Some("")
    );
    assert_eq!(server.paste(), "");
    server.set_formats(b"caf\xe9", vec!["STRING".into()], false);
    assert_eq!(
        clipboard
            .read(&Cancellation::default())
            .unwrap()
            .text
            .as_deref(),
        Some("café")
    );
    server.set_formats(b"binary", vec!["image/png".into()], false);
    assert_eq!(clipboard.read(&Cancellation::default()).unwrap().text, None);
}
#[test]
fn native_large_text_streams_through_independent_client() {
    let server = Server::start(Some(false));
    let clipboard = server.clipboard();
    let text = "héllo 雪\n".repeat(300_000);
    let receipt = clipboard
        .write(text.clone(), None, &Cancellation::default())
        .unwrap();
    assert!(clipboard.is_owned(receipt));
    assert_eq!(server.paste(), text);
    server.set("done", false);
}
#[test]
fn private_wire_rejects_unknown_version_and_oversized_frames() {
    for version in [1, 2] {
        let (a, mut b) = UnixStream::pair().unwrap();
        let mut bytes = vec![0; 40];
        bytes[..4].copy_from_slice(b"VJCB");
        bytes[4] = version;
        bytes[32..36].copy_from_slice(&((CHUNK + 1) as u32).to_le_bytes());
        b.write_all(&bytes).unwrap();
        let mut wire = Wire::new(a).unwrap();
        assert!(wire.receive().is_err());
    }
}

#[test]
fn native_linux_facade_keeps_one_backend_and_cached_dispatch_receipt() {
    let server = Server::start(Some(true));
    let clipboard = server.clipboard();
    let facade =
        crate::text_output::linux_clipboard::Clipboard::prepare(true, None, move || Ok(clipboard))
            .unwrap();
    let receipt = facade
        .write(
            "prepared".into(),
            Some("original".into()),
            &Cancellation::default(),
        )
        .unwrap();
    assert!(facade.is_owned(receipt));
    let snapshot = facade.read(&Cancellation::default()).unwrap();
    assert_eq!(snapshot.receipt, receipt);
    assert_eq!(snapshot.text.as_deref(), Some("prepared"));
    server.set("prepared", false);
    let end = Instant::now() + Duration::from_secs(1);
    while facade.is_owned(receipt) && Instant::now() < end {
        std::thread::yield_now();
    }
    assert!(!facade.is_owned(receipt));
    assert!(!facade.restore(receipt, "original".into()).unwrap());
    assert_eq!(server.paste(), "prepared");
    facade.stop();
}

#[test]
fn native_warm_clipboard_transactions_and_cached_ownership_timing() {
    let server = Server::start(Some(true));
    let clipboard = server.clipboard();
    let mut timings = Vec::new();
    let mut cache = Vec::new();
    for _ in 0..500 {
        let start = Instant::now();
        let receipt = clipboard
            .write(
                "measured staged text".into(),
                Some("original".into()),
                &Cancellation::default(),
            )
            .unwrap();
        let own_start = Instant::now();
        assert!(clipboard.is_owned(receipt));
        cache.push(own_start.elapsed().as_nanos());
        assert_eq!(
            clipboard
                .read(&Cancellation::default())
                .unwrap()
                .text
                .as_deref(),
            Some("measured staged text")
        );
        assert!(clipboard.restore(receipt, "original".into()).unwrap());
        timings.push(start.elapsed().as_micros());
    }
    timings.sort_unstable();
    cache.sort_unstable();
    eprintln!("Wayland warm native helper/socket/compositor transaction: n=500 p50={}us p95={}us max={}us; cached ownership p50={}ns p95={}ns",timings[250],timings[475],timings[499],cache[250],cache[475]);
    server.set("done", false);
}

#[test]
fn native_external_offer_revision_rejects_same_text_reassertion() {
    let server = Server::start(Some(true));
    let clipboard = server.clipboard();
    server.set("selection", false);
    let observed = clipboard.read(&Cancellation::default()).unwrap();
    server.set("selection", false);
    assert_ne!(
        clipboard.read(&Cancellation::default()).unwrap().receipt,
        observed.receipt
    );
    assert!(!clipboard
        .restore(observed.receipt, "original".into())
        .unwrap());
    assert_eq!(server.paste(), "selection");
}

#[test]
fn native_queued_cancellation_does_not_wait_for_the_active_clipboard_transfer() {
    let server = Server::start(Some(true));
    server.set("stalled", true);
    let clipboard = Arc::new(server.clipboard());
    let active = Arc::new(Cancellation::default());
    let token = active.clone();
    let client = clipboard.clone();
    let first = std::thread::spawn(move || client.read(&token));
    std::thread::sleep(Duration::from_millis(20));
    let queued = Arc::new(Cancellation::default());
    let token = queued.clone();
    let client = clipboard.clone();
    let second =
        std::thread::spawn(move || client.write("must not be copied".into(), None, &token));
    let start = Instant::now();
    queued.cancel();
    assert!(second.join().unwrap().is_err());
    assert!(start.elapsed() < Duration::from_millis(400));
    active.cancel();
    assert!(first.join().unwrap().is_err());
    server.set("usable", false);
    assert_eq!(
        clipboard
            .read(&Cancellation::default())
            .unwrap()
            .text
            .as_deref(),
        Some("usable")
    );
}

#[test]
fn native_cancelled_upload_does_not_commit_partial_text() {
    let server = Server::start(Some(false));
    server.set("original", false);
    let clipboard = Arc::new(server.clipboard());
    let token = Arc::new(Cancellation::default());
    let cancel = token.clone();
    let client = clipboard.clone();
    let text = "x".repeat(MAX_TEXT);
    let writer = std::thread::spawn(move || client.write(text, Some("original".into()), &cancel));
    std::thread::sleep(Duration::from_millis(2));
    let start = Instant::now();
    token.cancel();
    let result = writer.join().unwrap();
    if let Ok(receipt) = result {
        assert!(clipboard.restore(receipt, "original".into()).unwrap());
    }
    assert!(start.elapsed() < Duration::from_secs(1));
    assert_eq!(server.paste(), "original");
}

#[test]
fn native_selection_read_timeout_is_bounded_and_retryable() {
    let server = Server::start(Some(true));
    server.set("stalled", true);
    let clipboard = server.clipboard();
    let start = Instant::now();
    assert!(clipboard
        .read(&Cancellation::default())
        .err()
        .unwrap()
        .contains("timed out"));
    assert!(start.elapsed() < Duration::from_secs(5));
    server.set("retry", false);
    assert_eq!(
        clipboard
            .read(&Cancellation::default())
            .unwrap()
            .text
            .as_deref(),
        Some("retry")
    );
}

#[test]
fn queued_worker_failure_wakes_its_waiter_and_abandoned_writes_never_start() {
    let completion = Arc::new(Completion::default());
    let job = Request::Run(
        Some(Operation::Read),
        Arc::new(Cancellation::default()),
        completion.clone(),
    );
    drop(job);
    assert!(completion.result.lock().unwrap().take().unwrap().is_err());
    let completion = Arc::new(Completion::default());
    completion.phase.store(2, Ordering::Release);
    let job = Request::Run(
        Some(Operation::Read),
        Arc::new(Cancellation::default()),
        completion.clone(),
    );
    drop(job);
    assert!(completion.result.lock().unwrap().is_none());
}

#[test]
fn private_owned_session_rejects_wrong_nonce_pid_and_capability() {
    let server = Server::start(Some(true));
    for mode in ["nonce", "pid", "capability"] {
        let mut command = server.child("text_output::wayland_clipboard::tests::private_peer_entry");
        command.env("VOX_JOT_TEST_PEER_MODE", mode);
        let clipboard = Clipboard::launch(&mut command).unwrap();
        assert_eq!(
            clipboard.ready().err().as_deref(),
            Some("Wayland helper session/protocol negotiation failed.")
        );
        assert_eq!(server.sets.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn native_abrupt_parent_death_restores_the_staged_original() {
    let server = Server::start(Some(true));
    let mut command = server.child("text_output::wayland_clipboard::tests::private_peer_entry");
    command
        .env("VOX_JOT_TEST_PEER_MODE", "parent_exit")
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    let mut child = command.spawn().unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success());
            break;
        }
        if Instant::now() >= end {
            let _ = child.kill();
            let _ = child.wait();
            panic!("crashing-parent fixture timed out");
        }
        std::thread::yield_now();
    }
    assert_eq!(server.paste(), "original after crash");
    server.set("done", false);
}

#[test]
fn native_ownership_loss_during_backpressured_read_cannot_resurrect_its_receipt() {
    let server = Server::start(Some(true));
    let (parent, socket) = UnixStream::pair().unwrap();
    let mut child = server.child("text_output::wayland_clipboard::tests::private_helper_entry");
    child
        .stdin(Stdio::from(OwnedFd::from(socket)))
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    let session = uuid::Uuid::new_v4();
    let owned = Arc::new(AtomicU64::new(0));
    let mut transport = Transport::connect(
        parent,
        StartingChild(Some(child.spawn().unwrap())),
        session,
        owned.clone(),
    )
    .unwrap();
    let (_wake, mut wake) = UnixStream::pair().unwrap();
    wake.set_nonblocking(true).unwrap();
    transport
        .request(
            1,
            Operation::Write {
                text: "x".repeat(8 * 1024 * 1024),
                previous: None,
            },
            &Cancellation::default(),
            &mut wake,
        )
        .unwrap();
    transport.wire.queue(Frame::new(READ, 2)).unwrap();
    transport.wire.flush().unwrap();
    let end = Instant::now() + Duration::from_secs(2);
    poll(&mut [fd(transport.wire.fd(), libc::POLLIN)], Some(end)).unwrap();
    // Leave the large read undrained, then replace its native source.
    server.set("new external copy", false);
    loop {
        if let Some(frame) = transport.wire.receive().unwrap() {
            if frame.op == LOST {
                transport.notice(&frame).unwrap();
            }
            if frame.op == REPLY {
                assert_eq!(frame.id, 2);
                assert_ne!(frame.flags & ERROR, 0);
                break;
            }
        } else {
            assert!(Instant::now() < end);
            poll(&mut [fd(transport.wire.fd(), libc::POLLIN)], Some(end)).unwrap();
        }
    }
    assert_eq!(owned.load(Ordering::Acquire), 0);
    assert_eq!(server.paste(), "new external copy");
    transport.detach();
}
