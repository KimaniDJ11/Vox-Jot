use super::*;
use crate::commands::tts::{encode_reader_output, ReaderExportArtifacts};
use crate::media_runtime::MediaRuntime;
use std::os::unix::fs::PermissionsExt;
use tempfile::{tempdir, TempDir};

struct Book {
    root: TempDir,
    repository: Arc<Repository>,
    document: ReaderOpenedDocument,
}
impl Book {
    fn new() -> Self {
        let root = tempdir().unwrap();
        let source = root.path().join("book.txt");
        fs::write(&source, "Saved book for native export.").unwrap();
        let repository = Arc::new(Repository::new(root.path().join("library")));
        let ticket = repository.begin(&reader_document_id(&source)).unwrap();
        let document = read_reader_document_blocking(
            source.to_str().unwrap(),
            None,
            None,
            Some((&repository, &ticket)),
        )
        .unwrap();
        let handle = ticket.handle().unwrap();
        drop(ticket);
        Self {
            root,
            repository,
            document: ReaderOpenedDocument { document, handle },
        }
    }
    fn claim(&self, flag: Arc<AtomicBool>) -> Arc<DocumentUse> {
        self.repository
            .use_audio(&self.document.handle, flag)
            .unwrap()
    }
    fn staging(&self, format: &str) -> Staging {
        let id = uuid::Uuid::new_v4();
        let input = self.root.path().join(format!("{id}.wav"));
        let manifest = self.root.path().join(format!("{id}.json"));
        let encoded = self.root.path().join(format!("{id}.tmp.{format}"));
        let target = self.root.path().join(format!("book.{format}"));
        let mut artifacts = ReaderExportArtifacts::default();
        for path in [&input, &manifest, &encoded] {
            artifacts.own(path.clone());
        }
        fs::write(&manifest, "owned encoder inputs").unwrap();
        if !target.exists() {
            fs::write(&target, b"previous export").unwrap();
        }
        wave(&input);
        Staging {
            input,
            manifest,
            encoded,
            target,
            artifacts,
        }
    }
}
struct Staging {
    input: PathBuf,
    manifest: PathBuf,
    encoded: PathBuf,
    target: PathBuf,
    artifacts: ReaderExportArtifacts,
}
impl Staging {
    fn paths(&self) -> Vec<PathBuf> {
        vec![
            self.input.clone(),
            self.manifest.clone(),
            self.encoded.clone(),
        ]
    }
    fn args(&self) -> Vec<String> {
        vec![
            "-i".into(),
            self.input.to_string_lossy().into_owned(),
            "-y".into(),
            self.encoded.to_string_lossy().into_owned(),
        ]
    }
}
fn wave(path: &Path) {
    let mut writer = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 1,
            sample_rate: 24000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )
    .unwrap();
    for i in 0..2400 {
        writer
            .write_sample(((i as f32 * 0.12).sin() * 10000.0) as i16)
            .unwrap();
    }
    writer.finalize().unwrap();
}
fn media() -> Arc<MediaRuntime> {
    let media = Arc::new(MediaRuntime::default());
    media
        .configure_bundle(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/media-runtime"),
        )
        .unwrap();
    media.require_configured().unwrap();
    media
}
fn sleeping_encoder(book: &Book, staging: &Staging) -> Arc<MediaRuntime> {
    let script = book.root.path().join("encoder.sh");
    fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf partial > '{}'\nsleep 60 &\necho $! > '{}'\necho $$ > '{}'\nwait\n",
            staging.encoded.display(),
            book.root.path().join("child").display(),
            book.root.path().join("parent").display()
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    Arc::new(MediaRuntime::fixture_executable(script))
}
async fn pid(path: &Path) -> u32 {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(pid) = fs::read_to_string(path)
                .ok()
                .and_then(|s| s.trim().parse().ok())
            {
                break pid;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap()
}
fn stopped(pid: u32) {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&out.stdout);
    assert!(
        state.trim().is_empty() || state.trim().starts_with('Z'),
        "encoder still executing: {state}"
    );
}
async fn cleaned(paths: &[PathBuf]) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while paths.iter().any(|p| p.exists()) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
}
async fn decode(media: Arc<MediaRuntime>, path: PathBuf) {
    let (samples, rate) = tokio::task::spawn_blocking(move || {
        media
            .read_file(
                path.to_str().unwrap(),
                24000,
                &crate::cancellation::Cancellation::default(),
            )
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(rate, 24000);
    assert!(!samples.is_empty());
    assert!(samples.iter().any(|s| s.abs() > 0.05));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn normal_encoder_completion_publishes_decodable_mp3_and_m4b_and_cleans_staging() {
    for format in ["mp3", "m4b"] {
        let book = tokio::task::spawn_blocking(Book::new).await.unwrap();
        let staged = book.staging(format);
        let paths = staged.paths();
        let args = staged.args();
        let target = staged.target.clone();
        let media = media();
        encode_reader_output(
            media.clone(),
            args,
            book.claim(Arc::new(AtomicBool::new(false))),
            staged.artifacts,
            staged.encoded,
            staged.target,
        )
        .await
        .unwrap();
        cleaned(&paths).await;
        decode(media, target).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn actual_encoder_error_preserves_previous_output_and_the_same_document_can_retry() {
    let book = tokio::task::spawn_blocking(Book::new).await.unwrap();
    let media = media();
    let flag = Arc::new(AtomicBool::new(false));
    let staged = book.staging("mp3");
    fs::write(&staged.input, b"not audio").unwrap();
    let paths = staged.paths();
    let args = staged.args();
    let target = staged.target.clone();
    assert!(encode_reader_output(
        media.clone(),
        args,
        book.claim(flag.clone()),
        staged.artifacts,
        staged.encoded,
        staged.target
    )
    .await
    .unwrap_err()
    .contains("ffmpeg failed"));
    cleaned(&paths).await;
    assert_eq!(fs::read(&target).unwrap(), b"previous export");
    assert!(!flag.load(Ordering::Acquire));
    let staged = book.staging("mp3");
    let paths = staged.paths();
    let args = staged.args();
    encode_reader_output(
        media.clone(),
        args,
        book.claim(flag),
        staged.artifacts,
        staged.encoded,
        staged.target,
    )
    .await
    .unwrap();
    cleaned(&paths).await;
    decode(media, target).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn document_retirement_stops_the_actual_encoder_before_removal_and_retains_prior_output() {
    let book = tokio::task::spawn_blocking(Book::new).await.unwrap();
    let staged = book.staging("m4b");
    let media = sleeping_encoder(&book, &staged);
    let paths = staged.paths();
    let args = staged.args();
    let target = staged.target.clone();
    let claim = book.claim(Arc::new(AtomicBool::new(false)));
    let cache = claim.cache_dir().unwrap().to_path_buf();
    let encoding = tokio::spawn(encode_reader_output(
        media,
        args,
        claim,
        staged.artifacts,
        staged.encoded,
        staged.target,
    ));
    let parent = pid(&book.root.path().join("parent")).await;
    let child = pid(&book.root.path().join("child")).await;
    let removal = book
        .repository
        .admit_removal(&book.document.document.id)
        .await
        .unwrap();
    let removing = tokio::spawn(async move { removal.complete(Duration::from_secs(3)).await });
    assert!(encoding.await.unwrap().is_err());
    removing.await.unwrap().unwrap();
    cleaned(&paths).await;
    stopped(parent);
    stopped(child);
    assert!(!cache.exists());
    assert_eq!(fs::read(target).unwrap(), b"previous export");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn abandoned_encoder_waiter_retains_inputs_until_caller_cancellation_reaps_the_child() {
    let book = tokio::task::spawn_blocking(Book::new).await.unwrap();
    let staged = book.staging("mp3");
    let media = sleeping_encoder(&book, &staged);
    let paths = staged.paths();
    let args = staged.args();
    let target = staged.target.clone();
    let policy = Arc::new(crate::audio_policy::AudioPolicy::default());
    let caller = crate::tts::TtsRenderCancellation::for_policy(&policy);
    let encoding = tokio::spawn(encode_reader_output(
        media,
        args,
        book.claim(caller.flag.clone()),
        staged.artifacts,
        staged.encoded,
        staged.target,
    ));
    let parent = pid(&book.root.path().join("parent")).await;
    let child = pid(&book.root.path().join("child")).await;
    encoding.abort();
    assert!(
        paths.iter().all(|p| p.exists()),
        "waiting caller released active encoder inputs"
    );
    drop(caller);
    cleaned(&paths).await;
    stopped(parent);
    stopped(child);
    assert_eq!(fs::read(target).unwrap(), b"previous export");
    assert!(book.claim(Arc::new(AtomicBool::new(false))).check().is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn already_cancelled_encoder_never_spawns_or_replaces_output() {
    let book = tokio::task::spawn_blocking(Book::new).await.unwrap();
    let staged = book.staging("mp3");
    let media = sleeping_encoder(&book, &staged);
    let paths = staged.paths();
    let args = staged.args();
    let target = staged.target.clone();
    let flag = Arc::new(AtomicBool::new(false));
    let claim = book.claim(flag.clone());
    flag.store(true, Ordering::Release);
    assert!(encode_reader_output(
        media,
        args,
        claim,
        staged.artifacts,
        staged.encoded,
        staged.target
    )
    .await
    .is_err());
    cleaned(&paths).await;
    assert!(!book.root.path().join("parent").exists());
    assert_eq!(fs::read(target).unwrap(), b"previous export");
}

#[test]
#[ignore = "explicit export-control timing; no model/device/installed app"]
fn encoder_control_completion_and_flag_forwarding_timing() {
    let media = MediaRuntime::fixture_executable(PathBuf::from("/usr/bin/true"));
    media
        .run_ffmpeg(&[], &crate::cancellation::Cancellation::default())
        .unwrap();
    let measure = |forwarded: bool| {
        let mut samples = Vec::new();
        for _ in 0..60 {
            let start = std::time::Instant::now();
            if forwarded {
                let scope =
                    crate::cancellation::FlagCancellation::new(Arc::new(AtomicBool::new(false)));
                assert!(media
                    .run_ffmpeg(&[], &scope.token())
                    .unwrap()
                    .status
                    .success());
                drop(scope);
            } else {
                assert!(media
                    .run_ffmpeg(&[], &crate::cancellation::Cancellation::default())
                    .unwrap()
                    .status
                    .success());
            }
            samples.push(start.elapsed().as_nanos());
        }
        samples.sort_unstable();
        (samples[29], samples[56])
    };
    let direct = measure(false);
    let forwarded = measure(true);
    let mut propagation = Vec::new();
    tauri::async_runtime::block_on(async {
        for _ in 0..40 {
            let flag = Arc::new(AtomicBool::new(false));
            let scope = crate::cancellation::FlagCancellation::new(flag.clone());
            let token = scope.token();
            tokio::time::sleep(Duration::from_millis(1)).await;
            let start = std::time::Instant::now();
            flag.store(true, Ordering::Release);
            tokio::time::timeout(Duration::from_secs(1), token.cancelled())
                .await
                .unwrap();
            propagation.push(start.elapsed().as_nanos());
        }
    });
    propagation.sort_unstable();
    eprintln!("encoder_control_ns n_completion=60_each direct_p50={} direct_p95={} forwarded_p50={} forwarded_p95={} flag_propagation_n=40 after_1ms_observer_warmup_p50={} p95={}; explicit export control only, not recording/inference/paste/provider/installed latency",direct.0,direct.1,forwarded.0,forwarded.1,propagation[19],propagation[37]);
}
