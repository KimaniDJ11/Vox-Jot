use super::*;
use crate::tts::catalog::{MANAGED_RUNTIME_MODEL_DEFINITIONS, MLX_AUDIO_TTS_MODEL_DEFINITIONS};
use std::collections::HashSet;

fn model(provider: &str, id: &str, instructions: bool) -> RuntimeListenModelCatalogEntry {
    serde_json::from_value(serde_json::json!({
        "provider_id":provider,"id":id,"label":"Supertonic Kokoro Chatterbox XTTS",
        "description":"Labels must never grant support.","source_label":"test",
        "capabilities":{"supports_basic_tts":true,"supports_voice_cloning":false,
            "supports_instruction_prompt":instructions,"supports_inline_tags":false,"supports_streaming":false},
        "readiness":{"status":"ready","runtime_label":"test","issues":[]},"supported_languages":[],"style_controls":[]
    })).unwrap()
}

#[test]
fn generated_control_contract_is_current() {
    let expected = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../test-data/contracts/tts-controls.json"
    ));
    assert_eq!(
        expected,
        crate::generate_tts_control_contract().unwrap(),
        "Regenerate native control evidence with bun run bindings:generate"
    );
}

#[test]
fn every_canonical_policy_has_unique_bounded_controls_and_explicit_prompt_support() {
    for definition in MANAGED_RUNTIME_MODEL_DEFINITIONS.iter() {
        check(
            Controls::managed_runtime_definition_delivery_support(definition),
            definition.supports_instruction_prompt,
        );
    }
    for definition in MLX_AUDIO_TTS_MODEL_DEFINITIONS {
        check(
            Controls::runtime_delivery_support(&model(
                definition.provider_id,
                definition.model_id,
                definition.supports_instruction_prompt,
            )),
            definition.supports_instruction_prompt,
        );
        assert_eq!(
            definition.control_profile.supports_exaggeration(),
            Controls::profile_controls(definition.control_profile)
                .iter()
                .any(|control| control.id == "exaggeration")
        );
    }
    fn check(delivery: TtsDeliverySupport, instructions: bool) {
        let mut ids = HashSet::new();
        for control in &delivery.advanced_controls {
            assert!(
                ids.insert(control.id.as_str()),
                "duplicate control {}",
                control.id
            );
            if control.kind == TtsAdvancedControlKind::Slider {
                let (min, max, step) = (
                    control.min.unwrap(),
                    control.max.unwrap(),
                    control.step.unwrap(),
                );
                assert!(
                    min.is_finite()
                        && max.is_finite()
                        && step.is_finite()
                        && min < max
                        && step > 0.
                );
                let Some(TtsControlDefaultValue::Number(value)) = control.default_value else {
                    panic!("Missing numeric default for {}", control.id);
                };
                assert!(
                    value.is_finite() && value >= min && value <= max,
                    "invalid default for {}",
                    control.id
                );
            }
        }
        assert_eq!(ids.contains("style_instructions"), instructions);
    }
}

#[test]
fn unknown_ids_or_similar_labels_never_inherit_a_known_policy() {
    for provider in [
        "mlx_qwen3tts",
        "mlx_kokoro",
        "chatterbox",
        "supertonic",
        "local_sidecar_api",
    ] {
        let candidate = model(provider, "foreign-alias", false);
        assert!(Controls::runtime_delivery_support(&candidate)
            .advanced_controls
            .is_empty());
    }
    let mismatch = model(
        "foreign-provider",
        MLX_AUDIO_TTS_MODEL_DEFINITIONS[0].model_id,
        false,
    );
    assert!(Controls::runtime_delivery_support(&mismatch)
        .advanced_controls
        .is_empty());
}

#[test]
fn explicit_runtime_controls_and_prompt_metadata_are_not_replaced_by_label_guesses() {
    let mut candidate = model("external-runtime", "opaque-model", true);
    candidate.style_controls = serde_json::from_value(serde_json::json!([
        {"id":"custom_amount","label":"Custom amount","kind":"slider","group":"guidance",
            "min":0.,"max":2.,"step":0.1,"default":1.},
        {"id":"style_instructions","label":"Runtime instructions","kind":"text"}
    ]))
    .unwrap();
    let controls = Controls::runtime_delivery_support(&candidate).advanced_controls;
    assert_eq!(
        controls.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
        ["custom_amount", "style_instructions"]
    );
    assert_eq!(controls[1].label, "Runtime instructions");
    assert_eq!(controls[0].group, TtsControlGroup::Guidance);
}

#[test]
fn built_in_system_sherpa_and_api_controls_remain_accessible() {
    for provider in [TTS_PROVIDER_SYSTEM_BUILTIN_ID, TTS_PROVIDER_SHERPA_PACK_ID] {
        let controls = Controls::builtin_delivery_support(provider).advanced_controls;
        assert_eq!(
            controls.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["tempo_rate"]
        );
    }
    assert_eq!(
        Controls::builtin_delivery_support(TTS_PROVIDER_LOCAL_SIDECAR_API_ID)
            .advanced_controls
            .iter()
            .map(|c| c.id.as_str())
            .collect::<Vec<_>>(),
        ["tempo_rate", "style_instructions"]
    );
    assert!(Controls::builtin_delivery_support("foreign")
        .advanced_controls
        .is_empty());
}

#[test]
fn mlx_flat_exaggeration_controls_the_actual_request_and_stale_override_cannot_replace_it() {
    let options = contract_fixture()["mlx_example"].clone();
    assert!((options["exaggeration"].as_f64().unwrap() - 1.15).abs() < 0.00001);
    assert_eq!(options["top_k"], 30);
    assert!((options["top_p"].as_f64().unwrap() - 0.9).abs() < 0.00001);
    assert_eq!(options["instruct"], "Calm");
    assert!(options.get("advanced_overrides").is_none());
    let tuning = serde_json::from_value(serde_json::json!({"exaggeration":1.15})).unwrap();
    let unsupported = crate::tts::runtime::mlx_audio_generation_options(
        "test", "en", false, false, None, &tuning, None,
    );
    assert!(unsupported.get("exaggeration").is_none());
}

#[test]
fn decimal_metadata_retains_keyboard_range_alignment() {
    let model = MANAGED_RUNTIME_MODEL_DEFINITIONS
        .iter()
        .find(|entry| entry.model_id == "chatterbox-turbo")
        .unwrap();
    let value =
        serde_json::to_value(Controls::managed_runtime_definition_delivery_support(model)).unwrap();
    let control = &value["advanced_controls"][0];
    assert_eq!(control["min"], serde_json::json!(0.1));
    assert_eq!(control["step"], serde_json::json!(0.05));
    assert_eq!(control["default_value"]["value"], serde_json::json!(0.8));
}

#[test]
fn every_declared_mlx_control_changes_its_real_native_wire_argument() {
    for definition in MLX_AUDIO_TTS_MODEL_DEFINITIONS {
        let delivery = Controls::runtime_delivery_support(&model(
            definition.provider_id,
            definition.model_id,
            definition.supports_instruction_prompt,
        ));
        for control in delivery.advanced_controls {
            let mut input = serde_json::json!({});
            let expected;
            if control.kind == TtsAdvancedControlKind::Text {
                input["style_instructions"] = serde_json::json!("Calm");
                expected = serde_json::json!("Calm");
            } else {
                let Some(TtsControlDefaultValue::Number(default)) = control.default_value else {
                    panic!("Numeric metadata required");
                };
                let step = control.step.unwrap();
                let value = if default + step <= control.max.unwrap() {
                    default + step
                } else {
                    default - step
                };
                if matches!(
                    control.id.as_str(),
                    "tempo_rate" | "randomness" | "repetition_penalty" | "exaggeration"
                ) {
                    input[&control.id] = serde_json::json!(value);
                } else {
                    input["advanced_overrides"] =
                        serde_json::json!({&control.id:{"kind":"number","value":value}});
                }
                expected = serde_json::json!(value);
            }
            let tuning = serde_json::from_value(input).unwrap();
            let actual = crate::tts::runtime::mlx_audio_generation_options(
                "synthetic",
                "en",
                definition.supports_instruction_prompt,
                definition.control_profile.supports_exaggeration(),
                None,
                &tuning,
                None,
            );
            let argument = match control.id.as_str() {
                "tempo_rate" => "speed",
                "randomness" => "temperature",
                "style_instructions" => "instruct",
                other => other,
            };
            if let Some(value) = expected.as_f64() {
                assert!(
                    (actual[argument].as_f64().unwrap() - value).abs() < 0.00001,
                    "{} {}",
                    definition.model_id,
                    argument
                );
            } else {
                assert_eq!(
                    actual[argument], expected,
                    "{} {}",
                    definition.model_id, argument
                );
            }
        }
    }
}
