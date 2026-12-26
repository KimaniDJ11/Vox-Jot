use super::*;
#[test]
fn four_upstream_voice_prompts_and_normalization_are_preserved() {
    for (id, expected) in [
        (None, "Perform TTS. Use the US female voice."),
        (Some("US-male"), "Perform TTS. Use the US male voice."),
        (
            Some("British female"),
            "Perform TTS. Use the UK female voice.",
        ),
        (Some("uk_male"), "Perform TTS. Use the UK male voice."),
    ] {
        assert_eq!(LfmAudioVoice::from_voice_id(id).system_prompt(), expected)
    }
}
#[test]
fn bounded_error_preview_retains_the_actual_cli_error_tail() {
    assert_eq!(cli_stderr_preview("native error"), "native error");
    assert!(
        cli_stderr_preview(&format!("{}actual failure", "g".repeat(5000)))
            .ends_with("actual failure")
    );
}

#[test]
fn canonical_voice_inventory_ids_each_reach_their_real_upstream_prompt() {
    assert_eq!(VOICES.len(), 4);
    for (id, label, locale) in VOICES {
        let prompt = LfmAudioVoice::from_voice_id(Some(id)).system_prompt();
        assert_eq!(prompt.contains("UK"), *locale == "en-GB");
        assert_eq!(prompt.contains("female"), label.contains("Female"));
    }
}
