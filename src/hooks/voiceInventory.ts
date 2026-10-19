import type { VoiceInfo } from "@/bindings";

export const VOICE_INVENTORY_LOAD_CONCURRENCY = 2;
export const VOICE_INVENTORY_ATTEMPTS = 2;

export function voiceModelKey(
  providerId: string,
  modelId: string | null,
): string {
  return `${providerId}::${modelId ?? ""}`;
}

/** A failed enumeration retries once. A second failure stays attached to the model. */
export function nextVoiceLoadAttempt(
  completedAttempts: number,
): "retry" | "failed" {
  return completedAttempts + 1 < VOICE_INVENTORY_ATTEMPTS ? "retry" : "failed";
}

export function rememberVoiceLoad(
  voicesByModelKey: ReadonlyMap<string, VoiceInfo[]>,
  key: string,
  voices: readonly VoiceInfo[],
): Map<string, VoiceInfo[]> {
  const next = new Map(voicesByModelKey);
  next.set(key, [...voices]);
  return next;
}

export function rememberVoiceLoadFailure(
  failedKeys: ReadonlySet<string>,
  key: string,
): Set<string> {
  if (failedKeys.has(key)) return new Set(failedKeys);
  const next = new Set(failedKeys);
  next.add(key);
  return next;
}

export function clearVoiceLoadFailures(
  failedKeys: ReadonlySet<string>,
): Set<string> | null {
  return failedKeys.size === 0 ? null : new Set();
}
