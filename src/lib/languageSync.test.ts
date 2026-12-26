import { describe, expect, it } from "vitest";
import type { VoiceInfo } from "@/bindings";
import type {
  CatalogModelDescriptor,
  ModelPlatformOverview,
} from "@/lib/modelPlatform";
import {
  appLanguageToSttLanguage,
  appLanguageToTtsTarget,
  modelSupportsLanguage,
  pickTtsModelForLanguage,
  pickTtsVoiceForLanguage,
  voiceMatchesLanguage,
} from "@/lib/languageSync";

const baseRuntime = {
  id: "runtime",
  label: "Runtime",
  engine_family: "local",
  auto_routed: false,
};

const baseCapabilities = {
  downloadable: true,
  loadable: true,
  local_only: true,
  supports_translation: false,
  supports_streaming: false,
  supports_voice_cloning: false,
  supports_instruction_prompt: false,
  supports_inline_tags: false,
};

const baseDeliverySupport = {
  expressiveness_mode: "unsupported" as const,
  advanced_controls: [],
};

const createModel = (
  overrides: Partial<CatalogModelDescriptor> = {},
): CatalogModelDescriptor => ({
  id: "model",
  provider_id: "kokoro",
  domain: "tts",
  source_kind: "builtin",
  label: "Model",
  description: "Model description",
  installed: true,
  selected: false,
  active: false,
  runnable: true,
  downloadable: true,
  source_label: "Built in",
  source_url: null,
  runtime: baseRuntime,
  license_label: null,
  locale: null,
  supported_languages: [],
  readiness_status: "ready",
  readiness_issues: [],
  capabilities: baseCapabilities,
  delivery_support: baseDeliverySupport,
  ...overrides,
});

const createOverview = (
  models: CatalogModelDescriptor[],
  currentProviderId: string | null = null,
  currentModelId: string | null = null,
): ModelPlatformOverview => ({
  stt: { providers: [], models: [] },
  llm: { providers: [], models: [] },
  tts: { providers: [], models },
  selection: {
    selected_stt_provider_id: null,
    selected_stt_model_id: null,
    selected_llm_provider_id: null,
    selected_llm_model_id: null,
    selected_tts_provider_id: currentProviderId,
    selected_tts_model_id: currentModelId,
    selected_tts_voice_id: null,
    selected_tts_profile_id: null,
    active_tts_provider_id: null,
    active_tts_model_id: null,
  },
});

const createVoice = (overrides: Partial<VoiceInfo> = {}): VoiceInfo =>
  ({
    id: "voice",
    label: "Voice",
    locale: "en-US",
    engine: "kokoro",
    installed: true,
    available: true,
    ...overrides,
  }) as VoiceInfo;

describe("languageSync", () => {
  it("normalizes app language into STT and TTS targets", () => {
    expect(appLanguageToSttLanguage(undefined)).toBe("auto");
    expect(appLanguageToSttLanguage(" zh ")).toBe("zh-Hans");
    expect(appLanguageToSttLanguage("zh-TW")).toBe("zh-Hant");
    expect(appLanguageToSttLanguage("EN-us")).toBe("en");

    expect(appLanguageToTtsTarget(undefined)).toBe("en");
    expect(appLanguageToTtsTarget("zh")).toBe("zh");
    expect(appLanguageToTtsTarget("zh-TW")).toBe("zh");
    expect(appLanguageToTtsTarget("FR-ca")).toBe("fr");
  });

  it("checks model language support from supported languages or locale", () => {
    expect(
      modelSupportsLanguage(
        createModel({ supported_languages: ["en-US"] }),
        "en",
      ),
    ).toBe(true);
    expect(
      modelSupportsLanguage(
        createModel({ supported_languages: [], locale: "zh-CN" }),
        "zh",
      ),
    ).toBe(true);
    expect(
      modelSupportsLanguage(createModel({ supported_languages: ["fr"] }), "de"),
    ).toBe(false);
    expect(modelSupportsLanguage(null, "en")).toBe(false);
  });

  it("preserves a compatible current TTS model during automatic sync", () => {
    const currentModel = createModel({
      id: "current-model",
      provider_id: "xtts",
      supported_languages: ["fr-FR"],
    });
    const overview = createOverview(
      [currentModel, createModel({ id: "fallback", provider_id: "kokoro" })],
      "xtts",
      "current-model",
    );

    expect(pickTtsModelForLanguage(overview, "fr", "auto")).toBe(currentModel);
  });

  it("prefers higher-ranked runnable models and ignores excluded providers", () => {
    const xttsModel = createModel({
      id: "xtts-fr",
      provider_id: "xtts",
      supported_languages: ["fr"],
    });
    const openvoiceModel = createModel({
      id: "openvoice-fr",
      provider_id: "openvoice",
      supported_languages: ["fr"],
    });
    const excludedModel = createModel({
      id: "qwen3-fr",
      provider_id: "qwen3_native",
      supported_languages: ["fr"],
    });
    const localeFallback = createModel({
      id: "kokoro-fr",
      provider_id: "kokoro",
      supported_languages: [],
      locale: "fr-CA",
    });

    const overview = createOverview([
      excludedModel,
      xttsModel,
      openvoiceModel,
      localeFallback,
    ]);

    expect(pickTtsModelForLanguage(overview, "fr", "manual")).toBe(
      openvoiceModel,
    );
  });

  it("matches voices by language and preserves a compatible current voice", () => {
    const currentVoice = createVoice({ id: "voice-fr", locale: "fr-FR" });
    const otherVoice = createVoice({ id: "voice-en", locale: "en-US" });

    expect(voiceMatchesLanguage(currentVoice, "fr")).toBe(true);
    expect(voiceMatchesLanguage(otherVoice, "fr")).toBe(false);
    expect(
      pickTtsVoiceForLanguage({
        voices: [otherVoice, currentVoice],
        providerId: "kokoro",
        targetLanguage: "fr",
        currentVoiceId: "voice-fr",
        preserveCurrentVoice: true,
      }),
    ).toBe(currentVoice);
  });

  it("prefers provider defaults and fallback samples when choosing voices", () => {
    const kokoroDefault = createVoice({ id: "af_heart", locale: "en-US" });
    const kokoroOther = createVoice({ id: "bf_alice", locale: "en-US" });
    const xttsFallback = createVoice({ id: "sample:zh-cn", locale: null });

    expect(
      pickTtsVoiceForLanguage({
        voices: [kokoroOther, kokoroDefault],
        providerId: "kokoro",
        targetLanguage: "en",
      }),
    ).toBe(kokoroDefault);

    expect(
      pickTtsVoiceForLanguage({
        voices: [xttsFallback],
        providerId: "xtts",
        targetLanguage: "zh",
      }),
    ).toBe(xttsFallback);
  });
});
