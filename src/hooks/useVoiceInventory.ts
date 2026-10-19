import { useCallback, useEffect, useRef, useState } from "react";

import type { VoiceInfo } from "@/bindings";
import type { CatalogModelDescriptor } from "@/lib/modelPlatform";
import { getTtsVoicesForSelection } from "@/components/settings/general/listen/utils";

import {
  VOICE_INVENTORY_LOAD_CONCURRENCY,
  clearVoiceLoadFailures,
  nextVoiceLoadAttempt,
  rememberVoiceLoad,
  rememberVoiceLoadFailure,
  voiceModelKey,
} from "./voiceInventory";

export function useVoiceInventory(
  models: readonly CatalogModelDescriptor[],
  options?: { enabled?: boolean },
) {
  const enabled = options?.enabled ?? true;
  const [voicesByModelKey, setVoicesByModelKey] = useState(
    () => new Map<string, VoiceInfo[]>(),
  );
  const [failedKeys, setFailedKeys] = useState(() => new Set<string>());
  const [loadingKeys, setLoadingKeys] = useState(() => new Set<string>());
  const voicesRef = useRef(voicesByModelKey);
  const failedRef = useRef(failedKeys);
  const loadingRef = useRef(new Set<string>());
  const generationRef = useRef(new Map<string, number>());
  const attemptsRef = useRef(new Map<string, number>());
  const modelsRef = useRef(models);
  const [requestEpoch, setRequestEpoch] = useState(0);
  voicesRef.current = voicesByModelKey;
  failedRef.current = failedKeys;
  modelsRef.current = models;

  const publishLoading = useCallback(() => {
    setLoadingKeys(new Set(loadingRef.current));
  }, []);

  const retryFailed = useCallback(() => {
    if (clearVoiceLoadFailures(failedRef.current) === null) return;
    for (const key of failedRef.current) {
      attemptsRef.current.delete(key);
      generationRef.current.set(key, (generationRef.current.get(key) ?? 0) + 1);
    }
    failedRef.current = new Set();
    setFailedKeys(new Set());
    setRequestEpoch((epoch) => epoch + 1);
  }, []);

  useEffect(() => {
    const retryIfVisible = () => {
      if (document.visibilityState === "hidden") return;
      retryFailed();
    };
    window.addEventListener("focus", retryIfVisible);
    document.addEventListener("visibilitychange", retryIfVisible);
    return () => {
      window.removeEventListener("focus", retryIfVisible);
      document.removeEventListener("visibilitychange", retryIfVisible);
    };
  }, [retryFailed]);

  const modelIdentity = models
    .map((model) => voiceModelKey(model.provider_id, model.id))
    .join("\n");

  useEffect(() => {
    if (!enabled) {
      for (const key of loadingRef.current) {
        generationRef.current.set(
          key,
          (generationRef.current.get(key) ?? 0) + 1,
        );
      }
      loadingRef.current.clear();
      publishLoading();
      return;
    }

    const claimed = modelsRef.current.filter((model) => {
      const key = voiceModelKey(model.provider_id, model.id);
      if (
        voicesRef.current.has(key) ||
        failedRef.current.has(key) ||
        loadingRef.current.has(key)
      ) {
        return false;
      }
      loadingRef.current.add(key);
      return true;
    });
    if (claimed.length === 0) return;
    publishLoading();

    let active = true;
    let nextIndex = 0;
    const releaseUnstarted = () => {
      for (const model of claimed.slice(nextIndex)) {
        loadingRef.current.delete(voiceModelKey(model.provider_id, model.id));
      }
      publishLoading();
    };
    const loadOne = async (model: CatalogModelDescriptor) => {
      const key = voiceModelKey(model.provider_id, model.id);
      const generation = (generationRef.current.get(key) ?? 0) + 1;
      generationRef.current.set(key, generation);
      const current = () => generationRef.current.get(key) === generation;
      try {
        const voices = await getTtsVoicesForSelection(
          model.provider_id,
          model.id,
        );
        if (!current()) return;
        setVoicesByModelKey((currentVoices) => {
          const next = rememberVoiceLoad(currentVoices, key, voices);
          voicesRef.current = next;
          return next;
        });
        setFailedKeys((currentFailed) => {
          if (!currentFailed.has(key)) return currentFailed;
          const next = new Set(currentFailed);
          next.delete(key);
          failedRef.current = next;
          return next;
        });
        attemptsRef.current.delete(key);
      } catch {
        if (!current()) return;
        const completed = attemptsRef.current.get(key) ?? 0;
        attemptsRef.current.set(key, completed + 1);
        if (nextVoiceLoadAttempt(completed) === "retry") {
          setRequestEpoch((epoch) => epoch + 1);
          return;
        }
        setFailedKeys((currentFailed) => {
          const next = rememberVoiceLoadFailure(currentFailed, key);
          failedRef.current = next;
          return next;
        });
      } finally {
        if (current()) {
          loadingRef.current.delete(key);
          publishLoading();
        }
      }
    };

    void (async () => {
      while (active && nextIndex < claimed.length) {
        const batch = claimed.slice(
          nextIndex,
          nextIndex + VOICE_INVENTORY_LOAD_CONCURRENCY,
        );
        nextIndex += batch.length;
        await Promise.all(batch.map(loadOne));
      }
      if (!active) releaseUnstarted();
    })();

    return () => {
      active = false;
    };
  }, [enabled, modelIdentity, publishLoading, requestEpoch]);

  return { voicesByModelKey, failedKeys, loadingKeys, retryFailed };
}
