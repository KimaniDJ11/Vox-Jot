import {
  commands,
  type ArtifactProgress,
  type DomainCatalog,
  type TtsPackInfo,
} from "@/bindings";
import { getModelCatalog } from "@/lib/modelPlatform";
import { listenRequired } from "@/lib/tauriEvents";
import {
  listTtsVoiceProfiles,
  type TtsVoiceProfileDescriptor,
} from "@/lib/ttsVoiceProfiles";
import { getDefaultTtsVoice } from "@/lib/ttsVoiceSelection";
import { SpeechResourceStore } from "@/stores/SpeechResourceStore";
import { useSettingsStore } from "@/stores/settingsStore";

export type SpeechResources = {
  catalog: DomainCatalog;
  profiles: TtsVoiceProfileDescriptor[];
  packs: TtsPackInfo[];
};

async function connectResources() {
  const unlisteners: Array<() => void> = [];
  let disposed = false;
  const disconnect = () => {
    if (disposed) return;
    disposed = true;
    for (const stop of unlisteners) stop();
  };
  const register = async (pending: Promise<() => void>) => {
    const stop = await pending;
    if (disposed) stop();
    else unlisteners.push(stop);
  };
  const invalidateCatalog = () => {
    speechResources.invalidate("catalog");
    speechResources.invalidate("packs");
  };
  const invalidateProfiles = () => speechResources.invalidate("profiles");
  try {
    await Promise.all([
      register(
        listenRequired("managed-speech-catalog-changed", invalidateCatalog),
      ),
      register(
        listenRequired("external-model-storage-changed", () => {
          invalidateCatalog();
          invalidateProfiles();
        }),
      ),
      register(listenRequired("tts-profiles-changed", invalidateProfiles)),
      register(listenRequired("voice-profile-progress", invalidateProfiles)),
      register(listenRequired("voice-profile-optimized", invalidateProfiles)),
      register(
        listenRequired<ArtifactProgress>(
          "artifact-download-progress",
          ({ payload }) => {
            if (
              payload.domain === "tts" &&
              ["complete", "failed", "cancelled"].includes(payload.phase)
            )
              invalidateCatalog();
          },
        ),
      ),
    ]);
    const selectionKey = () => {
      const voice = getDefaultTtsVoice(
        useSettingsStore.getState().committedSettings,
      );
      return `${voice?.provider_id ?? ""}::${voice?.model_id ?? ""}`;
    };
    let previous = selectionKey();
    unlisteners.push(
      useSettingsStore.subscribe(
        (state) => state.committedSettings,
        () => {
          const next = selectionKey();
          if (next !== previous) {
            previous = next;
            speechResources.invalidate("catalog");
          }
        },
      ),
    );
    const onFocus = () => {
      if (document.visibilityState !== "hidden") {
        // Background reconciliation also recovers a missed native notification.
        // Cached usable choices remain interactive throughout this refresh.
        for (const key of ["catalog", "profiles", "packs"] as const)
          void speechResources.refresh(key);
        void useSettingsStore.getState().refreshSettings();
      }
    };
    const onPageHide = (event: PageTransitionEvent) => {
      if (!event.persisted) speechResources.dispose();
    };
    window.addEventListener("focus", onFocus);
    document.addEventListener("visibilitychange", onFocus);
    window.addEventListener("pagehide", onPageHide);
    unlisteners.push(() => {
      window.removeEventListener("focus", onFocus);
      document.removeEventListener("visibilitychange", onFocus);
      window.removeEventListener("pagehide", onPageHide);
    });
    return disconnect;
  } catch (error) {
    disconnect();
    throw error;
  }
}

export const speechResources = new SpeechResourceStore<SpeechResources>(
  {
    catalog: () => getModelCatalog("tts"),
    profiles: listTtsVoiceProfiles,
    packs: async () => {
      const result = await commands.getAvailableTtsPacks();
      if (result.status === "error") throw new Error(result.error);
      return result.data;
    },
  },
  connectResources,
);
