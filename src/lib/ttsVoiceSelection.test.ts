import { expect, it } from "vitest";
import type { AppSettings, TtsVoicePreset_Deserialize } from "@/bindings";
import {
  getActiveTtsPresetId,
  getActiveTtsPreset,
  getDefaultTtsVoice,
  getCurrentTtsVoiceId,
  getTtsVoiceContextKey,
} from "./ttsVoiceSelection";

const voice = (id: string): TtsVoicePreset_Deserialize => ({
  id,
  label: id,
  provider_id: "system_builtin",
  model_id: "system-default",
  voice_id: id,
  tuning: {
    tempo_rate: 1,
    expressiveness: 0.5,
    exaggeration: 0.5,
    randomness: 0.7,
    guidance: 0.5,
    stability: 0.5,
    repetition_penalty: 1.2,
  },
});

it("resolves a configured voice independently of a nonempty saved library", () => {
  const configured = voice("configured");
  const settings: Pick<
    AppSettings,
    "tts_voice_selection" | "tts_voice_presets"
  > = {
    tts_voice_presets: [voice("saved")],
    tts_voice_selection: { kind: "configured", voice: configured },
  };
  expect(getActiveTtsPresetId(settings)).toBeNull();
  expect(getActiveTtsPreset(settings)).toBeNull();
  expect(getDefaultTtsVoice(settings)).toBe(configured);
  expect(getCurrentTtsVoiceId(settings)).toBe("configured");
});

it("resolves the explicit saved reference without copying its configuration", () => {
  const selected = voice("selected");
  const settings: Pick<
    AppSettings,
    "tts_voice_selection" | "tts_voice_presets"
  > = {
    tts_voice_presets: [voice("other"), selected],
    tts_voice_selection: { kind: "preset", preset_id: selected.id },
  };
  expect(getActiveTtsPresetId(settings)).toBe(selected.id);
  expect(getActiveTtsPreset(settings)).toBe(selected);
  expect(getDefaultTtsVoice(settings)).toBe(selected);
  expect(getCurrentTtsVoiceId(settings)).toBe("selected");
  selected.voice_id = "edited";
  expect(getCurrentTtsVoiceId(settings)).toBe("edited");
});

it("does not infer a missing default from list order or obsolete settings", () => {
  const settings: Pick<
    AppSettings,
    "tts_voice_selection" | "tts_voice_presets"
  > = {
    tts_voice_presets: [voice("other")],
    tts_voice_selection: { kind: "preset", preset_id: "missing" },
  };
  expect(getActiveTtsPreset(settings)).toBeNull();
  expect(getDefaultTtsVoice(settings)).toBeNull();
  expect(getCurrentTtsVoiceId(settings)).toBeNull();
  expect(getDefaultTtsVoice(null)).toBeNull();
  expect(getActiveTtsPresetId(undefined)).toBeNull();
});

it("Reader contexts follow only the voices used by the document and ignore names or unrelated library rows", () => {
  const selected = voice("selected");
  const settings: Pick<
    AppSettings,
    "tts_voice_selection" | "tts_voice_presets"
  > = {
    tts_voice_presets: [selected],
    tts_voice_selection: { kind: "configured", voice: voice("configured") },
  };
  const initial = getTtsVoiceContextKey(settings, [null, "selected"]);
  settings.tts_voice_presets = [
    ...settings.tts_voice_presets!,
    voice("unrelated"),
  ];
  selected.label = "Renamed";
  expect(getTtsVoiceContextKey(settings, [null, "selected"])).toBe(initial);
  selected.tuning.tempo_rate = 1.6;
  expect(getTtsVoiceContextKey(settings, [null, "selected"])).not.toBe(initial);
  const savedOnly = getTtsVoiceContextKey(settings, ["selected"]);
  settings.tts_voice_selection = {
    kind: "configured",
    voice: voice("new-default"),
  };
  expect(getTtsVoiceContextKey(settings, [null, "selected"])).not.toBe(initial);
  expect(getTtsVoiceContextKey(settings, ["selected"])).toBe(savedOnly);
});
