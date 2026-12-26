import { useCallback, useMemo } from "react";

import { useSpeechResource, useTtsPresets } from "@/hooks/useSpeechResources";
import { useVoiceInventory } from "@/hooks/useVoiceInventory";
import { type CatalogModelDescriptor } from "@/lib/modelPlatform";
import {
  materializeTtsCatalogVoice,
  type TtsVoicePreset,
} from "@/lib/ttsVoicePresets";
import {
  buildCreateVoiceHubRows,
  catalogVoiceSelection,
  type CreateVoiceHubVoiceRow,
} from "@/components/settings/general/listen/createVoiceVoiceHub";
import { isDraftVoiceModelAvailable } from "@/components/settings/general/listen/utils";

export type TtsVoiceCatalog = {
  /** The user's saved voice presets ("My Voices"). */
  presets: TtsVoicePreset[];
  /** The full preset-voice catalog (every voice across available TTS models). */
  presetVoices: CreateVoiceHubVoiceRow[];
  /** Full TTS model catalog — used to resolve per-voice capability flags. */
  ttsModels: CatalogModelDescriptor[];
  isLoading: boolean;
  isLoadingPresets: boolean;
  isLoadingModels: boolean;
  presetsError: string | null;
  voiceSettings: ReturnType<typeof useTtsPresets>["voiceSettings"];
  voiceInventory: ReturnType<typeof useVoiceInventory>;
  resourceIssues: import("@/components/settings/general/listen/SpeechResourceStatus").SpeechResourceIssue[];
  refreshPresets: () => Promise<void>;
  /**
   * The native transaction materializes a catalog voice with native default
   * tuning and reuses its matching preset, without selecting the app default.
   * Reader and Story consume the returned preset id.
   */
  createPresetFromVoice: (voice: CreateVoiceHubVoiceRow) => Promise<string>;
};

/**
 * Loads the same voice choices the Story Studio Cast picker uses — saved
 * presets ("My Voices") plus the lazily-loaded per-model voice catalog ("Preset
 * voices") — so any surface can offer the full voice selection.
 */
const EMPTY_MODELS: CatalogModelDescriptor[] = [];

export function useTtsVoiceCatalog(): TtsVoiceCatalog {
  const presetsResource = useTtsPresets();
  const catalogResource = useSpeechResource("catalog");
  const presets = presetsResource.presets;
  const ttsModels = catalogResource.data?.models ?? EMPTY_MODELS;
  const refreshPresets = presetsResource.refresh;
  const resourceIssues = [
    {
      key: "presets",
      label: "Saved voices",
      error: presetsResource.error,
      retry: refreshPresets,
    },
    {
      key: "catalog",
      label: "Speech models",
      error: catalogResource.error,
      retry: catalogResource.refresh,
    },
  ];

  const availableModels = useMemo(
    () => ttsModels.filter(isDraftVoiceModelAvailable),
    [ttsModels],
  );
  const voiceInventory = useVoiceInventory(availableModels);
  const { voicesByModelKey } = voiceInventory;

  const presetVoices = useMemo(
    () => buildCreateVoiceHubRows(availableModels, voicesByModelKey),
    [availableModels, voicesByModelKey],
  );

  const createPresetFromVoice = useCallback(
    async (voice: CreateVoiceHubVoiceRow): Promise<string> => {
      const created = await materializeTtsCatalogVoice(
        catalogVoiceSelection(voice),
      );
      await refreshPresets();
      return created.id;
    },
    [refreshPresets],
  );

  return {
    presets,
    voiceSettings: presetsResource.voiceSettings,
    presetVoices,
    /** Full TTS model catalog — used to resolve per-voice capability flags. */
    ttsModels,
    isLoading:
      presetsResource.isLoading ||
      catalogResource.isLoading ||
      voiceInventory.loadingKeys.size > 0,
    voiceInventory,
    isLoadingPresets: presetsResource.isLoading,
    isLoadingModels: catalogResource.isLoading,
    presetsError: presetsResource.error,
    resourceIssues,
    refreshPresets,
    createPresetFromVoice,
  };
}
