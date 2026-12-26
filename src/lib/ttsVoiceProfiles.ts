import { invoke } from "@tauri-apps/api/core";

import type { TtsVoiceProfileDescriptor as NativeProfile } from "@/bindings";

// Native profile metadata is the wire authority. Stored finite durations are
// exposed to UI progress controls using the same finite projection as presets.
export type TtsVoiceProfileDescriptor = Omit<
  NativeProfile,
  "collected_audio_duration_secs" | "satisfactory_threshold_secs"
> & {
  collected_audio_duration_secs: number;
  satisfactory_threshold_secs: number;
};

export async function listTtsVoiceProfiles(): Promise<
  TtsVoiceProfileDescriptor[]
> {
  return invoke("list_tts_voice_profiles");
}

export async function createTtsVoiceProfile(
  label: string,
  description?: string | null,
  transcript?: string | null,
): Promise<TtsVoiceProfileDescriptor> {
  return invoke("create_tts_voice_profile", {
    label,
    description: description ?? null,
    transcript: transcript ?? null,
  });
}

export async function importTtsVoiceProfileSample(
  profileId: string,
  sourcePath: string,
  transcript?: string | null,
): Promise<TtsVoiceProfileDescriptor> {
  return invoke("import_tts_voice_profile_sample", {
    profileId,
    sourcePath,
    transcript: transcript ?? null,
  });
}

export async function deleteTtsVoiceProfile(profileId: string): Promise<void> {
  return invoke("delete_tts_voice_profile", { profileId });
}

export async function setActiveImprovementProfile(
  profileId: string,
  enabled: boolean,
): Promise<TtsVoiceProfileDescriptor> {
  return invoke("set_active_improvement_profile", { profileId, enabled });
}

export async function clearProfileCollectedData(
  profileId: string,
): Promise<TtsVoiceProfileDescriptor> {
  return invoke("clear_profile_collected_data", { profileId });
}
