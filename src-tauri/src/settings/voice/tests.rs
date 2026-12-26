use super::*;

fn input(voice: &TtsVoicePreset) -> TtsVoicePresetInput {
    TtsVoicePresetInput {
        label: Some(voice.label.clone()),
        provider_id: voice.provider_id.clone(),
        model_id: voice.model_id.clone(),
        voice_id: voice.voice_id.clone(),
        voice_profile_id: voice.voice_profile_id.clone(),
        voice_label_snapshot: voice.voice_label_snapshot.clone(),
        locale_snapshot: voice.locale_snapshot.clone(),
        tuning: voice.tuning.clone(),
    }
}
// Mutation tests need an explicit catalog target. Linux's platform default
// deliberately leaves its automatic installed-pack model unspecified.
fn explicit_voice() -> TtsVoicePreset {
    let mut voice = platform_voice();
    voice.provider_id = TTS_PROVIDER_SYSTEM_BUILTIN_ID.into();
    voice.model_id = TTS_MODEL_SYSTEM_DEFAULT_ID.into();
    voice
}
fn saved(settings: &mut AppSettings, id: &str) -> TtsVoicePreset {
    let mut voice = explicit_voice();
    voice.id = id.into();
    settings.upsert_tts_preset(voice.clone());
    voice
}

#[test]
fn obsolete_flat_fields_neither_override_nor_duplicate_the_canonical_selection() {
    let mut wire = serde_json::to_value(get_default_settings()).unwrap();
    for key in [
        "tts_active_preset_id",
        "selected_tts_provider_id",
        "selected_tts_model_id",
        "selected_tts_voice_id",
        "selected_tts_profile_id",
        "tts_engine_preference",
        "tts_default_voice_id",
        "tts_rate",
    ] {
        wire[key] = serde_json::json!("obsolete");
    }
    let settings: AppSettings = serde_json::from_value(wire).unwrap();
    let saved = serde_json::to_value(&settings).unwrap();
    assert!(saved.get("tts_voice_selection").is_some());
    for key in [
        "tts_active_preset_id",
        "selected_tts_provider_id",
        "selected_tts_model_id",
        "selected_tts_voice_id",
        "selected_tts_profile_id",
        "tts_engine_preference",
        "tts_default_voice_id",
        "tts_rate",
    ] {
        assert!(saved.get(key).is_none(), "{key}");
    }
    assert_eq!(settings.tts_provider_id(), platform_provider());
}

#[test]
fn an_active_preset_is_a_reference_and_its_edit_is_immediately_the_default() {
    let mut settings = get_default_settings();
    saved(&mut settings, "saved");
    settings
        .select_tts_voice(TtsVoiceSelection::Preset {
            preset_id: "saved".into(),
        })
        .unwrap();
    settings.tts_preset_mut("saved").unwrap().tuning.tempo_rate = 1.6;
    assert_eq!(settings.tts_voice().unwrap().tuning.tempo_rate, 1.6);
    assert!(std::ptr::eq(
        settings.tts_voice().unwrap(),
        settings.tts_preset("saved").unwrap()
    ));
    let before = settings.tts_voice_selection.clone();
    assert!(settings
        .select_tts_voice(TtsVoiceSelection::Preset {
            preset_id: "missing".into()
        })
        .is_err());
    assert_eq!(settings.tts_voice_selection, before);
}

#[test]
fn configured_tuning_is_normalized_once_and_survives_restart_without_selecting_a_saved_voice() {
    let mut settings = get_default_settings();
    saved(&mut settings, "reader-only");
    let mut voice = explicit_voice();
    voice.tuning.tempo_rate = 9.0;
    voice.voice_id = Some(" voice ".into());
    settings
        .select_tts_voice(TtsVoiceSelection::configured(voice))
        .unwrap();
    assert_eq!(settings.tts_voice().unwrap().tuning.tempo_rate, 2.0);
    assert_eq!(settings.tts_voice_id(), Some("voice"));
    let mut restored: AppSettings =
        serde_json::from_value(serde_json::to_value(&settings).unwrap()).unwrap();
    restored.normalize_tts_voice_state();
    assert_eq!(restored.tts_voice_selection, settings.tts_voice_selection);
    assert!(restored.active_tts_preset().is_none());
}

#[test]
fn an_async_voice_choice_updates_the_original_selection_only_and_retains_unrelated_changes() {
    for active in [false, true] {
        let mut settings = get_default_settings();
        settings.tts_voice_selection = TtsVoiceSelection::configured(explicit_voice());
        let voice = saved(&mut settings, "saved");
        if active {
            settings.set_active_tts_preset_id(Some(voice.id));
        }
        let expected = settings.tts_voice_snapshot().unwrap();
        let mut next = input(&expected.voice);
        next.voice_id = Some("new-voice".into());
        saved(&mut settings, "reader-added-while-loading");
        settings.tts_volume = 0.4;
        let updated = settings
            .update_default_tts_voice(expected.clone(), next)
            .unwrap();
        if active {
            assert_eq!(updated.selection, expected.selection);
        } else {
            assert!(
                matches!(&updated.selection, TtsVoiceSelection::Configured { voice } if voice.voice_id.as_deref() == Some("new-voice"))
            );
            assert_eq!(updated.voice.provider_id, expected.voice.provider_id);
            assert_eq!(updated.voice.model_id, expected.voice.model_id);
        }
        assert_eq!(settings.tts_voice_id(), Some("new-voice"));
        assert_eq!(settings.tts_volume, 0.4);
        assert!(settings.tts_preset("reader-added-while-loading").is_some());
        assert_eq!(settings.active_tts_preset().is_some(), active);
    }
}

#[test]
fn changed_selection_or_tuning_rejects_a_late_recommendation_without_overwriting() {
    for mutation in [0, 1, 2] {
        let mut settings = get_default_settings();
        saved(&mut settings, "saved");
        let expected = settings.tts_voice_snapshot().unwrap();
        let next = input(&expected.voice);
        match mutation {
            0 => {
                settings.set_active_tts_preset_id(Some("saved".into()));
            }
            1 => settings.tts_voice_mut().unwrap().voice_id = Some("chosen-later".into()),
            _ => settings.tts_voice_mut().unwrap().tuning.tempo_rate = 1.4,
        }
        let before = serde_json::to_value(&settings).unwrap();
        assert!(settings
            .update_default_tts_voice(expected, next)
            .unwrap_err()
            .contains("changed"));
        assert_eq!(serde_json::to_value(&settings).unwrap(), before);
    }
}

#[test]
fn stale_same_preset_edits_and_invalid_configured_input_leave_the_selection_unchanged() {
    let mut settings = get_default_settings();
    let preset = saved(&mut settings, "saved");
    settings.set_active_tts_preset_id(Some(preset.id));
    let expected = settings.tts_voice_snapshot().unwrap();
    settings.tts_preset_mut("saved").unwrap().tuning.tempo_rate = 1.5;
    assert!(settings
        .update_default_tts_voice(expected.clone(), input(&expected.voice))
        .is_err());
    let before = settings.tts_voice_snapshot().unwrap();
    let mut invalid = input(&before.voice);
    invalid.provider_id.clear();
    assert!(settings
        .update_default_tts_voice(before.clone(), invalid)
        .is_err());
    assert_eq!(settings.tts_voice_snapshot().unwrap(), before);
}

#[test]
fn duplicate_library_replacement_is_atomic_and_deleting_the_last_selected_voice_restores_the_platform_choice(
) {
    let mut settings = get_default_settings();
    let voice = saved(&mut settings, "saved");
    settings.set_active_tts_preset_id(Some(voice.id.clone()));
    let before = serde_json::to_value(&settings).unwrap();
    assert!(settings
        .replace_tts_presets(vec![voice.clone(), voice])
        .is_err());
    assert_eq!(serde_json::to_value(&settings).unwrap(), before);
    assert!(settings.delete_tts_preset("saved"));
    assert!(settings.active_tts_preset().is_none());
    assert_eq!(settings.tts_provider_id(), platform_provider());
    assert!(settings.tts_profile_id().is_none());
}

#[test]
fn pruning_a_configured_model_or_profile_does_not_activate_an_unselected_saved_voice() {
    for profile in [true, false] {
        let mut settings = get_default_settings();
        saved(&mut settings, "reader-only");
        let voice = settings.tts_voice_mut().unwrap();
        voice.provider_id = "mlx_chatterbox".into();
        voice.model_id = "chatterbox".into();
        voice.voice_profile_id = Some("removed".into());
        if profile {
            settings.delete_tts_presets_for_profile("removed");
        } else {
            settings.delete_tts_presets_for_model("mlx_chatterbox", "chatterbox");
        }
        assert!(settings.active_tts_preset().is_none());
        assert_eq!(settings.tts_provider_id(), platform_provider());
        assert!(settings.tts_preset("reader-only").is_some());
    }
}

#[test]
fn concurrent_recommendations_cannot_overwrite_each_other_after_one_commit() {
    use std::sync::{Arc, Barrier, Mutex};
    let mut initial = get_default_settings();
    initial.tts_voice_selection = TtsVoiceSelection::configured(explicit_voice());
    let settings = Arc::new(Mutex::new(initial));
    let expected = settings.lock().unwrap().tts_voice_snapshot().unwrap();
    let barrier = Arc::new(Barrier::new(3));
    let threads: Vec<_> = (0..2)
        .map(|n| {
            let settings = settings.clone();
            let expected = expected.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let mut next = input(&expected.voice);
                next.voice_id = Some(format!("voice-{n}"));
                barrier.wait();
                settings
                    .lock()
                    .unwrap()
                    .update_default_tts_voice(expected, next)
                    .is_ok()
            })
        })
        .collect();
    barrier.wait();
    assert_eq!(
        threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(|ok| *ok)
            .count(),
        1
    );
}

#[test]
fn the_derived_index_is_not_persisted_and_cannot_change_the_selected_identity() {
    let mut settings = get_default_settings();
    saved(&mut settings, "selected");
    saved(&mut settings, "other");
    settings.set_active_tts_preset_id(Some("selected".into()));
    assert_eq!(settings.tts_voice_selection_index, Some(1));
    settings.tts_voice_presets.swap(0, 1);
    assert_eq!(settings.tts_voice().unwrap().id, "selected");
    assert_eq!(settings.active_tts_preset().unwrap().id, "selected");
    settings.normalize_tts_voice_state();
    assert_eq!(settings.tts_voice_selection_index, Some(0));
    assert!(serde_json::to_value(&settings)
        .unwrap()
        .get("tts_voice_selection_index")
        .is_none());
    let mut restored: AppSettings =
        serde_json::from_value(serde_json::to_value(settings).unwrap()).unwrap();
    assert!(restored.tts_voice_selection_index.is_none());
    restored.normalize_tts_voice_state();
    assert_eq!(restored.tts_voice_selection_index, Some(0));
    saved(&mut restored, "reader-added");
    assert_eq!(restored.tts_voice_selection_index, Some(1));
    assert_eq!(restored.tts_voice().unwrap().id, "selected");
}

#[test]
#[ignore = "opt-in borrowed canonical voice timing; no IPC, devices, models or installed app"]
fn canonical_voice_borrowed_read_timing() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use std::time::Instant;
    let mut settings = get_default_settings();
    for n in 0..1024 {
        saved(&mut settings, &format!("voice-{n}"));
    }
    settings.set_active_tts_preset_id(Some("voice-0".into()));
    let measure = |label| {
        let mut times = Vec::new();
        for _ in 0..2000 {
            let start = Instant::now();
            std::hint::black_box((
                settings.tts_provider_id(),
                settings.tts_model_id(),
                settings.tts_voice_id(),
                settings.tts_profile_id(),
            ));
            times.push(start.elapsed().as_nanos());
        }
        times.sort_unstable();
        println!(
            "canonical_voice {label}: keys=1024 n=2000 p50={}ns p95={}ns max={}ns",
            times[1000], times[1900], times[1999]
        );
    };
    measure("idle");
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let background = settings.clone();
    let task = std::thread::spawn(move || {
        while !flag.load(Ordering::Acquire) {
            std::hint::black_box(serde_json::to_value(&background).unwrap());
        }
    });
    measure("concurrent_settings_serialization");
    stop.store(true, Ordering::Release);
    task.join().unwrap();
}
