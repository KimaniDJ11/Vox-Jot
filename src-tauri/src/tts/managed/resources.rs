//! Cold graph observations. These identify component anchor devices, not a
//! tensor census, memory budget, or physical GPU identity across processes.
use super::ModelBinding;
use serde::Deserialize;

struct Requirements {
    provider: &'static str,
    evidence: &'static str,
    tts: &'static [&'static str],
    conversion: &'static [&'static str],
    optional: &'static [&'static str],
}

const REQUIREMENTS: &[Requirements] = &[
    Requirements {
        provider: "kokoro",
        evidence: "torch-parameter",
        tts: &["model"],
        conversion: &[],
        optional: &[],
    },
    Requirements {
        provider: "chatterbox",
        evidence: "torch-parameter",
        tts: &["t3", "s3gen", "ve"],
        conversion: &["conversion_s3gen", "conversion_ve"],
        optional: &[],
    },
    Requirements {
        provider: "vibevoice",
        evidence: "torch-parameter",
        tts: &["model"],
        conversion: &[],
        optional: &[],
    },
    Requirements {
        provider: "xtts",
        evidence: "torch-parameter",
        tts: &["tts_model"],
        conversion: &[],
        optional: &["vocoder_model"],
    },
    Requirements {
        provider: "openvoice",
        evidence: "torch-parameter",
        tts: &["converter"],
        conversion: &["converter"],
        optional: &[
            "watermark",
            "melo_EN",
            "melo_ES",
            "melo_FR",
            "melo_ZH",
            "melo_JP",
            "melo_KR",
        ],
    },
    Requirements {
        provider: "supertonic",
        evidence: "onnx-providers",
        tts: &["dp_ort", "text_enc_ort", "vector_est_ort", "vocoder_ort"],
        conversion: &[],
        optional: &[],
    },
];
const MAX_COMPONENTS: usize = 16;

pub(super) fn contract() -> serde_json::Value {
    let providers: serde_json::Map<_, _> = REQUIREMENTS.iter().map(|r| (r.provider.into(), serde_json::json!({
        "evidence": r.evidence, "tts": r.tts, "conversion": r.conversion, "optional": r.optional,
    }))).collect();
    serde_json::json!({"schema_version": 1, "max_components": MAX_COMPONENTS, "providers": providers})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Component {
    component: String,
    backend: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    device_index: Option<u32>,
    evidence: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    schema_version: u32,
    revision: u64,
    components: Vec<Component>,
}

pub(super) fn acknowledge(
    value: &serde_json::Value,
    binding: &ModelBinding,
    revision: u64,
) -> Result<(), String> {
    let invalid =
        || "The Speech worker did not acknowledge this model's loaded resources.".to_string();
    if value["status"] != "ready"
        || value["provider_id"] != binding.provider_id
        || value["model_id"] != binding.model_id
        || value["preparation_revision"] != revision
        || value["model_binding"] != serde_json::to_value(binding).map_err(|_| invalid())?
        || value["worker_id"]
            .as_str()
            .and_then(|id| uuid::Uuid::parse_str(id).ok())
            .is_none_or(|id| id.is_nil())
    {
        return Err(invalid());
    }
    let requirements = REQUIREMENTS
        .iter()
        .find(|r| r.provider == binding.provider_id)
        .ok_or_else(invalid)?;
    let snapshot: Snapshot =
        serde_json::from_value(value["resources"].clone()).map_err(|_| invalid())?;
    if snapshot.schema_version != 1
        || snapshot.revision == 0
        || snapshot.components.is_empty()
        || snapshot.components.len() > MAX_COMPONENTS
    {
        return Err(invalid());
    }
    let mut seen = std::collections::HashSet::new();
    for c in &snapshot.components {
        if !seen.insert(c.component.as_str())
            || !requirements
                .tts
                .iter()
                .chain(requirements.conversion)
                .chain(requirements.optional)
                .any(|name| *name == c.component)
            || c.evidence != requirements.evidence
            || !matches!(
                (c.backend.as_str(), c.device_index),
                ("cpu", None) | ("mps", Some(0)) | ("cuda", Some(_))
            )
            || (c.evidence == "onnx-providers" && c.backend != "cpu")
        {
            return Err(invalid());
        }
    }
    if requirements.tts.iter().any(|name| !seen.contains(name)) {
        return Err(invalid());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(provider: &str) -> (ModelBinding, serde_json::Value) {
        let binding = ModelBinding {
            provider_id: provider.into(),
            model_id: "controlled-model".into(),
            model_path: "/controlled/payload".into(),
            model_root: "/controlled".into(),
            model_generation: "observed:controlled".into(),
        };
        let r = REQUIREMENTS
            .iter()
            .find(|r| r.provider == provider)
            .unwrap();
        let components: Vec<_> = r.tts.iter().map(|name| serde_json::json!({"component": name, "backend": "cpu", "device_index": null, "evidence": r.evidence})).collect();
        let value = serde_json::json!({"status": "ready", "provider_id": provider, "model_id": binding.model_id, "model_binding": binding, "preparation_revision": 9, "worker_id": uuid::Uuid::new_v4().to_string(), "resources": {"schema_version": 1, "revision": 1, "components": components}});
        (binding, value)
    }

    #[test]
    fn every_managed_provider_has_one_generated_resource_contract() {
        for model in crate::tts::catalog::MANAGED_RUNTIME_MODEL_DEFINITIONS.iter() {
            let (binding, value) = fixture(model.provider_id);
            acknowledge(&value, &binding, 9).unwrap();
        }
        assert_eq!(
            contract()["providers"].as_object().unwrap().len(),
            REQUIREMENTS.len()
        );
    }

    #[test]
    fn readiness_requires_exact_owner_binding_revision_and_component_evidence() {
        let (binding, good) = fixture("kokoro");
        for field in [
            "model_binding",
            "worker_id",
            "resources",
            "provider_id",
            "model_id",
            "preparation_revision",
        ] {
            let mut bad = good.clone();
            bad.as_object_mut().unwrap().remove(field);
            assert!(acknowledge(&bad, &binding, 9).is_err(), "{field}");
        }
        for (pointer, replacement) in [
            (
                "/model_binding/model_generation",
                serde_json::json!("stale"),
            ),
            ("/preparation_revision", serde_json::json!(8)),
            (
                "/worker_id",
                serde_json::json!(uuid::Uuid::nil().to_string()),
            ),
            ("/resources/revision", serde_json::json!(0)),
            ("/resources/schema_version", serde_json::json!(2)),
            (
                "/resources/components/0/component",
                serde_json::json!("invented"),
            ),
            (
                "/resources/components/0/evidence",
                serde_json::json!("configured-device"),
            ),
            ("/resources/components/0/backend", serde_json::json!("meta")),
            ("/resources/components/0/device_index", serde_json::json!(0)),
        ] {
            let mut bad = good.clone();
            *bad.pointer_mut(pointer).unwrap() = replacement;
            assert!(acknowledge(&bad, &binding, 9).is_err(), "{pointer}");
        }
        let mut bad = good;
        bad["resources"]["components"][0]
            .as_object_mut()
            .unwrap()
            .remove("device_index");
        assert!(acknowledge(&bad, &binding, 9).is_err());
        bad["resources"]["components"] = serde_json::json!([]);
        assert!(acknowledge(&bad, &binding, 9).is_err());
    }

    #[test]
    fn device_indices_and_multi_component_graphs_are_observed_not_inferred() {
        let (binding, mut value) = fixture("chatterbox");
        value["resources"]["components"][0]["backend"] = "cuda".into();
        value["resources"]["components"][0]["device_index"] = 2.into();
        value["resources"]["components"][1]["backend"] = "mps".into();
        value["resources"]["components"][1]["device_index"] = 0.into();
        acknowledge(&value, &binding, 9).unwrap();
        value["resources"]["components"]
            .as_array_mut()
            .unwrap()
            .pop();
        assert!(acknowledge(&value, &binding, 9).is_err());
        let (binding, mut value) = fixture("supertonic");
        value["resources"]["components"][0]["backend"] = "cuda".into();
        value["resources"]["components"][0]["device_index"] = 0.into();
        assert!(acknowledge(&value, &binding, 9).is_err());
    }
}
