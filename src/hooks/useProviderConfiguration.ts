import { useCallback, useEffect, useMemo } from "react";
import { useStore } from "zustand";
import { useShallow } from "zustand/react/shallow";
import type { PostProcessConfigurationInput } from "@/bindings";
import { useSettingsStore } from "@/stores/settingsStore";
import {
  providerConfigurationKey,
  providerConfigurationStore,
} from "@/stores/providerConfigurationStore";

/** Shared Models & AI / Output checklist metadata. No provider discovery, keychain access or
 * execution is initiated by a consumer. Settings remain editable while loading. */
export function useProviderConfiguration() {
  const fields = useSettingsStore(
    useShallow((s) => ({
      providers: s.settings?.post_process_providers,
      models: s.settings?.post_process_models,
      keys: s.settings?.post_process_api_key_status,
      privacy: s.settings?.local_privacy_mode,
    })),
  );
  const input = useMemo<PostProcessConfigurationInput | null>(() => {
    if (!fields.providers) return null;
    return {
      providers: fields.providers,
      models: Object.fromEntries(
        fields.providers
          .filter((provider) => fields.models?.[provider.id] !== undefined)
          .map((provider) => [provider.id, fields.models![provider.id]]),
      ),
      api_key_status: Object.fromEntries(
        fields.providers.map((provider) => [
          provider.id,
          fields.keys?.[provider.id] ?? false,
        ]),
      ),
      local_privacy_mode: fields.privacy ?? false,
    };
  }, [fields]);
  const key = useMemo(
    () => (input ? providerConfigurationKey(input) : null),
    [input],
  );
  const resource = useStore(providerConfigurationStore);
  const refresh = useCallback(async () => {
    if (input) await providerConfigurationStore.getState().request(input, true);
  }, [input]);
  useEffect(() => {
    if (input) void providerConfigurationStore.getState().request(input);
    const onFocus = () => {
      if (document.visibilityState !== "hidden") void refresh();
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [key, input, refresh]);
  const matches = key !== null && key === resource.key;
  return {
    configurations: matches ? resource.data : null,
    loading: !matches || resource.loading,
    error: matches ? resource.error : null,
    refresh,
  };
}
