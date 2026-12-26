import { invoke } from "@tauri-apps/api/core";
import type { ArtifactProgress, VoiceInfo } from "@/bindings";
import { listen } from "@/lib/tauriEvents";
import type { VoiceInventoryStore } from "@/stores/voiceInventoryStore";

export function getTtsVoicesForSelection(
  providerId: string,
  modelId: string | null,
  refresh = false,
) {
  return invoke<VoiceInfo[]>("get_tts_voices_for_selection", {
    providerId,
    modelId,
    refresh,
  });
}

/** One subscription set for the webview lifetime; inactive entries invalidate
 * without launching preparation. A late registration is disposed on teardown. */
export function connectVoiceInventory(owner: VoiceInventoryStore) {
  let disposed = false;
  const unlisteners: Array<() => void> = [];
  const register = (pending: Promise<() => void>) => {
    void pending.then((unlisten) => {
      if (disposed) unlisten();
      else unlisteners.push(unlisten);
    });
  };
  register(
    listen("external-model-storage-changed", () => owner.invalidateAll()),
  );
  register(
    listen("managed-speech-catalog-changed", () => owner.invalidateAll()),
  );
  register(
    listen<{ provider_id: string; model_id: string }>(
      "tts-voice-inventory-changed",
      ({ payload }) =>
        owner.invalidateSelection({
          providerId: payload.provider_id,
          modelId: payload.model_id,
        }),
    ),
  );
  register(
    listen<ArtifactProgress>("artifact-download-progress", ({ payload }) => {
      if (payload.domain === "tts" && payload.phase === "complete")
        owner.invalidateArtifact(payload.artifact_id);
    }),
  );
  const onFocus = () => {
    if (document.visibilityState !== "hidden") owner.retryFailed();
  };
  window.addEventListener("focus", onFocus);
  document.addEventListener("visibilitychange", onFocus);
  const disconnect = () => {
    if (disposed) return;
    disposed = true;
    for (const unlisten of unlisteners) unlisten();
    window.removeEventListener("focus", onFocus);
    document.removeEventListener("visibilitychange", onFocus);
    window.removeEventListener("pagehide", onPageHide);
  };
  const onPageHide = (event: PageTransitionEvent) => {
    if (!event.persisted) owner.dispose();
  };
  window.addEventListener("pagehide", onPageHide);
  return disconnect;
}
