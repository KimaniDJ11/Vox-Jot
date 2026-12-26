import { invoke } from "@tauri-apps/api/core";

import type {
  TtsCatalogVoiceSelection,
  TtsStyleControlValue as NativeStyleControl,
  TtsVoiceTuningSettings as NativeTuning,
  TtsVoicePreset_Deserialize as NativePreset,
  TtsVoicePresetInput_Deserialize as NativePresetInput,
} from "@/bindings";
export type { TtsCatalogVoiceSelection } from "@/bindings";

// Rust's float wire schema admits null for non-finite values. UI controls use
// the finite, normalized values returned by the native preset value owner.
type FiniteControl<T> = T extends { value: infer V }
  ? Omit<T, "value"> & { value: NonNullable<V> }
  : never;
export type TtsStyleControlValue = FiniteControl<NativeStyleControl>;
export type TtsVoiceTuningSettings = {
  [
    K in Exclude<
      keyof NativeTuning,
      "style_instructions" | "advanced_overrides"
    >
  ]-?: NonNullable<NativeTuning[K]>;
} & Pick<NativeTuning, "style_instructions"> & {
    advanced_overrides?: Record<string, TtsStyleControlValue>;
  };
export type TtsVoicePreset = Omit<NativePreset, "tuning"> & {
  tuning: TtsVoiceTuningSettings;
};
export type TtsVoicePresetInput = Omit<NativePresetInput, "tuning"> & {
  tuning: TtsVoiceTuningSettings;
};

function normalizeInvokeError(error: unknown, fallback: string): Error {
  if (error instanceof Error) {
    return error;
  }
  if (typeof error === "string" && error.trim()) {
    return new Error(error);
  }
  if (
    error &&
    typeof error === "object" &&
    "message" in error &&
    typeof (error as { message?: unknown }).message === "string"
  ) {
    return new Error((error as { message: string }).message);
  }
  try {
    return new Error(JSON.stringify(error));
  } catch {
    return new Error(fallback);
  }
}

async function invokeTts<T>(
  command: string,
  args: Record<string, unknown> = {},
): Promise<T> {
  try {
    return await invoke<T>(command, args);
  } catch (error) {
    throw normalizeInvokeError(error, `TTS command '${command}' failed.`);
  }
}

export async function materializeTtsCatalogVoice(
  selection: TtsCatalogVoiceSelection,
): Promise<TtsVoicePreset> {
  return invokeTts("materialize_tts_catalog_voice", { selection });
}

export async function createTtsVoicePreset(
  input: TtsVoicePresetInput,
): Promise<TtsVoicePreset> {
  return invokeTts("create_tts_voice_preset", { input });
}

export async function updateTtsVoicePreset(
  presetId: string,
  input: TtsVoicePresetInput,
): Promise<TtsVoicePreset> {
  return invokeTts("update_tts_voice_preset", { presetId, input });
}

export async function deleteTtsVoicePreset(presetId: string): Promise<void> {
  return invokeTts("delete_tts_voice_preset", { presetId });
}

export async function setActiveTtsVoicePreset(
  presetId: string,
): Promise<TtsVoicePreset> {
  return invokeTts("set_active_tts_voice_preset", { presetId });
}

export async function previewTtsVoicePreset(
  presetId: string,
  previewText?: string | null,
): Promise<void> {
  return invokeTts("preview_tts_voice_preset", { presetId, previewText });
}

export async function previewTtsVoicePresetDraft(
  input: TtsVoicePresetInput,
  previewText?: string | null,
): Promise<void> {
  return invokeTts("preview_tts_voice_preset_draft", { input, previewText });
}
