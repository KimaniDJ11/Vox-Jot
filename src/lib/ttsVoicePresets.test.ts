import { describe, expect, it, vi } from "vitest";

const { invokeMock } = vi.hoisted(() => ({
  invokeMock: vi.fn(),
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeMock,
}));

import {
  createTtsVoicePreset,
  materializeTtsCatalogVoice,
  deleteTtsVoicePreset,
  previewTtsVoicePreset,
} from "@/lib/ttsVoicePresets";

const presetInput = {
  label: "Warm narrator",
  provider_id: "kokoro",
  model_id: "kokoro-v1",
  voice_id: "af_heart",
  tuning: {
    tempo_rate: 1,
    expressiveness: 0.5,
    exaggeration: 0.1,
    randomness: 0.2,
    guidance: 0.3,
    stability: 0.7,
    repetition_penalty: 1,
  },
};

describe("ttsVoicePresets", () => {
  it("invokes TTS preset commands with the expected payloads", async () => {
    invokeMock.mockResolvedValueOnce({ id: "preset-2" });

    await expect(createTtsVoicePreset(presetInput)).resolves.toEqual({
      id: "preset-2",
    });

    expect(invokeMock).toHaveBeenNthCalledWith(1, "create_tts_voice_preset", {
      input: presetInput,
    });
  });

  it("normalizes string and message-style invoke errors", async () => {
    invokeMock.mockRejectedValueOnce("preset preview failed");
    invokeMock.mockRejectedValueOnce({ message: "engine bootstrap failed" });

    await expect(previewTtsVoicePreset("preset-1")).rejects.toThrow(
      "preset preview failed",
    );
    await expect(previewTtsVoicePreset("preset-1")).rejects.toThrow(
      "engine bootstrap failed",
    );
  });

  it("falls back to serializing unknown invoke errors", async () => {
    invokeMock.mockRejectedValueOnce({ code: "E_DELETE", retryable: false });

    await expect(deleteTtsVoicePreset("preset-1")).rejects.toThrow(
      JSON.stringify({ code: "E_DELETE", retryable: false }),
    );
  });
});

it("materializes a catalog selection through the native owner without frontend tuning or activation", async () => {
  const selection = {
    provider_id: "system_builtin",
    model_id: "system-default",
    voice_id: "ava",
    model_label_snapshot: "System Voices",
    voice_label_snapshot: "Ava",
    locale_snapshot: "en-US",
  };
  invokeMock.mockResolvedValueOnce({ id: "native-preset" });
  await expect(materializeTtsCatalogVoice(selection)).resolves.toEqual({
    id: "native-preset",
  });
  expect(invokeMock).toHaveBeenCalledWith("materialize_tts_catalog_voice", {
    selection,
  });
});

it("keeps failed materialization retryable with the same canonical selection", async () => {
  const selection = {
    provider_id: "system_builtin",
    model_id: "system-default",
    voice_id: null,
  };
  invokeMock
    .mockRejectedValueOnce("Could not save that voice")
    .mockResolvedValueOnce({ id: "reused-native-preset" });
  await expect(materializeTtsCatalogVoice(selection)).rejects.toThrow(
    "Could not save that voice",
  );
  await expect(materializeTtsCatalogVoice(selection)).resolves.toEqual({
    id: "reused-native-preset",
  });
});
