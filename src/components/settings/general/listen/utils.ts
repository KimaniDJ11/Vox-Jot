import ttsInstallations from "@/lib/ttsInstallations.generated.json";
import type { useTranslation } from "react-i18next";
import type { ArtifactProgress } from "@/bindings";
import { canPrepareTtsModel } from "@/lib/modelPlatform";
import type {
  CatalogModelDescriptor,
  ProviderDescriptor,
} from "@/lib/modelPlatform";
import type {
  TtsVoicePreset,
  TtsVoicePresetInput,
  TtsVoiceTuningSettings,
} from "@/lib/ttsVoicePresets";
import type { TtsVoiceProfileDescriptor } from "@/lib/ttsVoiceProfiles";

export const HIDDEN_TTS_PROVIDER_IDS = new Set<string>();
const ttsInstallationKeys: Record<
  string,
  Record<string, string>
> = ttsInstallations.installations;

/** Runtime API models still need distinct disposable view keys. Only the
 * generated native manifest grants an app-managed installation identity. */
export function ttsModelKey(
  model: Pick<CatalogModelDescriptor, "provider_id" | "id">,
): string {
  const entries = Object.prototype.hasOwnProperty.call(
    ttsInstallationKeys,
    model.provider_id,
  )
    ? ttsInstallationKeys[model.provider_id]
    : null;
  return entries && Object.prototype.hasOwnProperty.call(entries, model.id)
    ? entries[model.id]
    : JSON.stringify([model.provider_id, model.id]);
}

/** Local pending/error view state uses the same generated native event shape. */
export function ttsInstallProgress(
  modelId: string,
  phase: string,
  error: string | null = null,
): ArtifactProgress {
  return {
    domain: "tts",
    artifact_id: modelId,
    phase,
    error,
    file: null,
    file_index: null,
    file_count: null,
    downloaded_bytes: 0,
    total_bytes: 0,
    percentage: 0,
  };
}

export const DEFAULT_TTS_PREVIEW_TEXT =
  "After the rain, Mina laughed softly, then whispered, 'Wait - did you hear that?' The room grew quiet, warm, and full of wonder.";

const TTS_PREVIEW_TEXT_BY_LANGUAGE: Record<string, string> = {
  de: "Nach dem Regen lachte Mina leise und flüsterte: „Warte, hast du das gehört?“ Der Raum wurde still, warm und voller Staunen.",
  en: DEFAULT_TTS_PREVIEW_TEXT,
  es: "Después de la lluvia, Mina rió suavemente y susurró: «Espera, ¿oíste eso?» La habitación quedó tranquila, cálida y llena de asombro.",
  fr: "Après la pluie, Mina rit doucement, puis murmura : « Attends, tu as entendu ? » La pièce devint calme, chaleureuse et pleine de merveille.",
  it: "Dopo la pioggia, Mina rise piano, poi sussurrò: «Aspetta, l'hai sentito?» La stanza diventò silenziosa, calda e piena di meraviglia.",
  ja: "雨上がりにミナはそっと笑い、それから「待って、今の聞こえた？」とささやきました。部屋は静かで、温かく、不思議な空気に満ちていました。",
  ko: "비가 그친 뒤, 미나는 부드럽게 웃고는 '잠깐, 방금 들었어?' 하고 속삭였습니다. 방 안은 조용하고 따뜻한 놀라움으로 가득했습니다.",
  nl: "Na de regen lachte Mina zacht en fluisterde: 'Wacht, hoorde je dat?' De kamer werd stil, warm en vol verwondering.",
  pt: "Depois da chuva, Mina riu baixinho e sussurrou: 'Espera, você ouviu isso?' A sala ficou calma, quente e cheia de encanto.",
  zh: "雨后，米娜轻轻笑了笑，然后低声说：“等等，你听见了吗？”房间安静下来，温暖而充满惊奇。",
};

export function ttsPreviewSampleForLocale(locale?: string | null) {
  const language = locale?.trim().split(/[-_]/)[0]?.toLowerCase();
  if (!language || language === "mul") {
    return DEFAULT_TTS_PREVIEW_TEXT;
  }
  return TTS_PREVIEW_TEXT_BY_LANGUAGE[language] ?? DEFAULT_TTS_PREVIEW_TEXT;
}

export const TTS_MODEL_SIZE_HINTS: Record<string, string> = {
  openvoice: "~1.6 GB",
  "iriedinamik/openvoice": "~1.6 GB",
  chatterbox: "~3.0 GB",
  "resembleai/chatterbox": "~3.0 GB",
  "mlx-community/chatterbox-fp16": "~3.0 GB",
  "chatterbox-turbo": "~4.1 GB",
  "resembleai/chatterbox-turbo": "~4.1 GB",
  "chatterbox-multilingual": "~6.5 GB",
  "kokoro-82m-v1.0": "~350 MB",
  "kokoro-82m": "~350 MB",
  "iriedinamik/kokoro": "~350 MB",
  "mlx-community/kokoro-82m-bf16": "~372 MB",
  "xtts-v2": "~1.9 GB",
  "coqui/xtts-v2": "~1.9 GB",
  "lfm2-5-audio-1-5b-q4-0": "~1.0 GB",
  "vibevoice-realtime-0-5b": "~1.1 GB",
  "qwen3-0.6b-base": "~1.2 GB",
  "qwen/qwen3-tts-12hz-0.6b-base": "~1.2 GB",
  "supertonic-3": "~385 MB",
  "tts-sherpa-en-us-lessac-medium": "~60 MB",
  "tts-sherpa-en-us-amy-medium": "~65 MB",
  "tts-sherpa-en-gb-alan-medium": "~65 MB",
  "tts-sherpa-de-de-thorsten-medium": "~65 MB",
  "tts-sherpa-es-es-davefx-medium": "~65 MB",
  "tts-sherpa-fr-fr-siwis-medium": "~65 MB",
  "tts-sherpa-it-it-paola-medium": "~65 MB",
  "tts-sherpa-pt-br-faber-medium": "~65 MB",
  "tts-sherpa-zh-cn-melo": "~120 MB",
  "qwen3-tts-0.6b-4bit": "~450 MB",
  "mlx-community/qwen3-tts-12hz-0.6b-base-4bit": "~1.6 GB",
  "qwen3-tts-1.7b": "~3.4 GB",
  "mlx-community/qwen3-tts-12hz-1.7b-voicedesign-bf16": "~4.2 GB",
  "qwen3-tts-1.7b-base-8bit": "~2.3 GB",
  "mlx-community/qwen3-tts-12hz-1.7b-base-8bit": "~2.9 GB",
  "dia-1.6b": "~3.2 GB",
  "mlx-community/dia-1.6b-fp16": "~3.2 GB",
  "dia-1.6b-4bit": "~3.0 GB",
  "mlx-community/dia-1.6b-4bit": "~3.0 GB",
  "csm-1b": "~2.0 GB",
  "mlx-community/csm-1b": "~2.0 GB",
  "csm-1b-8bit": "~1.6 GB",
  "mlx-community/csm-1b-8bit": "~1.6 GB",
  "spark-tts-0.5b": "~1.0 GB",
  "mlx-community/spark-tts-0.5b-bf16": "~1.0 GB",
  "spark-tts-0.5b-4-6bit": "~2.1 GB",
  "mlx-community/spark-tts-0.5b-4-6bit": "~2.1 GB",
  "outetts-1b-4bit": "~700 MB",
  "mlx-community/llama-outetts-1.0-1b-4bit": "~689 MB",
  "ming-omni-0.5b": "~500 MB",
  "mlx-community/ming-omni-tts-0.5b-4bit": "~500 MB",
  "kugel-audio-7b": "~14 GB",
  "kugelaudio/kugelaudio-0-open": "~14 GB",
  "bark-small": "~1.5 GB",
  "mlx-community/bark-small": "~1.5 GB",
  "breeze-tts-2-4bit": "~2.8 GB",
  "mlx-community/breeze-tts-2-mlx-4bit": "~2.8 GB",
  "breeze-tts-2-bf16": "~7.1 GB",
  "mlx-community/breeze-tts-2-mlx": "~7.1 GB",
  "fish-audio-s2-pro": "~4.0 GB",
  "mlx-community/fish-audio-s2-pro-bf16": "~4.0 GB",
  "fish-audio-s2-pro-8bit": "~6.3 GB",
  "mlx-community/fish-audio-s2-pro-8bit": "~6.3 GB",
  "kitten-tts-nano-0.8": "~62 MB",
  "mlx-community/kitten-tts-nano-0.8": "~62 MB",
  "kitten-tts-micro-0.8": "~257 MB",
  "mlx-community/kitten-tts-micro-0.8": "~257 MB",
  "kitten-tts-mini-0.8": "~555 MB",
  "mlx-community/kitten-tts-mini-0.8": "~555 MB",
  "miso-tts-8bit": "~16.4 GB",
  "mlx-community/misolabs-misotts-8bit": "~16.4 GB",
  "miso-tts-bf16": "~30.5 GB",
  "mlx-community/misolabs-misotts-bf16": "~30.5 GB",
  "lfm2-5-audio-1-5b": "~3.0 GB",
  "mlx-community/lfm2.5-audio-1.5b-bf16": "~3.0 GB",
  "pocket-tts": "~1.0 GB",
  "mlx-community/pocket-tts": "~229 MB",
  "pocket-tts-4bit": "~500 MB",
  "mlx-community/pocket-tts-4bit": "~500 MB",
  "pocket-tts-8bit": "~900 MB",
  "mlx-community/pocket-tts-8bit": "~900 MB",
  "voxcpm2-4bit": "~2.5 GB",
  "mlx-community/voxcpm2-4bit": "~2.5 GB",
  "voxcpm2-8bit": "~3.0 GB",
  "mlx-community/voxcpm2-8bit": "~3.0 GB",
  "voxcpm2-bf16": "~4.6 GB",
  "mlx-community/voxcpm2-bf16": "~4.6 GB",
  "voxtral-tts-4b": "~8.0 GB",
  "mlx-community/voxtral-4b-tts-2603-mlx-bf16": "~8.0 GB",
  "voxtral-tts-4b-4bit": "~2.4 GB",
  "mlx-community/voxtral-4b-tts-2603-mlx-4bit": "~2.4 GB",
  "longcat-audiodit-1b-4bit": "~1.3 GB",
  "mlx-community/longcat-audiodit-1b-4bit": "~1.3 GB",
  "longcat-audiodit-1b-bf16": "~5.3 GB",
  "mlx-community/longcat-audiodit-1b-bf16": "~5.3 GB",
  "longcat-audiodit-3-5b-4bit": "~2.7 GB",
  "mlx-community/longcat-audiodit-3.5b-4bit": "~2.7 GB",
  "soprano-80m-4bit": "~57 MB",
  "mlx-community/soprano-80m-4bit": "~57 MB",
  "soprano-1-1-80m-bf16": "~271 MB",
  "mlx-community/soprano-1.1-80m-bf16": "~271 MB",
  "melotts-english": "~616 MB",
  "mlx-community/melotts-english-mlx": "~616 MB",
  "higgs-audio-v2-3b-q6": "~4.4 GB",
  "mlx-community/higgs-audio-v2-3b-mlx-q6": "~4.4 GB",
  "higgs-audio-v2-3b-q8": "~5.8 GB",
  "mlx-community/higgs-audio-v2-3b-mlx-q8": "~5.8 GB",
  "moss-tts-nano-100m": "~272 MB",
  "mlx-community/moss-tts-nano-100m": "~272 MB",
  "irodori-tts-500m-v2-4bit": "~849 MB",
  "mlx-community/irodori-tts-500m-v2-4bit": "~849 MB",
  "indextts-1-5": "~1.3 GB",
  "mlx-community/indextts-1.5": "~1.3 GB",
  omnivoice: "~3.0 GB",
  "k2-fsa/omnivoice": "~3.0 GB",
  "vibevoice-realtime-0-5b-4bit-mlx": "~699 MB",
  "mlx-community/vibevoice-realtime-0.5b-4bit": "~699 MB",
  "orpheus-3b-0.1-ft-4bit": "~1.8 GB",
  "mlx-community/orpheus-3b-0.1-ft-4bit": "~1.8 GB",
  zonos2: "~15.4 GB",
  "mlx-community/zyphra-zonos2": "~15.4 GB",
  "tada-1b": "~2.0 GB",
  "tada-3b-ml": "~6.0 GB",
  "rhasspy/piper-voices": "~3.5 GB",
  "microsoft/speecht5_tts": "~1.1 GB",
  "onnx-community/kokoro-82m-v1.0-onnx": "~350 MB",
  "hexgrad/kokoro-82m": "~350 MB",
  "parler-tts/parler-tts-mini-v1.1": "~2.4 GB",
  "parler-tts/parler-tts-mini-multilingual-v1.1": "~2.4 GB",
  "outeai/outetts-0.3-1b": "~2.0 GB",
  "outeai/outetts-0.3-1b-gguf": "~0.8 GB",
  "swivid/f5-tts": "~3.0 GB",
  "iriedinamik/microsoft_vibevoice-realtime-0.5b": "~1.1 GB",
  "iriedinamik/microsoft-vibevoice-realtime-0.5b": "~1.1 GB",
  "supertone/supertonic-3": "~385 MB",
};

export function scoreCatalogModel(model: CatalogModelDescriptor): number {
  return (
    Number(model.active) * 16 +
    Number(model.selected) * 8 +
    Number(model.installed) * 4 +
    Number(model.runnable) * 2 +
    Number(model.source_kind === "runtime")
  );
}

export function dedupeCatalogModels(
  models: CatalogModelDescriptor[],
): CatalogModelDescriptor[] {
  const deduped = new Map<string, CatalogModelDescriptor>();

  for (const model of models) {
    const key = `${model.provider_id}::${model.id}`;
    const existing = deduped.get(key);
    if (!existing || scoreCatalogModel(model) > scoreCatalogModel(existing)) {
      deduped.set(key, model);
    }
  }

  return Array.from(deduped.values());
}

export function ttsProviderHasRenderableModel(
  provider: ProviderDescriptor,
  models: CatalogModelDescriptor[],
): boolean {
  return models.some(
    (model) =>
      model.provider_id === provider.id &&
      (model.installed || model.runnable || model.selected || model.active),
  );
}

export function renderableTtsProviders(
  providers: ProviderDescriptor[],
  models: CatalogModelDescriptor[],
): ProviderDescriptor[] {
  return providers.filter(
    (provider) =>
      provider.available || ttsProviderHasRenderableModel(provider, models),
  );
}

export function resolveVoiceModelSelection(
  models: CatalogModelDescriptor[],
  providerId: string,
  modelId: string,
): CatalogModelDescriptor | null {
  return (
    models.find(
      (model) => model.provider_id === providerId && model.id === modelId,
    ) ??
    models.find((model) => model.provider_id === providerId) ??
    models[0] ??
    null
  );
}

export function isDraftVoiceModelAvailable(model: CatalogModelDescriptor) {
  return canPrepareTtsModel(model);
}

export function emptyVoiceInventoryLabel(_providerId: string) {
  return "No preset voices";
}

export function localeLabel(locale: string | null | undefined) {
  return locale ? ` (${locale})` : "";
}

export function sourceKindLabel(
  sourceKind: CatalogModelDescriptor["source_kind"],
) {
  return sourceKind === "runtime" ? "Runtime" : "Built-in";
}

export function formatLanguageAbbreviation(language: string) {
  const trimmed = language.trim();
  if (!trimmed) return language;
  return trimmed.split(/[-_]/)[0].slice(0, 3).toUpperCase();
}

export function getModelLanguageItems(model: CatalogModelDescriptor) {
  if (model.supported_languages.length === 0) {
    return model.locale ? [formatLanguageAbbreviation(model.locale)] : [];
  }
  return model.supported_languages.map(formatLanguageAbbreviation);
}

export function formatLanguageCoverage(model: CatalogModelDescriptor) {
  const languages = getModelLanguageItems(model);
  if (languages.length === 0) return "";
  if (languages.length === 1) return languages[0];
  return `${languages[0]}+${languages.length - 1}`;
}

export function ttsStorageSizeLabel(
  model: CatalogModelDescriptor,
  t: ReturnType<typeof useTranslation>["t"],
) {
  const normalizedId = model.id.toLowerCase();
  const normalizedLabel = model.label.toLowerCase();
  const sizeHint =
    TTS_MODEL_SIZE_HINTS[model.id] ??
    TTS_MODEL_SIZE_HINTS[normalizedId] ??
    TTS_MODEL_SIZE_HINTS[model.label] ??
    TTS_MODEL_SIZE_HINTS[normalizedLabel];

  if (sizeHint) {
    return sizeHint;
  }

  if (!model.downloadable) {
    return model.capabilities.local_only
      ? t("modelHub.chips.internalStorage", { defaultValue: "Internal" })
      : t("modelHub.chips.externalStorage", {
          defaultValue: "External storage",
        });
  }

  return t("modelHub.chips.sizeUnknown", { defaultValue: "Size unknown" });
}

export function ttsModelSupportsLanguage(
  model: CatalogModelDescriptor,
  languageCode: string,
) {
  if (model.supported_languages.includes(languageCode)) {
    return true;
  }

  return model.locale?.split(/[-_]/)[0] === languageCode;
}

export function defaultPresetInput(): TtsVoicePresetInput {
  return {
    label: "Default Voice",
    provider_id: "system_builtin",
    model_id: "system-default",
    voice_id: null,
    voice_profile_id: null,
    voice_label_snapshot: "System Voice",
    locale_snapshot: null,
    tuning: defaultVoiceTuning(),
  };
}

export function defaultVoiceTuning(): TtsVoiceTuningSettings {
  return {
    tempo_rate: 1,
    expressiveness: 0.5,
    exaggeration: 0.5,
    randomness: 0.7,
    guidance: 0.5,
    stability: 0.5,
    repetition_penalty: 1.2,
    style_instructions: null,
    advanced_overrides: {},
  };
}

export function normalizeVoiceTuningForCompare(tuning: TtsVoiceTuningSettings) {
  return {
    tempo_rate: tuning.tempo_rate,
    expressiveness: tuning.expressiveness,
    exaggeration: tuning.exaggeration,
    randomness: tuning.randomness,
    guidance: tuning.guidance,
    stability: tuning.stability,
    repetition_penalty: tuning.repetition_penalty,
    style_instructions: tuning.style_instructions?.trim() || null,
    advanced_overrides: Object.fromEntries(
      Object.entries(tuning.advanced_overrides ?? {})
        .filter(([, value]) => value !== undefined)
        .sort(([left], [right]) => left.localeCompare(right)),
    ),
  };
}

export function voiceTuningMatchesDefault(tuning: TtsVoiceTuningSettings) {
  return (
    JSON.stringify(normalizeVoiceTuningForCompare(tuning)) ===
    JSON.stringify(normalizeVoiceTuningForCompare(defaultVoiceTuning()))
  );
}

export function isTunedVoicePreset(
  preset: Pick<TtsVoicePreset | TtsVoicePresetInput, "tuning">,
) {
  return !voiceTuningMatchesDefault(preset.tuning);
}

export function profileSupportsModel(
  profile: TtsVoiceProfileDescriptor,
  model: CatalogModelDescriptor | null | undefined,
) {
  if (!profile || !model) return false;

  const providerCompatible =
    profile.compatible_provider_ids.length === 0 ||
    profile.compatible_provider_ids.includes(model.provider_id);
  const modelCompatible =
    profile.compatible_model_ids.length === 0 ||
    profile.compatible_model_ids.includes(model.id);

  return providerCompatible && modelCompatible;
}

export function cloneModelSelectionValue(
  model: CatalogModelDescriptor | null | undefined,
) {
  return model ? `${model.provider_id}::${model.id}` : "__none__";
}

export function basename(path: string): string {
  const parts = path.split(/[\\/]/);
  return parts[parts.length - 1] || path;
}

export function buildPresetInput(preset: TtsVoicePreset): TtsVoicePresetInput {
  return {
    label: preset.label,
    provider_id: preset.provider_id,
    model_id: preset.model_id,
    voice_id: preset.voice_id ?? null,
    voice_profile_id: preset.voice_profile_id ?? null,
    voice_label_snapshot: preset.voice_label_snapshot ?? null,
    locale_snapshot: preset.locale_snapshot ?? null,
    tuning: { ...preset.tuning },
  };
}

export function isVoiceFixedToModel(providerId: string) {
  return providerId === "sherpa_pack" || providerId === "qwen3_native";
}

export function isMlxProvider(providerId: string) {
  return providerId.startsWith("mlx_");
}

export function providerOptionContext(_provider: ProviderDescriptor) {
  return null;
}

export function modelOptionContext(_model: CatalogModelDescriptor) {
  return null;
}

export function formatSelectableLabel(label: string, detail: string | null) {
  if (!detail) return label;
  return `${label} (${detail})`;
}

export function previewPreparationMessage(model: CatalogModelDescriptor) {
  if (model.source_kind === "runtime") {
    return `Getting ${model.label} ready for first preview…`;
  }
  return `Preparing ${model.label} preview…`;
}

export function previewErrorMessage(
  error: unknown,
  model?: CatalogModelDescriptor | null,
  fallback = "Failed to preview voice preset",
) {
  const raw = error instanceof Error ? error.message : fallback;
  if (
    raw.startsWith("Speech runtime") ||
    raw.startsWith("MLX speech") ||
    raw.startsWith("MLX bridge")
  ) {
    return raw;
  }

  if (model?.source_kind === "runtime") {
    return `Preview failed while starting ${model.label}: ${raw}`;
  }
  if (model && isMlxProvider(model.provider_id)) {
    return `MLX preview failed: ${raw}`;
  }
  return `Preview failed: ${raw}`;
}

export function ttsHubModelCanRemove(model: CatalogModelDescriptor): boolean {
  if (!model.installed) return false;
  if (model.provider_id === "system_builtin") return false;
  if (model.storage_location === "external") return false;
  return true;
}
