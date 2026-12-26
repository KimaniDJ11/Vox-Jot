//! Canonical installation admission shared by IPC, selection and public API.
//! Preparation is background work; capture/inference never acquires this owner.
use super::catalog::{install_definition, install_definitions, InstallDefinition};
use super::TtsManager;
use crate::artifact_download::{self, ArtifactProgress, DownloadJob};

pub(crate) struct Installation {
    definition: InstallDefinition,
    job: DownloadJob,
}

impl Installation {
    pub(crate) fn for_selection(provider_id: &str, model_id: Option<&str>) -> Result<Self, String> {
        let model_id = model_id
            .or_else(|| {
                install_definitions()
                    .into_iter()
                    .find(|definition| definition.provider_id() == provider_id)
                    .map(|definition| definition.id())
            })
            .ok_or_else(|| format!("No canonical TTS model is configured for '{provider_id}'."))?;
        Self::begin(provider_id, model_id)
    }

    pub(crate) fn model_id(&self) -> &'static str {
        self.definition.id()
    }
    /// Resolve before admission or filesystem/network work. All entry points
    /// reserve the same canonical job, including while a UI worker is queued.
    pub(crate) fn begin(provider_id: &str, model_id: &str) -> Result<Self, String> {
        let definition = install_definition(provider_id, model_id)?;
        let job = artifact_download::begin_download_job("tts", &definition.artifact_id())?;
        Ok(Self { definition, job })
    }

    pub(crate) fn artifact_id(&self) -> String {
        self.definition.artifact_id()
    }

    pub(super) async fn execute<T, F, Fut, P>(self, work: F, publish: P) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(InstallDefinition, std::sync::Arc<std::sync::atomic::AtomicBool>) -> Fut
            + Send
            + 'static,
        Fut: std::future::Future<Output = Result<T, String>> + 'static,
        P: Fn(&str, &str, Option<&str>) + Send + Sync + 'static,
    {
        self.execute_with_commit(work, Ok, publish).await
    }

    pub(super) async fn execute_with_commit<T, U, F, Fut, C, P>(
        self,
        work: F,
        commit: C,
        publish: P,
    ) -> Result<U, String>
    where
        T: Send + 'static,
        U: Send + 'static,
        F: FnOnce(InstallDefinition, std::sync::Arc<std::sync::atomic::AtomicBool>) -> Fut
            + Send
            + 'static,
        Fut: std::future::Future<Output = Result<T, String>> + 'static,
        C: FnOnce(T) -> Result<U, String> + Send + 'static,
        P: Fn(&str, &str, Option<&str>) + Send + Sync + 'static,
    {
        let flag = self.job.flag();
        let mut waiter = artifact_download::DownloadScope::new(Some(flag.clone()));
        let publish = std::sync::Arc::new(publish);
        let id = self.artifact_id();
        // This supervisor outlives a dropped HTTP/IPC waiter. Dropping the
        // waiter signals cancellation; the registered worker drains and emits
        // the terminal result before releasing its one admission.
        let worker = tokio::spawn(async move {
            let failure_publisher = publish.clone();
            let failure_id = id.clone();
            let terminal_published = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let published = terminal_published.clone();
            publish(&id, "preparing", None);
            let result =
                crate::background::run_background("tts-model-install", move || async move {
                    let result = work(self.definition, self.job.flag()).await;
                    let completed = completion(&self.job, result);
                    // Closing cancellation and committing selection share this
                    // owner. A cancelled or failed warm load cannot commit;
                    // an accepted commit cannot later be reported cancelled.
                    let result = completed.result.and_then(commit);
                    let phase = if completed.phase == "complete" && result.is_err() {
                        "failed"
                    } else {
                        completed.phase
                    };
                    publish(&id, phase, result.as_ref().err().map(String::as_str));
                    published.store(true, std::sync::atomic::Ordering::Release);
                    result
                })
                .await;
            if !terminal_published.load(std::sync::atomic::Ordering::Acquire) {
                // A panic drops the job guard, signalling its native
                // children. Retained preparation lifetimes fence retries
                // until those actual workers finish.
                while artifact_download::job_has_live_workers(&flag) {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                let error =
                    "TTS installation stopped in its preparation worker. Retry from Model Hub.";
                failure_publisher(&failure_id, "failed", Some(error));
                return Err(error.into());
            }
            result
        });
        let result = worker.await.map_err(|_| {
            "TTS installation supervision stopped. Retry from Model Hub.".to_string()
        })?;
        waiter.finish();
        result
    }
}

struct Completion<T> {
    phase: &'static str,
    result: Result<T, String>,
}

fn completion<T>(job: &DownloadJob, result: Result<T, String>) -> Completion<T> {
    if job.close_for_completion() {
        Completion {
            phase: "cancelled",
            result: Err(
                "TTS model installation was cancelled. Select the model explicitly to retry."
                    .into(),
            ),
        }
    } else {
        Completion {
            phase: if result.is_ok() { "complete" } else { "failed" },
            result,
        }
    }
}

/// Only the installation owner publishes the terminal outcome. Nested file,
/// snapshot and archive completion cannot release UI cancellation early.
pub(super) fn preparation_progress(mut progress: ArtifactProgress) -> ArtifactProgress {
    if progress.phase == "complete" {
        progress.phase = "finalizing".into();
    } else if progress.phase == "failed" {
        // A failed mirror may still have a verified publisher fallback. The
        // installation owner reports failure only after all sources drain.
        progress.phase = "preparing".into();
        progress.error = None;
    }
    progress
}

pub(super) fn emit_status(
    app: &tauri::AppHandle,
    model_id: &str,
    phase: &str,
    error: Option<&str>,
) {
    artifact_download::emit_artifact_progress(
        app,
        artifact_download::progress("tts", model_id, phase, None, None, None, 0, 0, error),
    );
}

impl TtsManager {
    pub(crate) async fn prepare_model_selection<U, F, Fut, C>(
        self: &std::sync::Arc<Self>,
        installation: Installation,
        resolve: F,
        commit: C,
    ) -> Result<U, String>
    where
        U: Send + 'static,
        F: FnOnce() -> Fut + Send + 'static,
        Fut: std::future::Future<
                Output = Result<crate::model_platform::CatalogModelDescriptor, String>,
            > + 'static,
        C: FnOnce(crate::model_platform::CatalogModelDescriptor) -> Result<U, String>
            + Send
            + 'static,
    {
        let manager = self.clone();
        let app = self.app_handle.clone();
        installation
            .execute_with_commit(
                move |definition, flag| async move {
                    crate::artifact_download::ensure_download_not_cancelled(Some(&flag))?;
                    let model = resolve().await?;
                    crate::artifact_download::ensure_download_not_cancelled(Some(&flag))?;
                    if !model.installed && model.downloadable {
                        manager
                            .install_definition(definition, Some(flag.clone()))
                            .await?;
                    }
                    manager
                        .prepare_sidecar_provider(
                            definition.provider_id(),
                            Some(definition.id()),
                            flag,
                        )
                        .await?;
                    Ok(model)
                },
                commit,
                move |id, phase, error| emit_status(&app, id, phase, error),
            )
            .await
    }

    pub(crate) async fn install_model(
        self: &std::sync::Arc<Self>,
        installation: Installation,
    ) -> Result<(), String> {
        let manager = self.clone();
        let app = self.app_handle.clone();
        installation
            .execute(
                move |definition, flag| async move {
                    manager.install_definition(definition, Some(flag)).await
                },
                move |id, phase, error| emit_status(&app, id, phase, error),
            )
            .await
    }
}

/// Generated frontend installation identities from the production recipes.
pub(crate) fn contract_fixture() -> serde_json::Value {
    let mut installations =
        std::collections::BTreeMap::<&str, std::collections::BTreeMap<&str, String>>::new();
    for definition in install_definitions() {
        installations
            .entry(definition.provider_id())
            .or_default()
            .insert(definition.id(), definition.artifact_id());
    }
    serde_json::json!({"installations": installations})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selection_fixture() -> (Installation, String) {
        let key = uuid::Uuid::new_v4().to_string();
        let definition = install_definition("kokoro", "kokoro-82m-v1.0").unwrap();
        let job = artifact_download::begin_download_job("tts-selection-commit-test", &key).unwrap();
        (Installation { definition, job }, key)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn selection_commit_is_sealed_after_warm_drain_before_complete_status() {
        use std::sync::{Arc, Mutex};
        let (installation, key) = selection_fixture();
        let events = Arc::new(Mutex::new(Vec::<String>::new()));
        let selected = events.clone();
        let publisher = events.clone();
        installation
            .execute_with_commit(
                |_, _| async { Ok(()) },
                move |()| {
                    assert!(!artifact_download::cancel_download_job(
                        "tts-selection-commit-test",
                        &key
                    ));
                    selected.lock().unwrap().push("selected".into());
                    Ok(())
                },
                move |_, phase, _| publisher.lock().unwrap().push(phase.into()),
            )
            .await
            .unwrap();
        assert_eq!(
            *events.lock().unwrap(),
            ["preparing", "selected", "complete"]
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn failed_or_cancelled_warm_never_commits_selection() {
        use std::sync::{Arc, Mutex};
        for cancelled in [false, true] {
            let (installation, _) = selection_fixture();
            let events = Arc::new(Mutex::new(Vec::<String>::new()));
            let publisher = events.clone();
            let result = installation
                .execute_with_commit(
                    move |_, flag| async move {
                        if cancelled {
                            flag.store(true, std::sync::atomic::Ordering::Release);
                            Ok(())
                        } else {
                            Err("controlled warm failure".into())
                        }
                    },
                    |()| -> Result<(), String> { panic!("failed/cancelled selection committed") },
                    move |_, phase, _| publisher.lock().unwrap().push(phase.into()),
                )
                .await;
            assert!(result.is_err());
            assert_eq!(
                *events.lock().unwrap(),
                ["preparing", if cancelled { "cancelled" } else { "failed" }]
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn abandoned_selection_keeps_admission_until_warm_drains_without_committing() {
        use std::sync::{atomic::Ordering, Arc, Mutex};
        let (installation, _) = selection_fixture();
        let flag = installation.job.flag();
        let events = Arc::new(Mutex::new(Vec::<String>::new()));
        let publisher = events.clone();
        let (started, start) = tokio::sync::oneshot::channel();
        let (release, drain) = tokio::sync::oneshot::channel();
        let waiter = tokio::spawn(installation.execute_with_commit(
            move |_, _| async move {
                started.send(()).unwrap();
                drain.await.unwrap();
                Ok(())
            },
            |()| -> Result<(), String> { panic!("abandoned selection committed") },
            move |_, phase, _| publisher.lock().unwrap().push(phase.into()),
        ));
        start.await.unwrap();
        waiter.abort();
        let _ = waiter.await;
        assert!(flag.load(Ordering::Acquire));
        assert!(artifact_download::job_has_live_workers(&flag));
        assert_eq!(*events.lock().unwrap(), ["preparing"]);
        let (independent, _) = selection_fixture();
        independent
            .execute_with_commit(|_, _| async { Ok(()) }, Ok, |_, _, _| {})
            .await
            .unwrap();
        release.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while artifact_download::job_has_live_workers(&flag) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(*events.lock().unwrap(), ["preparing", "cancelled"]);
    }

    #[test]
    fn every_production_recipe_is_unique_and_uses_its_native_provider() {
        let mut ids = std::collections::HashSet::new();
        for definition in install_definitions() {
            assert!(
                ids.insert(definition.artifact_id()),
                "Duplicate {}",
                definition.id()
            );
            let resolved = install_definition(definition.provider_id(), definition.id()).unwrap();
            assert_eq!(resolved.provider_id(), definition.provider_id());
            assert!(super::super::catalog::is_known_tts_provider_id(
                resolved.provider_id()
            ));
        }
        assert!(ids.len() > 40);
    }

    #[test]
    fn identical_model_names_resolve_their_own_provider_recipe_and_independent_job() {
        let managed = install_definition("chatterbox", "chatterbox").unwrap();
        let mlx = install_definition("mlx_chatterbox", "chatterbox").unwrap();
        assert!(matches!(managed, InstallDefinition::Managed(_)));
        assert!(matches!(mlx, InstallDefinition::Mlx(_)));
        assert_ne!(managed.artifact_id(), mlx.artifact_id());
        assert!(install_definition("kokoro", "chatterbox").is_err());
        let managed = Installation::begin("chatterbox", "chatterbox").unwrap();
        let mlx = Installation::begin("mlx_chatterbox", "chatterbox").unwrap();
        assert!(artifact_download::cancel_download_job(
            "tts",
            "chatterbox:chatterbox"
        ));
        assert!(completion(&managed.job, Ok(())).result.is_err());
        assert!(completion(&mlx.job, Ok(())).result.is_ok());
    }

    #[test]
    fn names_repositories_retired_ids_builtins_and_paths_never_grant_installation_or_removal() {
        for id in [
            "",
            "OpenVoice",
            "OPENVOICE",
            " openvoice ",
            "unknown/model",
            "ResembleAI/chatterbox",
            "mlx-community/Kokoro-82M-bf16",
            "my-qwen-voice-xtts-parler",
            "qwen3-0.6b-customvoice",
            "system-default",
            "local-sidecar-default",
            "../openvoice",
            "/tmp/model",
            ".",
        ] {
            assert!(
                install_definition("openvoice", id).is_err(),
                "Accepted {id}"
            );
            assert!(
                Installation::begin("openvoice", id).is_err(),
                "Admitted {id}"
            );
        }
    }

    #[test]
    fn all_entry_points_conflict_on_the_same_recipe_without_serializing_other_models() {
        // A model reserved by IPC cannot be installed/removed by selection or
        // HTTP. Another model retains independent admission.
        let model = Installation::begin("sherpa_pack", "tts-sherpa-zh-cn-melo").unwrap();
        assert!(Installation::begin("sherpa_pack", "tts-sherpa-zh-cn-melo").is_err());
        assert!(
            artifact_download::begin_mutation_job("tts", "sherpa_pack:tts-sherpa-zh-cn-melo")
                .is_err()
        );
        let other = Installation::begin("sherpa_pack", "tts-sherpa-en-gb-alan-medium").unwrap();
        assert!(artifact_download::cancel_download_job(
            "tts",
            "sherpa_pack:tts-sherpa-zh-cn-melo"
        ));
        assert!(completion(&model.job, Ok(())).result.is_err());
        assert!(!artifact_download::cancel_download_job(
            "tts",
            "sherpa_pack:tts-sherpa-zh-cn-melo"
        ));
        assert!(completion(&other.job, Ok(())).result.is_ok());
        drop(model);
        let deletion =
            artifact_download::begin_mutation_job("tts", "sherpa_pack:tts-sherpa-zh-cn-melo")
                .unwrap();
        assert!(Installation::begin("sherpa_pack", "tts-sherpa-zh-cn-melo").is_err());
        drop(deletion);
    }

    #[test]
    fn inner_completion_is_not_a_terminal_install_outcome() {
        let progress = artifact_download::progress(
            "tts",
            "canonical",
            "complete",
            None,
            None,
            None,
            1,
            1,
            None,
        );
        let progress = preparation_progress(progress);
        assert_eq!(progress.phase, "finalizing");
        assert_eq!(progress.artifact_id, "canonical");
        assert_eq!(progress.percentage, 100.0);
        let progress = artifact_download::progress(
            "tts",
            "canonical",
            "failed",
            None,
            None,
            None,
            0,
            0,
            Some("Mirror unavailable"),
        );
        let progress = preparation_progress(progress);
        assert_eq!(progress.phase, "preparing");
        assert!(progress.error.is_none());
    }

    #[test]
    fn generated_installation_contract_matches_production_recipes() {
        let expected = format!(
            "{}\n",
            serde_json::to_string_pretty(&contract_fixture()).unwrap()
        );
        assert_eq!(
            expected,
            include_str!("../../../src/lib/ttsInstallations.generated.json")
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn abandoned_waiter_cancels_but_keeps_admission_and_status_until_actual_drain() {
        use std::sync::{atomic::Ordering, Arc, Mutex};
        let installation =
            Installation::begin("sherpa_pack", "tts-sherpa-en-us-amy-medium").unwrap();
        let flag = installation.job.flag();
        let events = Arc::new(Mutex::new(Vec::<String>::new()));
        let publisher = events.clone();
        let (started, start) = tokio::sync::oneshot::channel();
        let (release, drain) = tokio::sync::oneshot::channel();
        let waiter = tokio::spawn(installation.execute(
            move |_, _| async move {
                started.send(()).unwrap();
                drain.await.unwrap();
                Ok(())
            },
            move |_, phase, _| publisher.lock().unwrap().push(phase.into()),
        ));
        start.await.unwrap();
        waiter.abort();
        let _ = waiter.await;
        assert!(flag.load(Ordering::Acquire));
        assert!(Installation::begin("sherpa_pack", "tts-sherpa-en-us-amy-medium").is_err());
        assert_eq!(*events.lock().unwrap(), vec!["preparing"]);
        release.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while artifact_download::job_has_live_workers(&flag) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(*events.lock().unwrap(), vec!["preparing", "cancelled"]);
        assert!(Installation::begin("sherpa_pack", "tts-sherpa-en-us-amy-medium").is_ok());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn preparation_panic_waits_for_retained_native_worker_before_terminal_failure() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc, Mutex,
        };
        let installation =
            Installation::begin("sherpa_pack", "tts-sherpa-es-es-davefx-medium").unwrap();
        let flag = installation.job.flag();
        let events = Arc::new(Mutex::new(Vec::<String>::new()));
        let publisher = events.clone();
        let released = Arc::new(AtomicBool::new(false));
        let release = released.clone();
        let (started, start) = tokio::sync::oneshot::channel();
        let waiter = tokio::spawn(installation.execute(
            move |_, flag| async move {
                let (native_started, native_start) = tokio::sync::oneshot::channel();
                let _native = artifact_download::spawn_preparation(Some(flag), move || {
                    native_started.send(()).unwrap();
                    while !released.load(Ordering::Acquire) {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                });
                native_start.await.unwrap();
                started.send(()).unwrap();
                panic!("synthetic preparation failure");
                #[allow(unreachable_code)]
                Ok(())
            },
            move |_, phase, _| publisher.lock().unwrap().push(phase.into()),
        ));
        start.await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !flag.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(Installation::begin("sherpa_pack", "tts-sherpa-es-es-davefx-medium").is_err());
        assert_eq!(*events.lock().unwrap(), vec!["preparing"]);
        release.store(true, Ordering::Release);
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(2), waiter)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
        assert_eq!(*events.lock().unwrap(), vec!["preparing", "failed"]);
        assert!(Installation::begin("sherpa_pack", "tts-sherpa-es-es-davefx-medium").is_ok());
    }

    #[test]
    fn preparation_admission_concurrent_load_timing_diagnostic() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        use std::time::Instant;
        fn samples() -> (u128, u128) {
            let mut elapsed = Vec::with_capacity(1000);
            for _ in 0..1000 {
                let start = Instant::now();
                let request = Installation::begin("vibevoice", "vibevoice-realtime-0-5b").unwrap();
                assert!(completion(&request.job, Ok(())).result.is_ok());
                drop(request);
                elapsed.push(start.elapsed().as_nanos());
            }
            elapsed.sort_unstable();
            (elapsed[500], elapsed[950])
        }
        let idle = samples();
        let stop = Arc::new(AtomicBool::new(false));
        let other_stop = stop.clone();
        let concurrent = std::thread::spawn(move || {
            while !other_stop.load(Ordering::Acquire) {
                let request =
                    Installation::begin("lfm_audio_gguf", "lfm2-5-audio-1-5b-q4-0").unwrap();
                assert!(completion(&request.job, Ok(())).result.is_ok());
                drop(request);
            }
        });
        let loaded = samples();
        stop.store(true, Ordering::Release);
        concurrent.join().unwrap();
        println!("tts_install_control_admission_1000_samples_ns idle_p50={} idle_p95={} concurrent_independent_job_p50={} concurrent_independent_job_p95={}; preparation control only, no model IO/inference", idle.0, idle.1, loaded.0, loaded.1);
    }
}
