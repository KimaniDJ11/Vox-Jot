use super::*;
use crate::settings::get_default_settings;
use std::sync::{Arc, Barrier, Mutex};

fn selection() -> TtsCatalogVoiceSelection {
    TtsCatalogVoiceSelection {
        provider_id: TTS_PROVIDER_SYSTEM_BUILTIN_ID.into(),
        model_id: TTS_MODEL_SYSTEM_DEFAULT_ID.into(),
        voice_id: Some("os-voice".into()),
        model_label_snapshot: Some("System Voices".into()),
        voice_label_snapshot: Some("Ava".into()),
        locale_snapshot: Some("en-US".into()),
    }
}
fn save(settings: &mut AppSettings, input: TtsCatalogVoiceSelection) -> TtsVoicePreset {
    PreparedCatalogVoice::new(input).unwrap().commit(settings)
}

#[test]
fn canonical_catalog_pairs_are_required_before_mutation() {
    for (provider, model) in [
        ("unknown", "system-default"),
        (TTS_PROVIDER_SYSTEM_BUILTIN_ID, "not-system"),
        ("mlx_kokoro", TTS_MODEL_SYSTEM_DEFAULT_ID),
        ("", ""),
    ] {
        let input = TtsCatalogVoiceSelection {
            provider_id: provider.into(),
            model_id: model.into(),
            ..selection()
        };
        assert!(
            PreparedCatalogVoice::new(input).is_err(),
            "{provider}/{model}"
        );
    }
    for definition in super::super::catalog::install_definitions() {
        assert!(PreparedCatalogVoice::new(TtsCatalogVoiceSelection {
            provider_id: definition.provider_id().into(),
            model_id: definition.id().into(),
            voice_id: None,
            ..selection()
        })
        .is_ok());
    }
}

#[test]
fn concurrent_catalog_choices_commit_one_preset_without_activating_it() {
    let settings = Arc::new(Mutex::new(get_default_settings()));
    let barrier = Arc::new(Barrier::new(17));
    let workers: Vec<_> = (0..16)
        .map(|_| {
            let settings = settings.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let prepared = PreparedCatalogVoice::new(selection()).unwrap();
                barrier.wait();
                prepared.commit(&mut settings.lock().unwrap()).id
            })
        })
        .collect();
    barrier.wait();
    let ids: Vec<_> = workers
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .collect();
    assert!(ids.iter().all(|id| id == &ids[0]));
    let settings = settings.lock().unwrap();
    assert_eq!(settings.tts_voice_presets.len(), 1);
    assert!(settings.active_tts_preset_id().is_none());
    assert!(settings.active_tts_preset().is_none());
    assert!(!settings.tts_provider_id().is_empty());
}

#[test]
fn explicit_default_and_every_existing_preset_remain_unchanged() {
    let mut settings = get_default_settings();
    let prior = save(
        &mut settings,
        TtsCatalogVoiceSelection {
            voice_id: Some("prior".into()),
            ..selection()
        },
    );
    settings.set_active_tts_preset_id(Some(prior.id.clone()));
    let before = serde_json::to_value(&settings).unwrap();
    let created = save(&mut settings, selection());
    let after = serde_json::to_value(&settings).unwrap();
    for (key, value) in before.as_object().unwrap() {
        if key != "tts_voice_presets" {
            assert_eq!(after[key], *value, "{key}");
        }
    }
    assert_eq!(
        after["tts_voice_presets"][0],
        before["tts_voice_presets"][0]
    );
    assert_ne!(prior.id, created.id);
    assert_eq!(settings.active_tts_preset().unwrap().id, prior.id);
}

#[test]
fn a_tuned_or_cloned_voice_is_not_the_default_catalog_voice() {
    let mut settings = get_default_settings();
    let mut tuned = save(&mut settings, selection());
    tuned.tuning.tempo_rate = 1.7;
    settings.tts_voice_presets[0] = tuned.clone();
    let plain = save(&mut settings, selection());
    assert_ne!(plain.id, tuned.id);
    assert_eq!(plain.tuning.tempo_rate, 1.0);
    assert_eq!(settings.tts_voice_presets[0].tuning.tempo_rate, 1.7);
    settings.tts_voice_presets[1].voice_profile_id = Some("clone-profile".into());
    let next_plain = save(&mut settings, selection());
    assert_ne!(next_plain.id, plain.id);
    assert_eq!(settings.tts_voice_presets.len(), 3);
}

#[test]
fn reuse_preserves_saved_labels_and_metadata_instead_of_overwriting_them() {
    let mut settings = get_default_settings();
    let preset = save(&mut settings, selection());
    settings.tts_voice_presets[0].label = "My narrator".into();
    settings.tts_voice_presets[0].locale_snapshot = Some("my-snapshot".into());
    let reused = save(
        &mut settings,
        TtsCatalogVoiceSelection {
            voice_label_snapshot: Some("New display label".into()),
            ..selection()
        },
    );
    assert_eq!(reused.id, preset.id);
    assert_eq!(reused.label, "My narrator");
    assert_eq!(reused.locale_snapshot.as_deref(), Some("my-snapshot"));
    assert_eq!(settings.tts_voice_presets.len(), 1);
}

#[test]
fn stock_model_defaults_and_display_snapshots_are_native_values_not_label_heuristics() {
    let mut settings = get_default_settings();
    let input = TtsCatalogVoiceSelection {
        provider_id: format!(" {TTS_PROVIDER_SYSTEM_BUILTIN_ID} "),
        model_id: format!(" {TTS_MODEL_SYSTEM_DEFAULT_ID} "),
        voice_id: Some(" os-voice ".into()),
        model_label_snapshot: Some("Unrelated display label".into()),
        voice_label_snapshot: Some(" Ava ".into()),
        locale_snapshot: Some(" en-US ".into()),
    };
    let preset = save(&mut settings, input);
    assert_eq!(preset.label, "Ava");
    assert_eq!(preset.voice_id.as_deref(), Some("os-voice"));
    assert_eq!(preset.locale_snapshot.as_deref(), Some("en-US"));
    assert!(preset.voice_profile_id.is_none());
    let mut expected = TtsVoiceTuningSettings::default();
    sanitize_tuning(
        &mut expected,
        TTS_PROVIDER_SYSTEM_BUILTIN_ID,
        TTS_MODEL_SYSTEM_DEFAULT_ID,
    );
    assert_eq!(preset.tuning, expected);
}

#[test]
fn automatic_voice_and_distinct_voice_identities_materialize_independently() {
    let mut settings = get_default_settings();
    let automatic = save(
        &mut settings,
        TtsCatalogVoiceSelection {
            voice_id: None,
            voice_label_snapshot: None,
            ..selection()
        },
    );
    assert_eq!(automatic.label, "System Voices");
    let explicit = save(&mut settings, selection());
    assert_ne!(automatic.id, explicit.id);
    assert_eq!(save(&mut settings, selection()).id, explicit.id);
}

#[test]
fn authored_preset_input_keeps_its_existing_normalization_and_new_identity() {
    let input = TtsVoicePresetInput {
        label: Some(" Custom ".into()),
        provider_id: "system_builtin".into(),
        model_id: "system-default".into(),
        voice_id: Some(" voice ".into()),
        voice_profile_id: Some(" ".into()),
        voice_label_snapshot: None,
        locale_snapshot: None,
        tuning: TtsVoiceTuningSettings {
            tempo_rate: 3.0,
            ..Default::default()
        },
    };
    let first = preset_from_input(input.clone(), None).unwrap();
    let next = preset_from_input(input, None).unwrap();
    assert_ne!(first.id, next.id);
    assert_eq!(first.label, "Custom");
    assert_eq!(first.tuning.tempo_rate, 2.0);
    assert!(first.voice_profile_id.is_none());
}

#[test]
#[ignore = "opt-in metadata timing under background settings serialization; no installed app, device, model or persistence timing"]
fn catalog_materialization_metadata_timing() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;
    let mut library = get_default_settings();
    for index in 0..1024 {
        save(
            &mut library,
            TtsCatalogVoiceSelection {
                voice_id: Some(format!("voice-{index}")),
                ..selection()
            },
        );
    }
    library.set_active_tts_preset_id(Some(library.tts_voice_presets[0].id.clone()));
    let chosen = TtsCatalogVoiceSelection {
        voice_id: Some("voice-1023".into()),
        ..selection()
    };
    let expected = library.tts_voice_presets[1023].id.clone();
    let mut measure = |label| {
        let mut samples = Vec::new();
        for _ in 0..2000 {
            let start = Instant::now();
            let preset = PreparedCatalogVoice::new(chosen.clone())
                .unwrap()
                .commit(&mut library);
            samples.push(start.elapsed().as_nanos());
            assert_eq!(preset.id, expected);
        }
        samples.sort_unstable();
        println!(
            "catalog_materialization {label}: keys=1024 n=2000 p50={}ns p95={}ns max={}ns",
            samples[1000], samples[1900], samples[1999]
        );
    };
    measure("idle");
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = stop.clone();
    let background = get_default_settings();
    let worker = std::thread::spawn(move || {
        while !worker_stop.load(Ordering::Acquire) {
            std::hint::black_box(serde_json::to_value(&background).unwrap());
        }
    });
    measure("concurrent_settings_serialization");
    stop.store(true, Ordering::Release);
    worker.join().unwrap();
    assert_eq!(library.tts_voice_presets.len(), 1024);
    assert_eq!(
        library.active_tts_preset().unwrap().id,
        library.tts_voice_presets[0].id
    );
}
