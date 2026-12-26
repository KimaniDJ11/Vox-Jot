use super::*;
use crate::artifact_install::{read_receipt, VerifiedSource};
use sha2::{Digest, Sha256};
use std::{fs, sync::atomic::Ordering, time::Duration};

const REVISION: &str = "1111111111111111111111111111111111111111";

fn body() -> Vec<u8> {
    let mut bytes = b"GGUF".to_vec();
    bytes.extend(3_u32.to_le_bytes());
    bytes.extend(1_u64.to_le_bytes());
    bytes.extend(1_u64.to_le_bytes());
    bytes.extend([0_u8; 64]);
    bytes
}

#[test]
fn import_requires_all_regular_split_shards_and_the_first_entry() {
    let folder = tempfile::tempdir().unwrap();
    let first = folder.path().join("model-00001-of-00002.gguf");
    let second = folder.path().join("model-00002-of-00002.gguf");
    fs::write(&first, body()).unwrap();
    assert!(files_for_entry(&first).is_err());
    fs::write(&second, body()).unwrap();
    assert_eq!(
        files_for_entry(&first).unwrap(),
        vec![first.clone(), second.clone()]
    );
    assert!(files_for_entry(&second).is_err());
    fs::write(&second, b"truncated").unwrap();
    assert!(files_for_entry(&first).is_err());
}

#[cfg(unix)]
#[test]
fn import_rejects_symlink_shards_instead_of_uploading_outside_bytes() {
    let folder = tempfile::tempdir().unwrap();
    let outside = folder.path().join("outside.gguf");
    fs::write(&outside, body()).unwrap();
    let entry = folder.path().join("linked.gguf");
    std::os::unix::fs::symlink(&outside, &entry).unwrap();
    assert!(files_for_entry(&entry).is_err());
}

fn file(name: &str) -> HfInstallFile {
    let bytes = body();
    HfInstallFile {
        relative: name.into(),
        source: VerifiedSource::new(
            format!("https://publisher.test/{name}"),
            hex::encode(Sha256::digest(&bytes)),
            bytes.len() as u64,
        )
        .unwrap(),
    }
}

#[test]
fn automatic_quant_choice_is_deterministic_and_excludes_auxiliary_weights() {
    let plan = Plan::select(
        vec![
            file("x-Q8_0.gguf"),
            file("x-Q4_K_M.gguf"),
            file("mmproj-Q4_K_M.gguf"),
            file("imatrix-Q4_K_M.gguf"),
            file("nested/.hidden-Q4_K_M.gguf"),
        ],
        None,
    )
    .unwrap();
    assert_eq!(plan.entry, "x-Q4_K_M.gguf");
    assert_eq!(plan.files.len(), 1);
    let plan = Plan::select(vec![file("b.gguf"), file("a.gguf")], None).unwrap();
    assert_eq!(plan.entry, "a.gguf");
}

#[test]
fn explicit_nested_filename_uses_the_publishers_exact_url_and_a_bounded_local_layout() {
    let plan = Plan::select(
        vec![file("nested/My Model.gguf"), file("x-Q4_K_M.gguf")],
        Some("nested/My Model.gguf"),
    )
    .unwrap();
    assert_eq!(plan.entry, "My Model.gguf");
    assert!(plan.files[0].source.url.ends_with("nested/My%20Model.gguf"));
    assert!(Plan::select(vec![file("nested/My Model.gguf")], Some("My Model.gguf")).is_err());
}

#[test]
fn requested_paths_cannot_escape_or_select_non_model_files() {
    for path in [
        "../model.gguf",
        "/model.gguf",
        "C:/model.gguf",
        "a\\b.gguf",
        ".vox-jot-receipt/model.gguf",
        "model\nFROM.gguf",
        "nested/.hidden.gguf",
        "mmproj.gguf",
        "imatrix.gguf",
        "weights.bin",
    ] {
        assert!(
            Plan::select(vec![file(path)], Some(path)).is_err(),
            "{path:?}"
        );
    }
}

#[test]
fn split_selection_requires_the_whole_group_and_returns_its_first_shard() {
    let names = [
        "q/model-00003-of-00003.gguf",
        "q/model-00001-of-00003.gguf",
        "q/model-00002-of-00003.gguf",
    ];
    let plan = Plan::select(names.iter().map(|p| file(p)).collect(), Some(names[2])).unwrap();
    assert_eq!(plan.entry, "model-00001-of-00003.gguf");
    assert_eq!(plan.files.len(), 3);
    assert!(Plan::select(vec![file(names[1]), file(names[2])], None).is_err());
    assert!(Plan::select(vec![file("q/model-00001-of-00000.gguf")], None).is_err());
    assert!(Plan::select(vec![file("q/model-00001-of-99999.gguf")], None).is_err());
    assert!(is_entry(names[1]));
    assert!(!is_entry(names[0]));
}

#[test]
fn semantic_validation_rejects_truncation_wrong_format_version_and_empty_models() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("model.gguf");
    fs::write(&path, body()).unwrap();
    validate_header(&path).unwrap();
    for range in [0..4, 4..8, 8..16, 16..24] {
        let mut bytes = body();
        bytes[range].fill(0);
        fs::write(&path, bytes).unwrap();
        assert!(validate_header(&path).is_err());
    }
    for bytes in [b"GGUF".to_vec(), body()[..24].to_vec()] {
        fs::write(&path, bytes).unwrap();
        assert!(validate_header(&path).is_err());
    }
}

fn serve(replies: Vec<(String, u16, Vec<u8>)>) -> (HfSource, std::thread::JoinHandle<()>) {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let source = HfSource::fixture(format!("http://{}", server.server_addr()));
    let task = std::thread::spawn(move || {
        for (path, status, bytes) in replies {
            let request = server
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .expect("missing publisher request");
            assert_eq!(request.method(), &tiny_http::Method::Get);
            assert_eq!(request.url(), path);
            assert!(request
                .headers()
                .iter()
                .any(|h| h.field.equiv("Authorization")
                    && h.value.as_str() == "Bearer test-only-token"));
            request
                .respond(tiny_http::Response::from_data(bytes).with_status_code(status))
                .unwrap();
        }
    });
    (source, task)
}

fn manifest(name: &str, bytes: &[u8]) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({ "sha": REVISION, "siblings": [
        {"rfilename": name, "lfs": {"sha256": hex::encode(Sha256::digest(bytes)), "size": bytes.len()}}
    ]})).unwrap()
}

fn fixture(
    target: &Path,
    name: &str,
    expected: &[u8],
    actual: Vec<u8>,
) -> (HfSource, std::thread::JoinHandle<()>) {
    fs::create_dir(target).unwrap();
    fs::write(target.join("prior"), "working").unwrap();
    serve(vec![
        (
            "/api/models/owner/model?blobs=true".into(),
            200,
            manifest(name, expected),
        ),
        (
            format!(
                "/owner/model/resolve/{REVISION}/{}",
                crate::artifact_download::encode_hf_path(name)
            ),
            200,
            actual,
        ),
    ])
}

#[tokio::test]
async fn real_transfer_pins_nested_path_digest_and_receipt_before_success() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("model");
    let name = "nested/My Model.gguf";
    let (source, server) = fixture(&target, name, &body(), body());
    let event_target = target.clone();
    let callback = Arc::new(move |p: crate::artifact_download::ArtifactProgress| {
        if p.phase == "complete" {
            assert!(read_receipt(&event_target).is_some());
            assert!(!event_target.join("prior").exists());
        } else {
            assert!(event_target.join("prior").exists());
        }
    });
    let path = install_from_source(
        &source,
        &target,
        "canonical-id",
        "owner/model",
        Some(name),
        Arc::new(AtomicBool::new(false)),
        Some(callback),
    )
    .await
    .unwrap();
    assert_eq!(path, target.join("My Model.gguf"));
    assert_eq!(fs::read(&path).unwrap(), body());
    let receipt = read_receipt(&target).unwrap();
    assert_eq!(receipt.artifact_id, "canonical-id");
    assert_eq!(receipt.files, 1);
    assert!(receipt.sources[0].url.contains(REVISION));
    server.join().unwrap();
}

#[tokio::test]
async fn same_size_corruption_and_digest_valid_non_gguf_preserve_prior_payload() {
    for semantic in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("model");
        let mut corrupt = body();
        corrupt[0] = b'X';
        let expected = if semantic { corrupt.clone() } else { body() };
        let (source, server) = fixture(&target, "model.gguf", &expected, corrupt);
        assert!(install_from_source(
            &source,
            &target,
            "canonical-id",
            "owner/model",
            None,
            Arc::new(AtomicBool::new(false)),
            None
        )
        .await
        .is_err());
        assert_eq!(fs::read(target.join("prior")).unwrap(), b"working");
        assert!(read_receipt(&target).is_none());
        server.join().unwrap();
    }
}

#[tokio::test]
async fn cancellation_after_transfer_does_not_publish_or_delete_the_prior_generation() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("model");
    let (source, server) = fixture(&target, "model.gguf", &body(), body());
    let flag = Arc::new(AtomicBool::new(false));
    let cancel = flag.clone();
    let callback = Arc::new(move |p: crate::artifact_download::ArtifactProgress| {
        assert_ne!(p.phase, "complete");
        if p.phase == "installing" {
            cancel.store(true, Ordering::Release);
        }
    });
    assert!(crate::artifact_download::is_cancelled_error(
        &install_from_source(
            &source,
            &target,
            "canonical-id",
            "owner/model",
            None,
            flag,
            Some(callback)
        )
        .await
        .unwrap_err()
    ));
    assert_eq!(fs::read(target.join("prior")).unwrap(), b"working");
    server.join().unwrap();
}

#[tokio::test]
async fn publisher_failure_never_trusts_existing_nonempty_or_same_size_bytes() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("model");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("model.gguf"), body()).unwrap();
    let (source, server) = serve(vec![(
        "/api/models/owner/model?blobs=true".into(),
        503,
        vec![],
    )]);
    assert!(install_from_source(
        &source,
        &target,
        "canonical-id",
        "owner/model",
        None,
        Arc::new(AtomicBool::new(false)),
        None
    )
    .await
    .is_err());
    assert_eq!(fs::read(target.join("model.gguf")).unwrap(), body());
    assert!(read_receipt(&target).is_none());
    server.join().unwrap();
}

#[tokio::test]
async fn invalid_requested_paths_fail_before_publisher_io_or_target_preparation() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("absent");
    let source = HfSource::fixture("http://127.0.0.1:9".into());
    let expected = crate::artifact_download::hf::validate_relative("../model.gguf").unwrap_err();
    let actual = install_from_source(
        &source,
        &target,
        "fixture",
        "invalid repo",
        Some("../model.gguf"),
        Arc::new(AtomicBool::new(false)),
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(actual, expected);
    assert!(!target.exists());
}

#[test]
fn model_identifiers_never_name_the_model_root_runtime_or_a_parent_directory() {
    let root = Path::new("store/llm");
    for id in [
        ".",
        "..",
        "runtime",
        "../../outside",
        "team/model",
        "team:model",
    ] {
        let target = install_directory(root, id).unwrap();
        assert!(target.starts_with(root.join(INSTALL_DIRECTORY)));
        assert_eq!(target.strip_prefix(root).unwrap().components().count(), 2);
        assert_ne!(target, root);
        assert_ne!(target, root.join("runtime"));
    }
    assert_ne!(
        storage_key("team/model").unwrap(),
        storage_key("team:model").unwrap()
    );
    for id in ["", "   ", " model", "model ", "model\nname"] {
        assert!(storage_key(id).is_err());
    }
}

#[test]
fn deeply_nested_publisher_paths_do_not_exceed_local_discovery_depth() {
    let path = format!("{}weights.gguf", "folder/".repeat(60));
    let plan = Plan::select(vec![file(&path)], Some(&path)).unwrap();
    assert_eq!(plan.entry, "weights.gguf");
    assert_eq!(plan.files[0].relative, "weights.gguf");
    assert!(plan.files[0].source.url.contains(&path));
}
