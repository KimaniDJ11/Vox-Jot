//! Bounded transcription execution owners, keyed by the actual adapter resource.
//! Native file engines are independent; every view of a singleton service uses
//! the same admission. MLX foreground/file models have independent warm owners.
//! Routing is cached once, outside recording/inference.

use crate::inference_admission::{DictationReservation, InferenceAdmission};
use crate::managers::model::EngineType;
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicUsize, Ordering::SeqCst},
    Arc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lane {
    Foreground,
    Background,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cancellation::Cancellation;
    use crate::inference_admission::Priority;

    struct Owner {
        gate: Arc<InferenceAdmission>,
    }
    impl ExecutionOwner for Owner {
        fn admission(&self) -> &Arc<InferenceAdmission> {
            &self.gate
        }
    }
    fn make_resources() -> TranscriptionResources<Owner> {
        let routes = [
            ("whisper", EngineType::Whisper),
            ("parakeet", EngineType::Parakeet),
            ("moonshine", EngineType::Moonshine),
            ("streaming", EngineType::MoonshineStreaming),
            ("sense", EngineType::SenseVoice),
            ("giga", EngineType::GigaAM),
            ("mlx", EngineType::MlxAudioStt),
            ("gemma", EngineType::GemmaAudioStt),
            ("higgs", EngineType::HiggsAudioStt),
            ("apple", EngineType::AppleSpeech),
            ("apple-stream", EngineType::AppleSpeechStreaming),
        ]
        .into_iter()
        .map(|(id, engine)| (id.into(), engine))
        .collect();
        TranscriptionResources::new(routes, Arc::new(AtomicUsize::new(0)), |_, gate| {
            Ok(Owner { gate })
        })
        .unwrap()
    }

    #[test]
    fn every_native_kind_is_independent_and_singleton_views_share_the_exact_owner() {
        let resources = make_resources();
        for model in [
            "whisper",
            "parakeet",
            "moonshine",
            "streaming",
            "sense",
            "giga",
            "new-custom-model",
        ] {
            assert_eq!(
                resources.key(model, Lane::Foreground),
                ResourceKey::NativeForeground
            );
            assert_eq!(
                resources.key(model, Lane::Background),
                ResourceKey::NativeBackground
            );
            assert!(!Arc::ptr_eq(
                resources.for_model(model, Lane::Foreground),
                resources.for_model(model, Lane::Background)
            ));
        }
        for model in ["gemma", "higgs", "apple", "apple-stream"] {
            assert!(Arc::ptr_eq(
                resources.for_model(model, Lane::Foreground),
                resources.for_model(model, Lane::Background)
            ));
        }
        assert!(Arc::ptr_eq(
            resources.for_model("apple", Lane::Foreground),
            resources.for_model("apple-stream", Lane::Background)
        ));
        assert!(!Arc::ptr_eq(
            resources.for_model("mlx", Lane::Foreground),
            resources.for_model("mlx", Lane::Background)
        ));
        assert!(Arc::ptr_eq(
            &resources.for_model("mlx", Lane::Foreground).gate,
            &resources.for_model("mlx", Lane::Background).gate
        ));
        assert_eq!(resources.all().len(), 7);
    }

    #[test]
    fn busy_singleton_does_not_block_unrelated_services_or_native_file_work() {
        let resources = make_resources();
        let token = Cancellation::default();
        let mlx = resources.for_model("mlx", Lane::Background);
        let active = mlx.gate.acquire(Priority::Background, &token).unwrap();
        let recording = resources.reserve("mlx");
        assert!(mlx.gate.try_background().is_none());
        for model in ["gemma", "higgs", "apple", "whisper"] {
            assert!(resources
                .for_model(model, Lane::Background)
                .gate
                .try_background()
                .is_some());
        }
        drop(active);
        assert!(mlx.gate.try_background().is_none());
        drop(recording);
        assert!(mlx.gate.try_background().is_some());
    }

    #[test]
    fn write_rule_retargets_recording_priority_and_cancel_releases_only_that_resource() {
        let resources = make_resources();
        let recording = resources.reserve("whisper");
        assert!(resources
            .owner(ResourceKey::NativeForeground)
            .gate
            .try_background()
            .is_none());
        assert!(resources.retarget(&recording, "mlx"));
        assert!(resources
            .owner(ResourceKey::NativeForeground)
            .gate
            .try_background()
            .is_some());
        assert!(resources
            .for_model("mlx", Lane::Background)
            .gate
            .try_background()
            .is_none());
        assert!(resources
            .for_model("gemma", Lane::Background)
            .gate
            .try_background()
            .is_some());
        recording.release();
        assert!(!resources.retarget(&recording, "gemma"));
        assert!(resources
            .for_model("mlx", Lane::Background)
            .gate
            .try_background()
            .is_some());
        let foreign = make_resources();
        let recording = foreign.reserve("mlx");
        assert!(!resources.retarget(&recording, "gemma"));
    }

    #[test]
    fn foreground_projection_tracks_intent_without_replacing_background_owners() {
        let resources = make_resources();
        let before = resources.for_model("mlx", Lane::Background).clone();
        assert_eq!(
            resources.select_foreground("mlx"),
            (ResourceKey::MlxAudio, ResourceKey::NativeForeground)
        );
        assert!(!Arc::ptr_eq(&before, resources.foreground_owner()));
        assert!(Arc::ptr_eq(
            &before.gate,
            &resources.foreground_owner().gate
        ));
        assert_eq!(
            resources.select_foreground("gemma"),
            (ResourceKey::GemmaAudio, ResourceKey::MlxAudio)
        );
        assert!(Arc::ptr_eq(
            &before,
            resources.for_model("mlx", Lane::Background)
        ));
        for owner in resources.all() {
            owner.gate.close();
        }
        for owner in resources.all() {
            assert!(owner.gate.try_background().is_none());
        }
    }

    #[test]
    fn reports_cached_rule_routing_timing_with_concurrent_resource_load() {
        use std::sync::Barrier;
        use std::time::{Duration, Instant};
        const SAMPLES: usize = 5_000;
        fn measure(resources: &TranscriptionResources<Owner>) -> Vec<u64> {
            let token = Cancellation::default();
            (0..SAMPLES)
                .map(|_| {
                    let started = Instant::now();
                    resources.select_foreground("whisper");
                    let recording = resources.reserve("whisper");
                    assert!(resources.retarget(&recording, "mlx"));
                    resources.select_foreground("mlx");
                    let lease = resources
                        .for_model("mlx", Lane::Foreground)
                        .gate
                        .acquire_for_inference(
                            Priority::Dictation,
                            &token,
                            Duration::from_secs(120),
                        )
                        .unwrap();
                    drop(lease);
                    recording.release();
                    started.elapsed().as_nanos() as u64
                })
                .collect()
        }
        fn report(label: &str, mut times: Vec<u64>) {
            times.sort_unstable();
            println!(
                "{label}: cached routing/admission only, debug build, n={}, p50={}ns p95={}ns p99={}ns max={}ns",
                times.len(), times[times.len()/2], times[times.len()*95/100],
                times[times.len()*99/100], times.last().unwrap()
            );
        }
        let resources = Arc::new(make_resources());
        report("Uncontended cached write-rule routing", measure(&resources));
        let barrier = Arc::new(Barrier::new(5));
        let workers: Vec<_> = ["mlx", "mlx", "gemma", "whisper"]
            .into_iter()
            .map(|model| {
                let resources = resources.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let token = Cancellation::default();
                    barrier.wait();
                    for _ in 0..SAMPLES {
                        drop(
                            resources
                                .for_model(model, Lane::Background)
                                .gate
                                .acquire(Priority::Background, &token)
                                .unwrap(),
                        );
                    }
                })
            })
            .collect();
        barrier.wait();
        report("Concurrent cached write-rule routing", measure(&resources));
        for worker in workers {
            worker.join().unwrap();
        }
        for owner in resources.all() {
            assert!(owner.gate.try_background().is_some());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum ResourceKey {
    NativeForeground,
    NativeBackground,
    MlxAudio,
    GemmaAudio,
    HiggsAudio,
    AppleSpeech,
    MlxFile,
}

impl ResourceKey {
    pub(crate) const ALL: [Self; 7] = [
        Self::NativeForeground,
        Self::NativeBackground,
        Self::MlxAudio,
        Self::GemmaAudio,
        Self::HiggsAudio,
        Self::AppleSpeech,
        Self::MlxFile,
    ];

    fn admission_key(self) -> Self {
        if self == Self::MlxFile {
            Self::MlxAudio
        } else {
            self
        }
    }
    pub(crate) fn is_background_owner(self) -> bool {
        matches!(self, Self::NativeBackground | Self::MlxFile)
    }

    fn for_engine(engine: &EngineType, lane: Lane) -> Self {
        match engine {
            EngineType::MlxAudioStt => {
                if lane == Lane::Foreground {
                    Self::MlxAudio
                } else {
                    Self::MlxFile
                }
            }
            EngineType::GemmaAudioStt => Self::GemmaAudio,
            EngineType::HiggsAudioStt => Self::HiggsAudio,
            EngineType::AppleSpeech | EngineType::AppleSpeechStreaming => Self::AppleSpeech,
            EngineType::Whisper
            | EngineType::Parakeet
            | EngineType::Moonshine
            | EngineType::MoonshineStreaming
            | EngineType::SenseVoice
            | EngineType::GigaAM => {
                if lane == Lane::Foreground {
                    Self::NativeForeground
                } else {
                    Self::NativeBackground
                }
            }
        }
    }
}

pub(crate) trait ExecutionOwner {
    fn admission(&self) -> &Arc<InferenceAdmission>;
}

pub(crate) struct TranscriptionResources<O> {
    owners: [Arc<O>; 7],
    routes: HashMap<String, EngineType>,
    // Disposable status projection of the last foreground intent; settings
    // and frozen requests remain the configuration authorities.
    pub(crate) foreground: Arc<AtomicUsize>,
    admissions: Arc<[Arc<InferenceAdmission>]>,
}

impl<O: ExecutionOwner> TranscriptionResources<O> {
    pub(crate) fn new(
        routes: HashMap<String, EngineType>,
        foreground: Arc<AtomicUsize>,
        mut create: impl FnMut(ResourceKey, Arc<InferenceAdmission>) -> anyhow::Result<O>,
    ) -> anyhow::Result<Self> {
        let mut owners = Vec::with_capacity(ResourceKey::ALL.len());
        let mut gates: Vec<Option<Arc<InferenceAdmission>>> =
            (0..ResourceKey::ALL.len()).map(|_| None).collect();
        for key in ResourceKey::ALL {
            let gate = gates[key.admission_key() as usize]
                .get_or_insert_with(|| Arc::new(InferenceAdmission::default()))
                .clone();
            let owner = create(key, gate.clone())?;
            anyhow::ensure!(
                Arc::ptr_eq(owner.admission(), &gate),
                "A transcription owner replaced its assigned admission."
            );
            owners.push(Arc::new(owner));
        }
        let owners: [Arc<O>; 7] = owners.try_into().unwrap_or_else(|_| unreachable!());
        let admissions = owners
            .iter()
            .map(|owner| owner.admission().clone())
            .collect();
        Ok(Self {
            owners,
            routes,
            foreground,
            admissions,
        })
    }

    pub(crate) fn key(&self, model: &str, lane: Lane) -> ResourceKey {
        // Imported/custom models are native Whisper. Unknown IDs still fail at
        // the existing model-validation boundary, without loading anything.
        self.routes
            .get(model.trim())
            .map(|engine| ResourceKey::for_engine(engine, lane))
            .unwrap_or(if lane == Lane::Foreground {
                ResourceKey::NativeForeground
            } else {
                ResourceKey::NativeBackground
            })
    }

    pub(crate) fn owner(&self, key: ResourceKey) -> &Arc<O> {
        &self.owners[key as usize]
    }

    pub(crate) fn for_model(&self, model: &str, lane: Lane) -> &Arc<O> {
        self.owner(self.key(model, lane))
    }

    pub(crate) fn select_foreground(&self, model: &str) -> (ResourceKey, ResourceKey) {
        let key = self.key(model, Lane::Foreground);
        let old = ResourceKey::ALL[self.foreground.swap(key as usize, SeqCst)];
        (key, old)
    }

    #[cfg(any(test, not(feature = "ci-mock-transcription")))]
    pub(crate) fn foreground_owner(&self) -> &Arc<O> {
        &self.owners[self.foreground.load(SeqCst)]
    }

    pub(crate) fn reserve(&self, model: &str) -> DictationReservation {
        DictationReservation::for_resources(
            self.admissions.clone(),
            self.key(model, Lane::Foreground) as usize,
        )
    }

    pub(crate) fn retarget(&self, reservation: &DictationReservation, model: &str) -> bool {
        reservation.retarget(self.owner(self.key(model, Lane::Foreground)).admission())
    }

    pub(crate) fn all(&self) -> &[Arc<O>; 7] {
        &self.owners
    }
}
