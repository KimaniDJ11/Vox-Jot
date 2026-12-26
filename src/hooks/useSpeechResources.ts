import { useMemo, useSyncExternalStore } from "react";
import { useShallow } from "zustand/react/shallow";
import { speechResources, type SpeechResources } from "@/lib/speechResources";
import type { TtsVoicePreset } from "@/lib/ttsVoicePresets";
import { useSettingsStore } from "@/stores/settingsStore";

const EMPTY_PRESETS: TtsVoicePreset[] = [];

export function useSpeechResource<K extends keyof SpeechResources>(key: K) {
  const view = useMemo(() => speechResources.observe(key), [key]);
  const state = useSyncExternalStore(
    view.subscribe,
    view.getSnapshot,
    view.getSnapshot,
  );
  return {
    ...state,
    isLoading:
      state.data === undefined &&
      (state.status === "idle" || state.status === "loading"),
    isRefreshing: state.data !== undefined && state.status === "loading",
    refresh: view.refresh,
  };
}

/** Saved voices are a projection of the native settings receipt, never a second
 * list cache or an optimistic preference edit. Settings owns refresh/revisions. */
export function useTtsPresets() {
  const { selection, presets, hasSettings, error, loading, refresh } =
    useSettingsStore(
      useShallow((state) => ({
        selection: state.committedSettings?.tts_voice_selection,
        presets: state.committedSettings?.tts_voice_presets,
        hasSettings: state.committedSettings !== null,
        error: state.settingsError,
        loading: state.isLoading,
        refresh: state.refreshSettings,
      })),
    );
  const voiceSettings = useMemo(
    () => ({ tts_voice_selection: selection, tts_voice_presets: presets }),
    [selection, presets],
  );
  return {
    presets: (presets as TtsVoicePreset[] | undefined) ?? EMPTY_PRESETS,
    voiceSettings,
    isLoading: !hasSettings && loading,
    error,
    refresh,
  };
}
