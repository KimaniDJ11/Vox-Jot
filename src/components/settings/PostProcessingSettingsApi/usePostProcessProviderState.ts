import { useCallback, useEffect, useMemo, useRef } from "react";
import { useSettings } from "../../../hooks/useSettings";
import type {
  PostProcessProvider,
  PostProcessProviderConfiguration,
} from "@/bindings";
import { useProviderConfiguration } from "@/hooks/useProviderConfiguration";
import type { ModelOption } from "./types";
import type { DropdownOption } from "../../ui/Dropdown";

export type PostProcessProviderState = {
  providerOptions: DropdownOption[];
  selectedProviderId: string;
  selectedProvider: PostProcessProvider | undefined;
  isCustomProvider: boolean;
  isAppleProvider: boolean;
  isLocalProvider: boolean | undefined;
  configuration: PostProcessProviderConfiguration | undefined;
  configurationLoading: boolean;
  configurationError: string | null;
  refreshConfiguration: () => Promise<void>;
  baseUrl: string;
  handleBaseUrlChange: (value: string) => void;
  isBaseUrlUpdating: boolean;
  hasApiKey: boolean;
  handleApiKeyChange: (value: string) => void;
  isApiKeyUpdating: boolean;
  model: string;
  modelOptions: ModelOption[];
  isModelUpdating: boolean;
  isFetchingModels: boolean;
  handleProviderSelect: (providerId: string) => void;
  handleModelSelect: (value: string) => void;
  handleModelCreate: (value: string) => void;
  handleRefreshModels: () => void;
};

const APPLE_PROVIDER_ID = "apple_intelligence";
const OLLAMA_PROVIDER_ID = "ollama";

export const usePostProcessProviderState = (): PostProcessProviderState => {
  const {
    settings,
    isUpdating,
    setPostProcessProvider,
    updatePostProcessBaseUrl,
    updatePostProcessApiKey,
    updatePostProcessModel,
    fetchPostProcessModels,
    postProcessModelOptions,
  } = useSettings();

  const status = useProviderConfiguration();
  const providers = settings?.post_process_providers || [];
  const selectedProviderId = settings?.post_process_provider_id ?? "";
  const configuration = status.configurations?.find(
    (row) => row.provider_id === selectedProviderId,
  );
  const selectedProvider = providers.find(
    (provider) => provider.id === selectedProviderId,
  );
  const visibleProviders = useMemo(() => {
    if (!settings?.local_privacy_mode) return providers;
    // Preserve an invalid saved choice visibly; native policy explains it.
    return providers.filter(
      (provider) =>
        provider.id === selectedProviderId ||
        status.configurations?.some(
          (row) => row.provider_id === provider.id && row.local_only,
        ),
    );
  }, [
    providers,
    settings?.local_privacy_mode,
    selectedProviderId,
    status.configurations,
  ]);
  const isAppleProvider = selectedProviderId === APPLE_PROVIDER_ID;
  const isLocalProvider = configuration?.local_only;
  const autoFetchedProvidersRef = useRef<Set<string>>(new Set());
  const baseUrl = selectedProvider?.base_url ?? "";
  const hasApiKey =
    settings?.post_process_api_key_status?.[selectedProviderId] ?? false;
  const model =
    configuration?.model_id ??
    settings?.post_process_models?.[selectedProviderId] ??
    "";

  const providerOptions = useMemo<DropdownOption[]>(() => {
    return visibleProviders.map((provider) => ({
      value: provider.id,
      label: provider.label,
    }));
  }, [visibleProviders]);

  const handleProviderSelect = useCallback(
    async (providerId: string) => {
      if (providerId === selectedProviderId) return;
      const saved = await setPostProcessProvider(providerId);
      const target = status.configurations?.find(
        (row) => row.provider_id === providerId,
      );
      if (saved && target?.can_list_models && !target.builtin_system) {
        void fetchPostProcessModels(providerId);
      }
    },
    [
      selectedProviderId,
      setPostProcessProvider,
      fetchPostProcessModels,
      status.configurations,
    ],
  );

  const handleBaseUrlChange = useCallback(
    (value: string) => {
      if (!selectedProvider || selectedProvider.id !== "custom") {
        return;
      }
      const trimmed = value.trim();
      if (trimmed && trimmed !== baseUrl) {
        void updatePostProcessBaseUrl(selectedProvider.id, trimmed);
      }
    },
    [selectedProvider, baseUrl, updatePostProcessBaseUrl],
  );

  const handleApiKeyChange = useCallback(
    (value: string) => {
      const trimmed = value.trim();
      if (!trimmed && !hasApiKey) {
        return;
      }
      void updatePostProcessApiKey(selectedProviderId, trimmed);
    },
    [hasApiKey, selectedProviderId, updatePostProcessApiKey],
  );

  const handleModelSelect = useCallback(
    (value: string) => {
      void updatePostProcessModel(selectedProviderId, value.trim());
    },
    [selectedProviderId, updatePostProcessModel],
  );

  const handleModelCreate = useCallback(
    (value: string) => {
      void updatePostProcessModel(selectedProviderId, value);
    },
    [selectedProviderId, updatePostProcessModel],
  );

  const handleRefreshModels = useCallback(() => {
    if (!configuration?.can_list_models) return;
    void fetchPostProcessModels(selectedProviderId);
  }, [
    fetchPostProcessModels,
    configuration?.can_list_models,
    selectedProviderId,
  ]);

  const availableModelsRaw = postProcessModelOptions[selectedProviderId] || [];
  const isFetchingModels = isUpdating(
    `post_process_models_fetch:${selectedProviderId}`,
  );

  useEffect(() => {
    if (
      selectedProviderId !== OLLAMA_PROVIDER_ID ||
      !configuration?.can_list_models
    )
      return;
    const key = JSON.stringify([selectedProviderId, baseUrl, hasApiKey]);
    if (autoFetchedProvidersRef.current.has(key)) return;
    autoFetchedProvidersRef.current.add(key);
    void fetchPostProcessModels(selectedProviderId);
  }, [
    fetchPostProcessModels,
    selectedProviderId,
    baseUrl,
    hasApiKey,
    configuration?.can_list_models,
  ]);

  const modelOptions = useMemo<ModelOption[]>(() => {
    const seen = new Set<string>();
    const options: ModelOption[] = [];

    const upsert = (value: string | null | undefined) => {
      const trimmed = value?.trim();
      if (!trimmed || seen.has(trimmed)) return;
      seen.add(trimmed);
      options.push({ value: trimmed, label: trimmed });
    };

    // Add available models from API
    for (const candidate of availableModelsRaw) {
      upsert(candidate);
    }

    // Ensure current model is in the list
    upsert(model);

    return options;
  }, [availableModelsRaw, model]);

  const isBaseUrlUpdating = isUpdating(
    `post_process_base_url:${selectedProviderId}`,
  );
  const isApiKeyUpdating = isUpdating(
    `post_process_api_key:${selectedProviderId}`,
  );
  const isModelUpdating = isUpdating(
    `post_process_model:${selectedProviderId}`,
  );

  const isCustomProvider = selectedProvider?.id === "custom";

  return {
    providerOptions,
    selectedProviderId,
    selectedProvider,
    isCustomProvider,
    isAppleProvider,
    isLocalProvider,
    configuration,
    configurationLoading: status.loading,
    configurationError: status.error,
    refreshConfiguration: status.refresh,
    baseUrl,
    handleBaseUrlChange,
    isBaseUrlUpdating,
    hasApiKey,
    handleApiKeyChange,
    isApiKeyUpdating,
    model,
    modelOptions,
    isModelUpdating,
    isFetchingModels,
    handleProviderSelect,
    handleModelSelect,
    handleModelCreate,
    handleRefreshModels,
  };
};
