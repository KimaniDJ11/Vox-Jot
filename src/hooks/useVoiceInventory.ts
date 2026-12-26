import { useMemo, useSyncExternalStore } from "react";
import {
  voiceInventoryStore,
  type VoiceSelection,
} from "@/stores/voiceInventoryStore";

export type VoiceInventoryModel = {
  provider_id: string;
  id: string | null;
  label?: string;
};

export function useVoiceInventory(
  models: readonly VoiceInventoryModel[],
  options?: { enabled?: boolean },
) {
  const identity = JSON.stringify(
    options?.enabled === false
      ? []
      : models.map((model) => ({
          providerId: model.provider_id,
          modelId: model.id,
        })),
  );
  const view = useMemo(
    () => voiceInventoryStore.observe(JSON.parse(identity) as VoiceSelection[]),
    [identity],
  );
  const snapshot = useSyncExternalStore(
    view.subscribe,
    view.getSnapshot,
    view.getSnapshot,
  );
  return { ...snapshot, retryFailed: view.retryFailed, refresh: view.refresh };
}
