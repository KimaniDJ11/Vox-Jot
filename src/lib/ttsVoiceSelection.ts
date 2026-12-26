import type { AppSettings, TtsVoiceSnapshot_Deserialize } from "@/bindings";

type VoiceSettings = Pick<
  AppSettings,
  "tts_voice_selection" | "tts_voice_presets"
>;

export function getActiveTtsPresetId(
  settings: VoiceSettings | null | undefined,
) {
  const selection = settings?.tts_voice_selection;
  return selection?.kind === "preset" ? selection.preset_id : null;
}

export function getActiveTtsPreset(settings: VoiceSettings | null | undefined) {
  const id = getActiveTtsPresetId(settings);
  return (
    settings?.tts_voice_presets?.find((preset) => preset.id === id) ?? null
  );
}

export function getDefaultTtsVoice(settings: VoiceSettings | null | undefined) {
  const selection = settings?.tts_voice_selection;
  return selection?.kind === "configured"
    ? selection.voice
    : getActiveTtsPreset(settings);
}

export function getCurrentTtsVoiceId(
  settings: VoiceSettings | null | undefined,
) {
  return getDefaultTtsVoice(settings)?.voice_id ?? null;
}

export function getTtsVoiceSnapshot(
  settings: VoiceSettings | null | undefined,
): TtsVoiceSnapshot_Deserialize | null {
  const selection = settings?.tts_voice_selection;
  const voice = getDefaultTtsVoice(settings);
  return selection && voice ? { selection, voice } : null;
}

/** Cold view preparation only. Display names and unrelated library changes
 * cannot retire Reader playback; changes to consumed synthesis inputs must. */
export function getTtsVoiceContextKey(
  settings: VoiceSettings | null | undefined,
  presetIds: readonly (string | null)[],
) {
  const presets = new Map(
    settings?.tts_voice_presets?.map((voice) => [voice.id, voice]),
  );
  return JSON.stringify(
    presetIds.map((id) => {
      const voice =
        id === null ? getDefaultTtsVoice(settings) : presets.get(id);
      if (!voice) return [id, null];
      const { advanced_overrides, ...tuning } = voice.tuning;
      return [
        id,
        voice.provider_id,
        voice.model_id,
        voice.voice_id ?? null,
        voice.voice_profile_id ?? null,
        voice.locale_snapshot ?? null,
        tuning,
        Object.entries(advanced_overrides ?? {}).sort(([left], [right]) =>
          left.localeCompare(right),
        ),
      ];
    }),
  );
}
