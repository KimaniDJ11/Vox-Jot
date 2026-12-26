use super::*;
use crate::artifact_install::{DirectoryInstall, VerifiedSource};

fn complete(root: &Path, marker: &str) {
    fs::create_dir_all(root).unwrap();
    fs::write(root.join("config.json"), "{}").unwrap();
    fs::write(root.join("model.safetensors"), marker).unwrap();
}
fn source() -> Vec<VerifiedSource> {
    vec![VerifiedSource::new(
        "https://example.com/generation-fixture".into(),
        "a".repeat(64),
        1,
    )
    .unwrap()]
}
fn discover(assets: &assets::Assets, target: &Path, artifact: &str) -> Lease {
    assets
        .discover(
            artifact,
            &Selector {
                store: target.parent().unwrap().into(),
                routing_revision: 0,
            },
            &[target.into()],
            &install::Validation::MlxModel,
        )
        .unwrap()
        .unwrap()
}
#[test]
fn shared_asset_binding_carries_canonical_receipt_generation_and_excludes_all_readers() {
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("model");
    let artifact = "mlx_kitten_tts:kitten-tts-micro-0.8";
    let tx = DirectoryInstall::begin(&target, artifact, None).unwrap();
    complete(tx.stage(), "first");
    let first = tx
        .activate(source(), |root| install::Validation::MlxModel.check(root))
        .unwrap();
    let assets = assets::Assets::default();
    let lease = discover(&assets, &target, artifact);
    assert_eq!(lease.binding().artifact_id, artifact);
    assert_eq!(lease.binding().model_generation, first.generation);
    assert_eq!(lease.binding().model_root, target.canonicalize().unwrap());
    let tx = DirectoryInstall::begin(&target, artifact, None).unwrap();
    complete(tx.stage(), "second");
    assert!(tx
        .activate_guarded(
            source(),
            |root| install::Validation::MlxModel.check(root),
            || {
                crate::mlx_tts_runtime::ModelMutation::begin(
                    assets.begin_mutation(&target)?,
                    None,
                    artifact.into(),
                )
            }
        )
        .is_err());
    assert_eq!(
        fs::read_to_string(lease.path().join("model.safetensors")).unwrap(),
        "first"
    );
    drop(lease);
    let tx = DirectoryInstall::begin(&target, artifact, None).unwrap();
    complete(tx.stage(), "second");
    let second = tx
        .activate_guarded(
            source(),
            |root| install::Validation::MlxModel.check(root),
            || {
                crate::mlx_tts_runtime::ModelMutation::begin(
                    assets.begin_mutation(&target)?,
                    None,
                    artifact.into(),
                )
            },
        )
        .unwrap();
    assert_ne!(first.generation, second.generation);
    let lease = discover(&assets, &target, artifact);
    assert_eq!(lease.binding().model_generation, second.generation);
}

#[test]
fn invalid_zero_weight_files_cannot_grant_mlx_preparation() {
    let temp = tempfile::tempdir().unwrap();
    complete(temp.path(), "");
    assert!(install::Validation::MlxModel.check(temp.path()).is_err());
    fs::write(temp.path().join("model.safetensors"), "weights").unwrap();
    install::Validation::MlxModel.check(temp.path()).unwrap();
}

const FIXTURE: &str = r#"
import sys, socket, threading, pathlib, json
from vox_jot_speech.session import RuntimeSession
from vox_jot_mlx_tts.app import create_app
from vox_jot_mlx_tts.loader import PreparedModel
from vox_jot_mlx_tts.render import encode_wav
from types import SimpleNamespace
import uvicorn
session = RuntimeSession.read_parent(sys.stdin)
log = pathlib.Path(sys.argv[1])
def record(text):
    with log.open('a') as stream: stream.write(text+'\n')
def load(source, dependencies):
    marker = (pathlib.Path(source)/'model.safetensors').read_text()
    record('load:'+marker)
    return PreparedModel(SimpleNamespace(voices={'actual':None}), 'fixture', {})
def dispose(): record('dispose')
app=create_app(session, loader=load, dispose=dispose, synthesize=lambda model, options:encode_wav([.1,-.2,.3]*100,24000))
listener=socket.socket();listener.bind(('127.0.0.1',0));listener.listen(16)
app.state.port,app.state.announce=listener.getsockname()[1],True
if len(sys.argv)>2 and sys.argv[2]=='bad-finish':
    original=app.state.models.model_access
    def access(*args):
        result=original(*args)
        if args[-1]=='commit':result['revision']+=1
        return result
    app.state.models.model_access=access
server=uvicorn.Server(uvicorn.Config(app,log_level='warning',access_log=False,timeout_graceful_shutdown=1))
app.state.stop_failed_runtime=lambda:setattr(server,'should_exit',True)
def watch():
    while sys.stdin.read(1):pass
    server.should_exit=True
threading.Thread(target=watch,daemon=True).start()
try:server.run(sockets=[listener])
finally:listener.close()
"#;

#[test]
#[ignore = "controlled owned MLX adapter process and real filesystem transactions; requires repository verification Python, no GPU/model/installed app"]
fn owned_mlx_generation_transaction_reuses_retires_replaces_and_reaps_on_bad_finish() {
    for bad_finish in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("model");
        let log = temp.path().join("worker.log");
        let artifact = "mlx_kitten_tts:kitten-tts-micro-0.8";
        let tx = DirectoryInstall::begin(&target, artifact, None).unwrap();
        complete(tx.stage(), "first");
        tx.activate(source(), |root| install::Validation::MlxModel.check(root))
            .unwrap();
        let assets = assets::Assets::default();
        let owner = Arc::new(crate::owned_speech_runtime::OwnedSpeechRuntime::default());
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let session = owner
            .ensure_started_with_protocol(crate::mlx_tts_runtime::protocol(), || {
                let mut command = std::process::Command::new(root.join(".venv/bin/python"));
                command
                    .args([
                        "-u",
                        "-c",
                        &format!(
                            "import sys; sys.path.insert(0, {});\n{}",
                            serde_json::to_string(&root.join("src-tauri/resources/python"))
                                .unwrap(),
                            FIXTURE
                        ),
                    ])
                    .arg(&log)
                    .env("PYTHONDONTWRITEBYTECODE", "1");
                if bad_finish {
                    command.arg("bad-finish");
                }
                Ok(command)
            })
            .unwrap();
        let gate = Arc::new(crate::inference_admission::InferenceAdmission::default());
        let readiness = Arc::new(crate::model_readiness::EngineReadiness::default());
        let prepare = |session| {
            let model = discover(&assets, &target, artifact);
            let preparation = crate::mlx_tts_runtime::TtsPreparation::new(
                readiness.clone(),
                "kitten-tts-micro-0.8",
                model.binding(),
            );
            crate::mlx_tts_runtime::MlxTtsLease::prepare(
                owner.clone(),
                session,
                model,
                temp.path().to_string_lossy().into_owned(),
                gate.clone(),
                &AtomicBool::new(false),
                preparation,
            )
            .unwrap()
        };
        let first = prepare(session.clone());
        assert_eq!(first.voices(&AtomicBool::new(false)).unwrap(), ["actual"]);
        let output = first
            .synthesize(
                serde_json::json!({"text":"Actual binding fixture"}),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(hound::WavReader::open(&output).unwrap().duration(), 300);
        fs::remove_file(output).unwrap();
        assert!(assets.begin_mutation(&target).is_err());
        // Cache loss cannot mistake a live prepared Python claim for idle.
        let independent = assets::Assets::default();
        assert!(crate::mlx_tts_runtime::ModelMutation::begin(
            independent.begin_mutation(&target).unwrap(),
            Some(owner.clone()),
            artifact.into()
        )
        .is_err());
        assert!(session.is_active());
        assert_eq!(first.voices(&AtomicBool::new(false)).unwrap(), ["actual"]);
        assert_eq!(
            fs::read_to_string(target.join("model.safetensors")).unwrap(),
            "first"
        );
        drop(first);
        let second = prepare(session.clone());
        drop(second);
        assert_eq!(
            fs::read_to_string(&log)
                .unwrap()
                .lines()
                .filter(|s| *s == "load:first")
                .count(),
            1
        );
        let tx = DirectoryInstall::begin(&target, artifact, None).unwrap();
        complete(tx.stage(), "second");
        tx.activate_guarded(
            source(),
            |root| install::Validation::MlxModel.check(root),
            || {
                crate::mlx_tts_runtime::ModelMutation::begin(
                    assets.begin_mutation(&target)?,
                    Some(owner.clone()),
                    artifact.into(),
                )
            },
        )
        .unwrap();
        assert!(fs::read_to_string(&log).unwrap().contains("dispose"));
        if bad_finish {
            assert!(
                owner.process_id().is_none(),
                "bad finish must reap the exact worker before releasing file admission"
            );
            assert!(assets.begin_mutation(&target).is_ok());
        } else {
            let current = prepare(session);
            assert!(fs::read_to_string(&log).unwrap().contains("load:second"));
            assert_eq!(current.voices(&AtomicBool::new(false)).unwrap(), ["actual"]);
            drop(current);
            // Native discovery cache loss must not bypass warm-worker retirement.
            let rediscovered = assets::Assets::default();
            DirectoryInstall::begin(&target, artifact, None)
                .unwrap()
                .remove_active(|| {
                    crate::mlx_tts_runtime::ModelMutation::begin(
                        rediscovered.begin_mutation(&target)?,
                        Some(owner.clone()),
                        artifact.into(),
                    )
                })
                .unwrap();
            assert!(!target.exists());
        }
        owner.stop();
        assert!(owner.process_id().is_none());
    }
}
