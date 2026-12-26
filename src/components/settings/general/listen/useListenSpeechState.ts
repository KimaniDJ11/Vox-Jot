import {
  getActiveTtsPresetId,
  getDefaultTtsVoice,
  getTtsVoiceSnapshot,
} from "@/lib/ttsVoiceSelection";
import { useCallback, useMemo, useState } from "react";
import { useSpeechResource, useTtsPresets } from "@/hooks/useSpeechResources";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { commands } from "@/bindings";
import { useSettings } from "@/hooks/useSettings";
import { useVoiceInventory } from "@/hooks/useVoiceInventory";
import {
  setTtsPlatformSelection,
  type CatalogModelDescriptor,
} from "@/lib/modelPlatform";
import {
  createTtsVoicePreset,
  deleteTtsVoicePreset,
  previewTtsVoicePresetDraft,
  previewTtsVoicePreset,
  setActiveTtsVoicePreset,
  updateTtsVoicePreset,
  type TtsVoicePreset,
  type TtsVoicePresetInput,
} from "@/lib/ttsVoicePresets";
import type { TtsVoiceProfileDescriptor } from "@/lib/ttsVoiceProfiles";
import type { TtsVoicePresetPatch } from "./types";
import {
  HIDDEN_TTS_PROVIDER_IDS,
  buildPresetInput,
  dedupeCatalogModels,
  defaultPresetInput,
  defaultVoiceTuning,
  formatSelectableLabel,
  modelOptionContext,
  previewErrorMessage,
  previewPreparationMessage,
  profileSupportsModel,
  providerOptionContext,
  renderableTtsProviders,
} from "./utils";

type ModelInstallResult = "available" | "download-started";

export function useListenSpeechState() {
  const { t } = useTranslation();
  const { settings, updateSetting, isUpdating, refreshSettings } =
    useSettings();
  const catalogResource = useSpeechResource("catalog");
  const profilesResource = useSpeechResource("profiles");
  const packsResource = useSpeechResource("packs");
  const presetsResource = useTtsPresets();
  const ttsCatalog = catalogResource.data ?? null;
  const packs = packsResource.data ?? [];
  const profiles = profilesResource.data ?? [];
  const presets = presetsResource.presets;
  const loadingPlatform = catalogResource.isLoading;
  const loadingPacks = packsResource.isLoading;
  const loadingProfiles = profilesResource.isLoading;
  const loadingPresets = presetsResource.isLoading;
  const refreshPlatform = catalogResource.refresh;
  const refreshProfiles = profilesResource.refresh;
  const refreshPacks = packsResource.refresh;
  const refreshPresets = presetsResource.refresh;
  const resourceIssues = [
    {
      key: "catalog",
      label: "Speech models",
      error: catalogResource.error,
      retry: refreshPlatform,
    },
    {
      key: "profiles",
      label: "Voice profiles",
      error: profilesResource.error,
      retry: refreshProfiles,
    },
    {
      key: "presets",
      label: "Saved voices",
      error: presetsResource.error,
      retry: refreshPresets,
    },
    {
      key: "packs",
      label: "Speech packs",
      error: packsResource.error,
      retry: refreshPacks,
    },
  ];
  const [operationMessage, setOperationMessage] = useState<string | null>(null);
  const setStatusMessage = useCallback((message: string | null) => {
    setOperationMessage(message);
  }, []);
  const [previewingPresetId, setPreviewingPresetId] = useState<string | null>(
    null,
  );
  const [busyPackId, setBusyPackId] = useState<string | null>(null);
  const [busyProfileAction, setBusyProfileAction] = useState<string | null>(
    null,
  );

  const ttsEnabled = settings?.tts_enabled ?? false;

  const refreshAll = useCallback(async () => {
    await Promise.all([
      refreshSettings(),
      refreshPlatform(),
      refreshPacks(),
      refreshProfiles(),
    ]);
  }, [refreshSettings, refreshPlatform, refreshPacks, refreshProfiles]);

  const activePreset =
    presets.find(
      (preset) =>
        preset.id === getActiveTtsPresetId(presetsResource.voiceSettings),
    ) ?? null;

  const currentVoice = getDefaultTtsVoice(
    presetsResource.voiceSettings,
  ) as TtsVoicePreset | null;
  const defaultVoice = currentVoice;
  const selectedVoiceModels = useMemo(() => {
    if (!defaultVoice?.provider_id) return [];
    return [
      {
        provider_id: defaultVoice.provider_id,
        id: defaultVoice.model_id || null,
      },
    ];
  }, [defaultVoice?.provider_id, defaultVoice?.model_id]);
  const voiceInventory = useVoiceInventory(selectedVoiceModels);
  const statusMessage = operationMessage;

  const allProviders = useMemo(
    () =>
      renderableTtsProviders(
        ttsCatalog?.providers ?? [],
        ttsCatalog?.models ?? [],
      ),
    [ttsCatalog],
  );
  const visibleProviders = useMemo(
    () =>
      allProviders.filter(
        (provider) => !HIDDEN_TTS_PROVIDER_IDS.has(provider.id),
      ),
    [allProviders],
  );
  const allModels = useMemo(
    () =>
      dedupeCatalogModels(
        (ttsCatalog?.models ?? []).filter((model) =>
          allProviders.some((provider) => provider.id === model.provider_id),
        ),
      ),
    [allProviders, ttsCatalog],
  );
  const visibleModels = useMemo(
    () =>
      allModels.filter(
        (model) => !HIDDEN_TTS_PROVIDER_IDS.has(model.provider_id),
      ),
    [allModels],
  );

  const activeModel =
    allModels.find(
      (model) =>
        model.provider_id === currentVoice?.provider_id &&
        model.id === currentVoice?.model_id,
    ) ?? null;
  const activeProvider =
    allProviders.find(
      (provider) => provider.id === currentVoice?.provider_id,
    ) ?? null;
  const providerIdForControls =
    visibleProviders.find(
      (provider) => provider.id === currentVoice?.provider_id,
    )?.id ??
    visibleProviders[0]?.id ??
    "";
  const providerOptions = visibleProviders.map((provider) => ({
    value: provider.id,
    label: formatSelectableLabel(
      provider.label,
      providerOptionContext(provider),
    ),
  }));
  const modelOptions = visibleModels
    .filter((model) => model.provider_id === providerIdForControls)
    .map((model) => ({
      value: model.id,
      label: `${formatSelectableLabel(model.label, modelOptionContext(model))}${model.installed ? "" : " (Download required)"}`,
    }));
  const modelIdForControls =
    modelOptions.find((model) => model.value === currentVoice?.model_id)
      ?.value ??
    modelOptions[0]?.value ??
    "";
  const runtimeProviders = visibleProviders.filter(
    (provider) => provider.source_kind === "runtime",
  );
  const runtimeModels = visibleModels.filter(
    (model) => model.source_kind === "runtime",
  );
  const speechRuntimeConnected = runtimeProviders.length > 0;
  const cloneCapableModels = allModels.filter(
    (model) => model.capabilities.supports_voice_cloning,
  );

  const activeCloneModel = activeModel?.capabilities.supports_voice_cloning
    ? activeModel
    : null;
  const compatibleProfiles = profiles.filter((profile) =>
    profileSupportsModel(profile, activeCloneModel),
  );
  const profileOptions = [
    { value: "__none__", label: "No clone profile" },
    ...compatibleProfiles.map((profile) => ({
      value: profile.id,
      label: profile.ready ? profile.label : `${profile.label} (Needs audio)`,
    })),
  ];

  const savePreset = useCallback(
    async (preset: TtsVoicePreset, nextInput: TtsVoicePresetInput) => {
      await updateTtsVoicePreset(preset.id, nextInput);
      await refreshAll();
    },
    [refreshAll],
  );

  const setActivePreset = useCallback(
    async (presetId: string) => {
      try {
        await setActiveTtsVoicePreset(presetId);
        await refreshAll();
        setStatusMessage(null);
      } catch (error) {
        setStatusMessage(
          error instanceof Error
            ? error.message
            : "Could not select that voice. Try again.",
        );
      }
    },
    [refreshAll, setStatusMessage],
  );

  const updateActivePreset = useCallback(
    async (patch: TtsVoicePresetPatch) => {
      if (!currentVoice) return;
      const expected = getTtsVoiceSnapshot(presetsResource.voiceSettings);
      if (!expected) return;
      const current = buildPresetInput(currentVoice);
      const nextInput: TtsVoicePresetInput = {
        ...current,
        ...patch,
        tuning: {
          ...current.tuning,
          ...(patch.tuning ?? {}),
          advanced_overrides: {
            ...(current.tuning.advanced_overrides ?? {}),
            ...(patch.tuning?.advanced_overrides ?? {}),
          },
        },
      };
      try {
        const result = await commands.updateDefaultTtsVoice(
          expected,
          nextInput,
        );
        if (result.status === "error") throw new Error(result.error);
        await refreshAll();
        setStatusMessage(null);
      } catch (error) {
        setStatusMessage(
          error instanceof Error
            ? error.message
            : "Could not update that voice. Try again.",
        );
      }
    },
    [currentVoice, presetsResource.voiceSettings, refreshAll, setStatusMessage],
  );

  const createFromActivePreset = useCallback(
    async (label?: string) => {
      const source = currentVoice
        ? buildPresetInput(currentVoice)
        : defaultPresetInput();
      await createTtsVoicePreset({
        ...source,
        label: label?.trim() || source.label || "Voice",
      });
      await refreshAll();
    },
    [currentVoice, refreshAll],
  );

  const removePreset = useCallback(
    async (presetId: string) => {
      try {
        await deleteTtsVoicePreset(presetId);
        await refreshAll();
      } catch (error) {
        console.error("Failed to delete voice preset:", error);
        toast.error(
          error instanceof Error
            ? error.message
            : t("listen.myVoices.deletePresetFailed", {
                defaultValue: "Could not delete voice.",
              }),
        );
      }
    },
    [refreshAll, t],
  );

  const ensureModelInstalled = useCallback(
    async (model: CatalogModelDescriptor): Promise<ModelInstallResult> => {
      if (!model.downloadable || model.installed) return "available";
      const result = await commands.installTtsModel(
        model.provider_id,
        model.id,
      );
      if (result.status === "error") {
        throw new Error(result.error);
      }
      return "download-started";
    },
    [],
  );

  const previewPreset = useCallback(
    async (presetId: string, previewText?: string | null) => {
      setPreviewingPresetId(presetId);
      try {
        const preset = presets.find((p) => p.id === presetId);
        let model: CatalogModelDescriptor | null = null;
        if (preset) {
          model =
            allModels.find(
              (m) =>
                m.provider_id === preset.provider_id &&
                m.id === preset.model_id,
            ) ?? null;
          if (model) {
            const installResult = await ensureModelInstalled(model);
            if (installResult === "download-started") {
              setStatusMessage(
                t("listen.engineLibrary.downloadStarted", {
                  modelName: model.label,
                  defaultValue:
                    "{{modelName}} download started. Preview will be available after it finishes.",
                }),
              );
              void refreshAll();
              return;
            }
          }
          if (
            model &&
            model.source_kind === "runtime" &&
            model.readiness_status === "installed"
          ) {
            setStatusMessage(previewPreparationMessage(model));
          }
        }
        await previewTtsVoicePreset(presetId, previewText ?? null);
        setStatusMessage(null);
      } catch (error) {
        const preset = presets.find((p) => p.id === presetId);
        const model = preset
          ? (allModels.find(
              (item) =>
                item.provider_id === preset.provider_id &&
                item.id === preset.model_id,
            ) ?? null)
          : null;
        setStatusMessage(
          previewErrorMessage(error, model, "Failed to preview voice preset"),
        );
      } finally {
        setPreviewingPresetId(null);
      }
    },
    [presets, allModels, ensureModelInstalled, refreshAll, t],
  );

  const previewPresetDraft = useCallback(
    async (input: TtsVoicePresetInput, previewText?: string | null) => {
      setPreviewingPresetId("__draft__");
      try {
        const model =
          allModels.find(
            (item) =>
              item.provider_id === input.provider_id &&
              item.id === input.model_id,
          ) ?? null;
        if (model) {
          const installResult = await ensureModelInstalled(model);
          if (installResult === "download-started") {
            setStatusMessage(
              t("listen.engineLibrary.downloadStarted", {
                modelName: model.label,
                defaultValue:
                  "{{modelName}} download started. Preview will be available after it finishes.",
              }),
            );
            void refreshAll();
            return;
          }
          if (
            model.source_kind === "runtime" &&
            model.readiness_status === "installed"
          ) {
            setStatusMessage(previewPreparationMessage(model));
          }
        }
        await previewTtsVoicePresetDraft(input, previewText ?? null);
        setStatusMessage(null);
      } catch (error) {
        setStatusMessage(
          previewErrorMessage(
            error,
            allModels.find(
              (item) =>
                item.provider_id === input.provider_id &&
                item.id === input.model_id,
            ) ?? null,
            "Failed to preview voice preset draft",
          ),
        );
      } finally {
        setPreviewingPresetId(null);
      }
    },
    [allModels, ensureModelInstalled, refreshAll, t],
  );

  const selectProvider = useCallback(
    async (providerId: string) => {
      const nextModel =
        visibleModels.find((model) => model.provider_id === providerId) ?? null;
      if (!nextModel) return;
      const installResult = await ensureModelInstalled(nextModel);
      if (installResult === "download-started") {
        setStatusMessage(
          t("listen.engineLibrary.downloadStarted", {
            modelName: nextModel.label,
            defaultValue:
              "{{modelName}} download started. You can select it after it finishes.",
          }),
        );
        void refreshAll();
        return;
      }
      await setTtsPlatformSelection(providerId, nextModel.id);
      await refreshAll();
    },
    [ensureModelInstalled, refreshAll, t, visibleModels],
  );

  const selectModel = useCallback(
    async (modelId: string) => {
      const nextModel =
        visibleModels.find(
          (model) =>
            model.provider_id === providerIdForControls && model.id === modelId,
        ) ?? null;
      if (!nextModel) return;
      const installResult = await ensureModelInstalled(nextModel);
      if (installResult === "download-started") {
        setStatusMessage(
          t("listen.engineLibrary.downloadStarted", {
            modelName: nextModel.label,
            defaultValue:
              "{{modelName}} download started. You can select it after it finishes.",
          }),
        );
        void refreshAll();
        return;
      }
      await setTtsPlatformSelection(providerIdForControls, modelId);
      await refreshAll();
    },
    [ensureModelInstalled, providerIdForControls, refreshAll, t, visibleModels],
  );

  const activateModel = useCallback(
    async (providerId: string, modelId: string) => {
      const nextModel =
        visibleModels.find(
          (model) => model.provider_id === providerId && model.id === modelId,
        ) ?? null;
      if (!nextModel) return;
      const installResult = await ensureModelInstalled(nextModel);
      if (installResult === "download-started") {
        setStatusMessage(
          t("listen.engineLibrary.downloadStarted", {
            modelName: nextModel.label,
            defaultValue:
              "{{modelName}} download started. Vox Jot will show it as downloaded after it finishes.",
          }),
        );
        void refreshAll();
        return;
      }
      await setTtsPlatformSelection(providerId, modelId);
      if (!settings?.tts_enabled) {
        await updateSetting("tts_enabled", true);
      }
      await refreshAll();
    },
    [
      ensureModelInstalled,
      refreshAll,
      settings?.tts_enabled,
      t,
      updateSetting,
      visibleModels,
    ],
  );

  const createPresetFromProfile = useCallback(
    async (
      profile: TtsVoiceProfileDescriptor,
      model: CatalogModelDescriptor | null | undefined,
    ) => {
      if (!model || !profileSupportsModel(profile, model)) {
        setStatusMessage(
          "Choose a clone-capable target model before creating a clone preset.",
        );
        return;
      }
      await createTtsVoicePreset({
        label: profile.label,
        provider_id: model.provider_id,
        model_id: model.id,
        voice_id: null,
        voice_profile_id: profile.id,
        voice_label_snapshot: profile.label,
        locale_snapshot: null,
        tuning: currentVoice?.tuning
          ? { ...currentVoice.tuning }
          : defaultVoiceTuning(),
      });
      await refreshAll();
    },
    [currentVoice, refreshAll],
  );

  return {
    settings,
    updateSetting,
    isUpdating,
    refreshAll,
    refreshPlatform,
    voiceInventory,
    voiceInventoryModels: selectedVoiceModels.map((selection) => ({
      ...selection,
      label: ttsCatalog?.models.find(
        (model) =>
          model.provider_id === selection.provider_id &&
          model.id === selection.id,
      )?.label,
    })),
    resourceIssues,
    refreshProfiles,
    refreshPresets,
    refreshPacks,
    packs,
    profiles,
    presets,
    activePreset,
    currentVoice,
    activeModel,
    activeProvider,
    allProviders,
    allModels,
    visibleProviders,
    visibleModels,
    providerIdForControls,
    modelIdForControls,
    providerOptions,
    modelOptions,
    runtimeProviders,
    runtimeModels,
    speechRuntimeConnected,
    cloneCapableModels,
    profileOptions,
    compatibleProfiles,
    statusMessage,
    setStatusMessage,
    loadingPlatform,
    loadingPacks,
    loadingProfiles,
    profileResourceStatus: profilesResource.status,
    loadingPresets,
    previewingPresetId,
    busyPackId,
    setBusyPackId,
    busyProfileAction,
    setBusyProfileAction,
    ttsEnabled,
    savePreset,
    setActivePreset,
    updateActivePreset,
    createFromActivePreset,
    removePreset,
    previewPreset,
    previewPresetDraft,
    selectProvider,
    selectModel,
    activateModel,
    createPresetFromProfile,
  };
}

export type ListenSpeechState = ReturnType<typeof useListenSpeechState>;
