import { expect, it } from "vitest";
import {
  buildVoiceArchitectDraftFromPreset,
  getCachedVoiceArchitectDraft,
  saveVoiceArchitectDraft,
  voiceArchitectSourceKey,
} from "./draftStorage";
import { defaultVoiceTuning } from "./utils";

it("retains an unsaved target while its canonical source is unchanged and fences a new model under the same preset ID", () => {
  const voice = {
    id: "default",
    label: "Default",
    provider_id: "mlx_chatterbox",
    model_id: "chatterbox",
    tuning: defaultVoiceTuning(),
  };
  const draft = buildVoiceArchitectDraftFromPreset(voice);
  draft.providerId = "mlx_kokoro";
  draft.modelId = "kokoro-82m";
  draft.tuning.tempo_rate = 1.4;
  saveVoiceArchitectDraft(draft);
  expect(getCachedVoiceArchitectDraft()?.sourceKey).toBe(
    voiceArchitectSourceKey(voice),
  );
  expect(getCachedVoiceArchitectDraft()?.modelId).toBe("kokoro-82m");
  const replacement = { ...voice, model_id: "another-canonical-model" };
  expect(getCachedVoiceArchitectDraft()?.sourceKey).not.toBe(
    voiceArchitectSourceKey(replacement),
  );
  const next = buildVoiceArchitectDraftFromPreset(replacement);
  expect(next.modelId).toBe("another-canonical-model");
  expect(next.tuning.tempo_rate).toBe(1);
});
