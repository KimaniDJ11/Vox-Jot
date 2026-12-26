import type {
  CatalogModelDescriptor,
  TtsAdvancedControlDescriptor,
} from "@/lib/modelPlatform";
import type { TtsVoiceTuningSettings } from "@/lib/ttsVoicePresets";

export function tuningNumberLabel(
  control: TtsAdvancedControlDescriptor | undefined,
  fallbackLabel: string,
) {
  return control?.label ?? fallbackLabel;
}

export function tuningDescription(
  control: TtsAdvancedControlDescriptor | undefined,
  fallbackDescription: string,
) {
  return control?.description ?? fallbackDescription;
}

const EMPTY_CONTROLS: TtsAdvancedControlDescriptor[] = [];

/** An absent native declaration means unsupported, regardless of labels/IDs. */
export function resolvedTuningControlsForModel(
  model: CatalogModelDescriptor | null | undefined,
) {
  return model?.delivery_support.advanced_controls ?? EMPTY_CONTROLS;
}

export function modelHasTuningControls(model: CatalogModelDescriptor) {
  return (
    resolvedTuningControlsForModel(model).length > 0 ||
    (model.delivery_support.expressiveness_mode ?? "unsupported") !==
      "unsupported"
  );
}

export const DIRECT_TUNING_CONTROL_IDS = new Set([
  "tempo_rate",
  "speed",
  "expressiveness",
  "exaggeration",
  "randomness",
  "guidance",
  "stability",
  "repetition_penalty",
  "style_instructions",
]);

export function tuningFallbackDefault(control: TtsAdvancedControlDescriptor) {
  switch (control.id) {
    case "tempo_rate":
    case "speed":
      return 1;
    case "randomness":
      return 0.7;
    case "top_p":
      return 0.8;
    case "top_k":
      return 50;
    case "min_p":
      return 0.05;
    case "cfg_weight":
    case "guidance":
      return 0.5;
    case "sdp_ratio":
      return 0.2;
    case "noise_scale":
      return 0.6;
    case "noise_scale_w":
      return 0.8;
    case "tau":
      return 0.3;
    case "repetition_penalty":
      return 1.2;
    default:
      return control.min ?? 0.5;
  }
}

export function tuningNumberDefault(
  control: TtsAdvancedControlDescriptor,
  fallback: number,
) {
  return control.default_value?.kind === "number" &&
    control.default_value.value !== null
    ? control.default_value.value
    : fallback;
}

export function tuningNumberValue(
  tuning: TtsVoiceTuningSettings,
  control: TtsAdvancedControlDescriptor,
) {
  switch (control.id) {
    case "tempo_rate":
    case "speed":
      return tuning.tempo_rate ?? tuningNumberDefault(control, 1);
    case "expressiveness":
      return tuning.expressiveness ?? tuningNumberDefault(control, 0.5);
    case "exaggeration":
      return tuning.exaggeration ?? tuningNumberDefault(control, 0.5);
    case "randomness":
      return tuning.randomness ?? tuningNumberDefault(control, 0.7);
    case "guidance":
      return tuning.guidance ?? tuningNumberDefault(control, 0.5);
    case "stability":
      return tuning.stability ?? tuningNumberDefault(control, 0.5);
    case "repetition_penalty":
      return tuning.repetition_penalty ?? tuningNumberDefault(control, 1.2);
    default: {
      const override = tuning.advanced_overrides?.[control.id];
      return override?.kind === "number"
        ? override.value
        : tuningNumberDefault(control, tuningFallbackDefault(control));
    }
  }
}

export function tuningNumberPatch(
  tuning: TtsVoiceTuningSettings,
  control: TtsAdvancedControlDescriptor,
  value: number,
): Partial<TtsVoiceTuningSettings> {
  switch (control.id) {
    case "tempo_rate":
    case "speed":
      return { tempo_rate: value };
    case "expressiveness":
      return { expressiveness: value };
    case "exaggeration":
      return { exaggeration: value };
    case "randomness":
      return { randomness: value };
    case "guidance":
      return { guidance: value };
    case "stability":
      return { stability: value };
    case "repetition_penalty":
      return { repetition_penalty: value };
    default:
      return {
        advanced_overrides: {
          ...(tuning.advanced_overrides ?? {}),
          [control.id]: { kind: "number", value },
        },
      };
  }
}

export function tuningFormatValue(control: TtsAdvancedControlDescriptor) {
  if (
    control.unit === "x" ||
    control.id === "tempo_rate" ||
    control.id === "speed"
  ) {
    return (value: number) => `${value.toFixed(2)}x`;
  }
  if (
    control.id.includes("top_p") ||
    control.id.includes("min_p") ||
    control.id === "randomness" ||
    control.id === "guidance" ||
    control.id === "cfg_weight" ||
    control.id === "sdp_ratio" ||
    control.id === "noise_scale" ||
    control.id === "noise_scale_w" ||
    control.id === "tau" ||
    control.id === "expressiveness" ||
    control.id === "exaggeration" ||
    control.id === "stability"
  ) {
    return (value: number) => `${Math.round(value * 100)}%`;
  }
  if (control.id.includes("top_k") || control.id.includes("tokens")) {
    return (value: number) => `${Math.round(value)}`;
  }
  if (control.id.includes("steps")) {
    return (value: number) => `${Math.round(value)}`;
  }
  return (value: number) => value.toFixed(2);
}

export function tuningRangeHint(control: TtsAdvancedControlDescriptor) {
  switch (control.id) {
    case "tempo_rate":
    case "speed":
      return { left: "Slower", right: "Faster" };
    case "expressiveness":
      return { left: "Calm", right: "Vivid" };
    case "exaggeration":
      return { left: "Subtle", right: "Pushed" };
    case "randomness":
      return { left: "Predictable", right: "Varied" };
    case "guidance":
    case "cfg_weight":
      return { left: "Loose", right: "On-style" };
    case "stability":
      return { left: "Loose", right: "Steady" };
    case "repetition_penalty":
      return { left: "Light", right: "Strong" };
    case "top_p":
    case "min_p":
      return { left: "Focused", right: "Open" };
    case "top_k":
      return { left: "Narrow", right: "Wide" };
    case "quality_steps":
      return { left: "Faster", right: "Higher quality" };
    default:
      return undefined;
  }
}
