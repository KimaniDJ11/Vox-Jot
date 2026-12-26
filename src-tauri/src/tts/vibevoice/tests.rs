use super::*;

#[test]
fn canonical_vibevoice_recipe_has_one_managed_owner_and_complete_unique_inputs() {
    let profile = resources();
    assert_eq!(profile.schema_version, 1);
    assert_eq!(profile.voices.len(), 25);
    assert_eq!(
        profile
            .voices
            .iter()
            .map(|v| v.label.as_str())
            .collect::<std::collections::HashSet<_>>()
            .len(),
        25
    );
    assert!(profile.voices.iter().any(|v| v.id == profile.default_voice));
    let mut paths = std::collections::HashSet::new();
    for path in required_files() {
        crate::artifact_download::hf::validate_relative(path).unwrap();
        assert!(paths.insert(*path));
    }
    assert_eq!(
        paths.len(),
        profile.model_files.len() + profile.tokenizer_files.len() + profile.voices.len()
    );
    for voice in &profile.voices {
        assert!(paths.contains(voice.relative.as_str()));
        assert!(voice.url.contains(&profile.source.revision));
        assert_eq!(voice.git_blob_sha1.len(), 40);
        assert!(voice.git_blob_sha1.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(voice.bytes > 0);
    }
    assert_eq!(profile.source.sha256.len(), 64);
    assert!(profile.source.bytes > 0);
    let definitions = catalog::install_definitions()
        .filter(|d| d.provider_id() == TTS_PROVIDER_VIBEVOICE_ID)
        .collect::<Vec<_>>();
    assert_eq!(definitions.len(), 1);
    assert!(matches!(
        definitions[0],
        catalog::InstallDefinition::Managed(_)
    ));
    assert!(provider_uses_managed_speech_runtime(
        TTS_PROVIDER_VIBEVOICE_ID
    ));
    assert!(!provider_is_mlx_audio(TTS_PROVIDER_VIBEVOICE_ID));
}
#[test]
fn explicit_labs_and_canonical_model_are_required_without_voice_aliases() {
    let mut settings = crate::settings::get_default_settings();
    settings.tts_voice_mut().unwrap().provider_id = TTS_PROVIDER_VIBEVOICE_ID.into();
    settings.tts_voice_mut().unwrap().model_id = TTS_MODEL_VIBEVOICE_DEFAULT_ID.into();
    settings.tts_voice_mut().unwrap().voice_id = Some("en-Carter_man".into());
    assert_eq!(selected_voice_id(&settings), Some("en-Carter_man"));
    settings.tts_voice_mut().unwrap().voice_id = Some("Samantha".into());
    assert_eq!(selected_voice_id(&settings), None);
    settings.tts_voice_mut().unwrap().voice_id = Some("old-provider-voice".into());
    assert_eq!(selected_voice_id(&settings), None);
    settings.experimental_enabled = false;
    assert!(validate_settings(&settings).is_err());
    settings.experimental_enabled = true;
    if !supported() {
        assert!(validate_settings(&settings).is_err());
        return;
    }
    validate_settings(&settings).unwrap();
    assert_eq!(selected_model_id(&settings), TTS_MODEL_VIBEVOICE_DEFAULT_ID);
    for invalid in [
        "",
        "en-Carter_man",
        "microsoft/VibeVoice-Realtime-0.5B",
        "mlx_vibevoice",
    ] {
        settings.tts_voice_mut().unwrap().model_id = invalid.into();
        assert!(validate_settings(&settings).is_err(), "{invalid}");
    }
}
#[test]
fn generated_worker_contract_contains_the_same_resource_and_voice_authority() {
    let contract = super::super::managed::contract();
    assert_eq!(
        contract["resource_profiles"]["vibevoice"],
        serde_json::to_value(resources()).unwrap()
    );
    let models = contract["models"].as_array().unwrap();
    let model = models
        .iter()
        .find(|m| m["provider_id"] == TTS_PROVIDER_VIBEVOICE_ID)
        .unwrap();
    assert_eq!(
        model["layout"]["required_files"],
        serde_json::to_value(required_files()).unwrap()
    );
    assert_eq!(model["default_voice"], resources().default_voice);
    assert_eq!(model["style_controls"].as_array().unwrap().len(), 1);
    assert_eq!(model["style_controls"][0]["id"], "cfg_weight");
    assert_eq!(model["style_controls"][0]["default"], 1.3);
}

#[tokio::test]
async fn installation_plan_pins_both_repositories_and_all_preset_git_objects() {
    use std::io::{Read, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = server.local_addr().unwrap();
    let profile = resources();
    let filesets = [profile.model_files.clone(), profile.tokenizer_files.clone()];
    let worker = std::thread::spawn(move || {
        for names in filesets {
            let (mut stream, _) = server.accept().unwrap();
            let mut buffer = [0u8; 8192];
            let _ = stream.read(&mut buffer).unwrap();
            let body = serde_json::json!({"sha":"a".repeat(40),"siblings":names.into_iter().map(|name| serde_json::json!({"rfilename":name,"blobId":"b".repeat(40),"size":1})).collect::<Vec<_>>()}).to_string();
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
        }
    });
    let source = HfSource::fixture(format!("http://{address}"));
    let plan = files(&source, None).await.unwrap();
    worker.join().unwrap();
    let planned = plan
        .iter()
        .map(|f| f.relative.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(planned, required_files().iter().copied().collect());
    assert!(plan
        .iter()
        .filter(|f| f.relative.starts_with("qwen-tokenizer/"))
        .all(|f| f.source.url.contains("/Qwen/Qwen2.5-0.5B/resolve/")));
    for voice in &profile.voices {
        let file = plan.iter().find(|f| f.relative == voice.relative).unwrap();
        assert_eq!(file.source.url, voice.url);
        assert_eq!(file.source.bytes, voice.bytes);
        assert!(
            matches!(&file.source.digest, PublisherDigest::GitBlobSha1(hash) if hash == &voice.git_blob_sha1)
        );
    }
}

#[cfg(unix)]
#[test]
fn no_individual_checkpoint_tokenizer_or_voice_link_can_escape_its_model_lease() {
    let model = super::super::managed::definition(
        TTS_PROVIDER_VIBEVOICE_ID,
        TTS_MODEL_VIBEVOICE_DEFAULT_ID,
    )
    .unwrap();
    for replaced in ["model.safetensors", "qwen-tokenizer", "voices"] {
        let root = tempfile::tempdir().unwrap();
        for path in required_files() {
            let target = root.path().join(path);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(target, "structural fixture").unwrap();
        }
        assert!(model.prepared_payload(root.path()).is_some());
        let outside = tempfile::tempdir().unwrap();
        let original = root.path().join(replaced);
        let moved = outside.path().join(replaced);
        std::fs::rename(&original, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &original).unwrap();
        assert!(model.prepared_payload(root.path()).is_none());
    }
}
