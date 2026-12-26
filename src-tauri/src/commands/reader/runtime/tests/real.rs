//! Explicit real package/document checks. Core transport uses the same existing
//! bundled archive/digest transaction; the prepared profile is a normal app-managed-store
//! generation. This does not launch or rebuild the installed Tauri application.
use super::*;
use crate::commands::reader::{read_reader_document_blocking, render_reader_page_blocking, Python};

struct BundledCore {
    archive: PathBuf,
}
impl CoreInstaller for BundledCore {
    fn install(&self, target: &Path, flag: &Arc<AtomicBool>) -> Result<PathBuf, String> {
        crate::tts::install_bundled_speech_archive(&self.archive, target, flag.clone())?;
        crate::tts::resolve_speech_runtime_root_for_app(target)
            .ok_or_else(|| "Empty prepared core.".into())
    }
}
// Observe actual candidate build or cached validation, not only fresh core
// extraction. Both are real preparation work; neither uses a mock-fixture wait.
struct PreparationProbe {
    packages: Packages,
    entered: Arc<AtomicBool>,
    fresh: Arc<AtomicBool>,
}
impl Builder for PreparationProbe {
    fn descriptor(&self, profile: Profile) -> Result<serde_json::Value, String> {
        self.packages.descriptor(profile)
    }
    fn build(
        &self,
        root: &Path,
        profile: Profile,
        flag: &Arc<AtomicBool>,
        claim: &Arc<fs::File>,
    ) -> Result<PathBuf, String> {
        self.fresh.store(true, Ordering::Release);
        self.entered.store(true, Ordering::Release);
        self.packages.build(root, profile, flag, claim)
    }
    fn validate(
        &self,
        root: &Path,
        python: &Path,
        profile: Profile,
        flag: &Arc<AtomicBool>,
        claim: &Arc<fs::File>,
    ) -> Result<(), String> {
        self.entered.store(true, Ordering::Release);
        self.packages.validate(root, python, profile, flag, claim)
    }
}
fn percentiles(mut values: Vec<u128>) -> (u128, u128) {
    values.sort_unstable();
    (
        values[(values.len() - 1) / 2],
        values[(values.len() * 95 / 100).min(values.len() - 1)],
    )
}

#[test]
#[ignore = "explicit package installation in app-managed model storage and actual PDF/DOCX/EPUB/text/render checks; no installed application"]
fn real_managed_reader_profiles_extract_formats_and_keep_cached_admission_independent() {
    use base64::Engine;
    let root = PathBuf::from(
        std::env::var("VOX_JOT_READER_VERIFY_ROOT")
            .expect("explicit app-managed Reader runtime root"),
    );
    let (_, archive) = crate::tts::managed_speech_runtime_archive_for_app()
        .expect("supported managed core platform");
    let archive = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("resources/tts-runtime")
        .join(archive);
    let entered = Arc::new(AtomicBool::new(false));
    let fresh = Arc::new(AtomicBool::new(false));
    let builder = Arc::new(PreparationProbe {
        packages: Packages {
            core: Arc::new(BundledCore { archive }),
        },
        entered: entered.clone(),
        fresh: fresh.clone(),
    });
    let owner = Owner::new(root.clone(), builder);
    let started = Instant::now();
    let extraction = owner
        .ensure(Profile::Extract, flag())
        .expect("prepare actual extraction packages");
    eprintln!(
        "reader_real_extraction_preparation_ms={}",
        started.elapsed().as_millis()
    );
    let inputs = tempdir().unwrap();
    let text = "Reader managed runtime verification uses normal document extraction.";
    let script = r#"import sys
from pathlib import Path
import fitz
from docx import Document
from ebooklib import epub
root=Path(sys.argv[1]); text=sys.argv[2]
(root/'sample.txt').write_text(text,encoding='utf-8')
(root/'sample.md').write_text('# Verification\n\n'+text,encoding='utf-8')
pdf=fitz.open(); page=pdf.new_page(); page.insert_text((72,72),text); pdf.save(root/'sample.pdf'); pdf.close()
document=Document(); document.add_paragraph(text); document.save(root/'sample.docx')
book=epub.EpubBook(); book.set_identifier('reader-verification'); book.set_title('Reader verification'); book.set_language('en')
chapter=epub.EpubHtml(title='Verification',file_name='chapter.xhtml',lang='en'); chapter.content='<html><body><p>'+text+'</p></body></html>'
book.add_item(chapter); book.toc=(epub.Link('chapter.xhtml','Verification','chapter'),); book.spine=['nav',chapter]; book.add_item(epub.EpubNcx()); book.add_item(epub.EpubNav()); epub.write_epub(str(root/'sample.epub'),book)
"#;
    let mut create = extraction.command();
    create.args(["-c", script]).arg(inputs.path()).arg(text);
    super::super::super::run_reader_setup_command(
        create,
        &AtomicBool::new(false),
        "Reader real fixture creation",
    )
    .unwrap();
    let extractor =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/python/reader_extract.py");
    let page_script = extractor.with_file_name("reader_page.py");
    for extension in ["txt", "md", "pdf", "docx", "epub"] {
        let path = inputs.path().join(format!("sample.{extension}"));
        let document = read_reader_document_blocking(
            path.to_str().unwrap(),
            Some(&extractor),
            Some(Python::Prepared(&extraction)),
            None,
        )
        .unwrap();
        assert!(
            document.text.contains(text),
            "{extension}: {}",
            document.text
        );
        assert!(!matches!(
            document.extraction_engine.as_str(),
            "rust-fallback" | "pdf-placeholder"
        ));
        assert!(document.word_count > 0 && !document.sections.is_empty());
        eprintln!(
            "reader_real_document format={extension} engine={} words={} pages={}",
            document.extraction_engine, document.word_count, document.page_count
        );
        if extension == "pdf" {
            let page = render_reader_page_blocking(
                Python::Prepared(&extraction),
                &page_script,
                &path,
                0,
                1.0,
                &AtomicBool::new(false),
            )
            .unwrap();
            let data = base64::engine::general_purpose::STANDARD
                .decode(page.image_data_url.split_once(',').unwrap().1)
                .unwrap();
            let image = inputs.path().join("rendered.png");
            fs::write(&image, data).unwrap();
            let mut decode = extraction.command();
            decode.args(["-c","import fitz,json,sys; p=fitz.Pixmap(sys.argv[1]); assert p.width>0 and p.height>0; print(json.dumps({'width':p.width,'height':p.height}))"]).arg(&image);
            let output = crate::owned_command::run(
                decode,
                &AtomicBool::new(false),
                Some(Duration::from_secs(30)),
                crate::owned_command::Stdout::Capped(16384),
            )
            .unwrap();
            assert!(output.status.success());
            let decoded: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert!(!page.words.is_empty());
            eprintln!(
                "reader_real_page decoded_png={}x{} words={}",
                decoded["width"],
                decoded["height"],
                page.words.len()
            );
        }
    }
    let measure = || {
        let flag = flag();
        let mut values = Vec::new();
        for _ in 0..2000 {
            let now = Instant::now();
            let lease = owner.ensure(Profile::Extract, flag.clone()).unwrap();
            values.push(now.elapsed().as_nanos());
            drop(lease);
        }
        percentiles(values)
    };
    let idle = measure();
    entered.store(false, Ordering::Release);
    fresh.store(false, Ordering::Release);
    let now = Instant::now();
    let cancel = flag();
    let alignment = start(&owner, Profile::Align, cancel.clone());
    let deadline = Instant::now() + crate::commands::reader::READER_SETUP_TIMEOUT;
    while !entered.load(Ordering::Acquire) && !alignment.is_finished() {
        if Instant::now() >= deadline {
            cancel.store(true, Ordering::Release);
            // Reap the actual job before reporting failure, rather than detaching
            // a preparation thread by panicking on a mock's five-second clock.
            let drained = alignment.join();
            drop(extraction);
            let stopped = owner.shutdown(Duration::from_secs(5));
            panic!("Real Reader preparation did not enter a stage before its deadline; worker_joined={}, shutdown={stopped:?}", drained.is_ok());
        }
        thread::sleep(Duration::from_millis(1));
    }
    let phase = if alignment.is_finished() {
        "completed-before-sample"
    } else if fresh.load(Ordering::Acquire) {
        "fresh-profile-preparation"
    } else {
        "cached-validation"
    };
    let concurrent = measure();
    let alignment = alignment
        .join()
        .unwrap()
        .expect("actual alignment package environment");
    assert!(alignment.python().is_file());
    eprintln!(
        "reader_real_alignment_environment_preparation_ms={}",
        now.elapsed().as_millis()
    );
    eprintln!("reader_real_cached_runtime_ns n=2000_each phase={phase} idle_p50={} idle_p95={} concurrent_preparation_p50={} concurrent_preparation_p95={}; cached environment admission during the observed background stage; completed-before-sample is not a concurrent-load sample; not recording/inference/installed latency",idle.0,idle.1,concurrent.0,concurrent.1);
    // A real checked-in spoken-English WAV exercises local-only model loading,
    // transcription, word mapping and actual sidecar publication. No rank/score.
    model::validate(&alignment.alignment_model(), &flag()).unwrap();
    let speech = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../test-data/file-transcription-samples/sample_speech_48k_mono.wav")
        .canonicalize()
        .unwrap();
    let words_path = inputs.path().join("real.words.json");
    let alignment_text =
        "This is a file transcription test for Vox Jot. One, two, three, four, five.";
    let manifest = inputs.path().join("alignment.json");
    fs::write(&manifest, serde_json::to_vec(&serde_json::json!({"language":"en","items":[{"wav":speech,"text":alignment_text,"out":words_path}]})).unwrap()).unwrap();
    let helper = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/python/reader_align.py");
    let mut command = alignment.command();
    command
        .arg(&helper)
        .arg("--manifest")
        .arg(&manifest)
        .arg("--model-dir")
        .arg(alignment.alignment_model())
        .env("HF_HUB_OFFLINE", "1")
        .env("TRANSFORMERS_OFFLINE", "1");
    let started = Instant::now();
    let result = crate::owned_command::run(
        command,
        &AtomicBool::new(false),
        Some(Duration::from_secs(120)),
        crate::owned_command::Stdout::Capped(32768),
    )
    .unwrap();
    assert!(
        result.status.success(),
        "actual offline alignment: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["aligned"], 1);
    assert_eq!(report["total"], 1);
    let words: Vec<serde_json::Value> =
        serde_json::from_slice(&fs::read(&words_path).unwrap()).unwrap();
    assert_eq!(words.len(), alignment_text.split_whitespace().count());
    let mut last = 0;
    for word in &words {
        let start = word["start_ms"].as_u64().unwrap();
        let end = word["end_ms"].as_u64().unwrap();
        assert!(start >= last && end >= start);
        last = end;
    }
    assert!(last > 0);
    eprintln!("reader_real_offline_alignment words={} final_end_ms={last} elapsed_ms={} source=checked_in_spoken_english local_files_only=true; one diagnostic batch, not ranked/full-suite or installed acceptance", words.len(), started.elapsed().as_millis());
    drop(alignment);
    drop(extraction);
    owner.shutdown(Duration::from_secs(5)).unwrap();
    drop(owner);
}
