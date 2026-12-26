import { describe, expect, it } from "vitest";
import contract from "../../../../../test-data/contracts/tts-controls.json";
import type {
  CatalogModelDescriptor,
  TtsAdvancedControlDescriptor,
  TtsDeliverySupport,
} from "@/lib/modelPlatform";
import {
  modelHasTuningControls,
  resolvedTuningControlsForModel,
  tuningNumberDefault,
  tuningNumberPatch,
} from "./tuningControls";

import { defaultVoiceTuning } from "./utils";

const nativeModels = contract.models as Array<
  Pick<CatalogModelDescriptor, "id" | "provider_id" | "delivery_support">
>;

function model(
  providerId: string,
  modelId: string,
  support: TtsDeliverySupport = {
    expressiveness_mode: "unsupported",
    advanced_controls: [],
  },
): CatalogModelDescriptor {
  return {
    id: modelId,
    provider_id: providerId,
    domain: "tts",
    source_kind: "runtime",
    label: "Kokoro Chatterbox Supertonic Qwen",
    description: "Labels and aliases cannot grant controls.",
    installed: true,
    selected: false,
    active: false,
    runnable: true,
    downloadable: true,
    source_label: "Test",
    source_url: null,
    runtime: {
      id: providerId,
      label: providerId,
      engine_family: "xtts",
      auto_routed: true,
    },
    license_label: null,
    locale: "en",
    supported_languages: ["en"],
    readiness_status: "ready",
    readiness_issues: [],
    capabilities: {
      downloadable: true,
      loadable: true,
      local_only: true,
      supports_translation: false,
      supports_streaming: false,
      supports_voice_cloning: false,
      supports_instruction_prompt: true,
      supports_inline_tags: false,
    },
    delivery_support: support,
  };
}

function canonical(id: string) {
  const native = nativeModels.find((entry) => entry.id === id)!;
  expect(native).toBeDefined();
  return model(native.provider_id, native.id, native.delivery_support);
}

describe("native tuning control contract", () => {
  it("preserves native Qwen and Supertonic controls without frontend supplementation", () => {
    const qwen = nativeModels.find(
      (entry) => entry.provider_id === "mlx_qwen3tts",
    )!;
    expect(
      resolvedTuningControlsForModel(
        model(qwen.provider_id, qwen.id, qwen.delivery_support),
      ).map((control) => control.id),
    ).toEqual([
      "tempo_rate",
      "randomness",
      "repetition_penalty",
      "top_p",
      "top_k",
      "style_instructions",
    ]);
    expect(resolvedTuningControlsForModel(canonical("supertonic-3"))).toEqual([
      expect.objectContaining({
        id: "tempo_rate",
        min: expect.closeTo(0.7),
        max: 2,
        default_value: { kind: "number", value: expect.closeTo(1.05) },
      }),
      expect.objectContaining({
        id: "quality_steps",
        min: 1,
        max: 12,
        default_value: { kind: "number", value: 5 },
      }),
    ]);
  });

  it("treats an empty native declaration as unsupported for every generated canonical model", () => {
    for (const native of nativeModels) {
      const denied = model(native.provider_id, native.id);
      expect(resolvedTuningControlsForModel(denied)).toEqual([]);
      expect(modelHasTuningControls(denied)).toBe(false);
    }
  });

  it("never adds controls or instructions from an imported alias, descriptive label or capability flag", () => {
    for (const provider of [
      "local_sidecar_api",
      "system_builtin",
      "sherpa_pack",
      "mlx_qwen3tts",
      "chatterbox",
    ]) {
      expect(
        resolvedTuningControlsForModel(model(provider, "foreign-alias")),
      ).toEqual([]);
    }
    expect(resolvedTuningControlsForModel(null)).toEqual([]);
    expect(resolvedTuningControlsForModel(undefined)).toBe(
      resolvedTuningControlsForModel(null),
    );
  });

  it("retains declared control order, custom labels and reference identity", () => {
    const source = canonical("chatterbox-turbo");
    const declared = source.delivery_support.advanced_controls
      .slice()
      .reverse();
    source.delivery_support.advanced_controls = declared;
    expect(resolvedTuningControlsForModel(source)).toBe(declared);
    expect(declared.map((control) => control.id)).toEqual([
      "top_k",
      "top_p",
      "repetition_penalty",
      "randomness",
    ]);
  });

  it("writes Exaggeration to the flat field consumed by native synthesis and handles nullable native defaults", () => {
    const control = canonical(
      "chatterbox",
    ).delivery_support.advanced_controls.find(
      (entry) => entry.id === "exaggeration",
    )!;
    expect(tuningNumberPatch(defaultVoiceTuning(), control, 1.15)).toEqual({
      exaggeration: 1.15,
    });
    const nullable: TtsAdvancedControlDescriptor = {
      ...control,
      default_value: { kind: "number", value: null },
    };
    expect(tuningNumberDefault(nullable, 0.5)).toBe(0.5);
  });
});
