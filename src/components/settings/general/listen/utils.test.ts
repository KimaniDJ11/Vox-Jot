import ttsInstallations from "@/lib/ttsInstallations.generated.json";
import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import type {
  CatalogModelDescriptor,
  ProviderDescriptor,
} from "@/lib/modelPlatform";
import {
  ttsModelKey,
  DEFAULT_TTS_PREVIEW_TEXT,
  TTS_MODEL_SIZE_HINTS,
  renderableTtsProviders,
  ttsHubModelCanRemove,
  ttsPreviewSampleForLocale,
  ttsStorageSizeLabel,
} from "./utils";

const t = ((_key: string, options?: { defaultValue?: string }) =>
  options?.defaultValue ?? "") as Parameters<typeof ttsStorageSizeLabel>[1];

const model = (
  patch: Partial<CatalogModelDescriptor>,
): CatalogModelDescriptor => ({
  id: "test-model",
  provider_id: "test-provider",
  domain: "tts",
  source_kind: "runtime",
  label: "Test Model",
  description: "",
  installed: true,
  selected: false,
  active: false,
  runnable: true,
  downloadable: true,
  source_label: "Test",
  source_url: null,
  runtime: {
    id: "test-provider",
    label: "Test Provider",
    engine_family: "test-provider",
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
    supports_instruction_prompt: false,
    supports_inline_tags: false,
  },
  delivery_support: {
    expressiveness_mode: "unsupported",
    advanced_controls: [],
  },
  ...patch,
});

const provider = (patch: Partial<ProviderDescriptor>): ProviderDescriptor => ({
  id: "test-provider",
  domain: "tts",
  source_kind: "runtime",
  label: "Test Provider",
  description: "",
  source_label: "Test",
  source_url: null,
  runtime: {
    id: "test-provider",
    label: "Test Provider",
    engine_family: "test-provider",
    auto_routed: true,
  },
  available: true,
  local_only: true,
  license_label: null,
  capabilities: {
    downloadable: true,
    loadable: true,
    local_only: true,
    supports_translation: false,
    supports_streaming: false,
    supports_voice_cloning: false,
    supports_instruction_prompt: false,
    supports_inline_tags: false,
  },
  ...patch,
});

describe("renderableTtsProviders", () => {
  it("keeps a provider renderable when its installed model is available but the provider flag is stale", () => {
    const providers = [
      provider({
        id: "supertonic",
        label: "Supertonic",
        available: false,
      }),
    ];
    const models = [
      model({
        id: "supertonic-3",
        provider_id: "supertonic",
        label: "Supertonic 3",
        installed: true,
        runnable: true,
      }),
    ];

    expect(renderableTtsProviders(providers, models)).toEqual(providers);
  });

  it("still hides unavailable providers that only have missing models", () => {
    const providers = [provider({ id: "missing-provider", available: false })];
    const models = [
      model({
        id: "missing-model",
        provider_id: "missing-provider",
        installed: false,
        runnable: false,
        selected: false,
        active: false,
      }),
    ];

    expect(renderableTtsProviders(providers, models)).toEqual([]);
  });
});

describe("ttsStorageSizeLabel", () => {
  it("shows the verified Supertonic 3 model size", () => {
    expect(
      ttsStorageSizeLabel(
        model({
          id: "supertonic-3",
          provider_id: "supertonic",
          label: "Supertonic 3",
        }),
        t,
      ),
    ).toBe("~385 MB");
  });

  it("labels non-downloadable local TTS models as internal", () => {
    expect(
      ttsStorageSizeLabel(
        model({
          id: "system-default",
          provider_id: "system_builtin",
          label: "System Voices",
          downloadable: false,
          capabilities: {
            ...model({}).capabilities,
            downloadable: false,
            local_only: true,
          },
        }),
        t,
      ),
    ).toBe("Internal");
  });

  it("covers every known TTS catalog model and Hugging Face alias", () => {
    const catalog = readFileSync(
      resolve(process.cwd(), "src-tauri/src/tts/catalog.rs"),
      "utf8",
    );
    const modelIds = [...catalog.matchAll(/^\s*model_id:\s*"([^"]+)",/gm)].map(
      (match) => match[1],
    );
    const hfAliases = [
      ...catalog.matchAll(/^\s*hf_(?:model|repo)_id:\s*(?:Some\()?"([^"]+)"/gm),
    ].map((match) => match[1].toLowerCase());
    const missing = [...new Set([...modelIds, ...hfAliases])].filter(
      (id) => !TTS_MODEL_SIZE_HINTS[id],
    );

    expect(missing).toEqual([]);
  });
});

describe("ttsHubModelCanRemove", () => {
  it("allows removal of local downloads but preserves external model libraries", () => {
    expect(ttsHubModelCanRemove(model({ storage_location: "local" }))).toBe(
      true,
    );
    expect(ttsHubModelCanRemove(model({ storage_location: "external" }))).toBe(
      false,
    );
  });
});

describe("ttsPreviewSampleForLocale", () => {
  it("uses the shared English preview sample by default", () => {
    expect(ttsPreviewSampleForLocale(null)).toBe(DEFAULT_TTS_PREVIEW_TEXT);
    expect(ttsPreviewSampleForLocale("en-US")).toBe(DEFAULT_TTS_PREVIEW_TEXT);
  });

  it("uses a translated sample for supported voice languages", () => {
    expect(ttsPreviewSampleForLocale("fr-FR")).toContain("Après la pluie");
    expect(ttsPreviewSampleForLocale("zh-CN")).toContain("雨后");
  });

  it("falls back to English for multilingual or unknown locales", () => {
    expect(ttsPreviewSampleForLocale("mul")).toBe(DEFAULT_TTS_PREVIEW_TEXT);
    expect(ttsPreviewSampleForLocale("zz-ZZ")).toBe(DEFAULT_TTS_PREVIEW_TEXT);
  });
});

describe("native installation identity", () => {
  it("uses every generated native provider/model identity without reading labels or source URLs", () => {
    for (const [providerId, entries] of Object.entries(
      ttsInstallations.installations,
    )) {
      for (const [id, artifactId] of Object.entries(entries)) {
        expect(
          ttsModelKey(
            model({
              id,
              provider_id: providerId,
              label: "Other voice",
              source_url: "https://huggingface.co/other/shared",
            }),
          ),
        ).toBe(artifactId);
      }
    }
  });
  it("keeps same-name providers and explicitly configured API model view state separate", () => {
    expect(
      ttsModelKey(model({ provider_id: "chatterbox", id: "chatterbox" })),
    ).not.toBe(
      ttsModelKey(model({ provider_id: "mlx_chatterbox", id: "chatterbox" })),
    );
    expect(
      ttsModelKey(
        model({ provider_id: "local_sidecar_api", id: "chatterbox" }),
      ),
    ).not.toBe(
      ttsModelKey(model({ provider_id: "chatterbox", id: "chatterbox" })),
    );
    expect(
      ttsModelKey(model({ provider_id: "__proto__", id: "toString" })),
    ).toBe(JSON.stringify(["__proto__", "toString"]));
    expect(
      ttsModelKey(model({ provider_id: "chatterbox", id: "constructor" })),
    ).toBe(JSON.stringify(["chatterbox", "constructor"]));
  });
});
