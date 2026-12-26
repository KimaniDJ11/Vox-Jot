import { beforeEach, describe, expect, it, vi } from "vitest";
import type { CatalogModelDescriptor, ModelPlatformOverview } from "@/bindings";
import {
  canPrepareTtsModel,
  getModelPlatformOverview,
  getModelCatalog,
  setTtsPlatformSelection,
} from "./modelPlatform";

const mock = vi.hoisted(() => ({
  overview: vi.fn(),
  select: vi.fn(),
  catalog: vi.fn(),
}));
vi.mock("@/bindings", () => ({
  commands: {
    getModelPlatformOverview: mock.overview,
    getModelCatalog: mock.catalog,
    setTtsPlatformSelection: mock.select,
  },
}));

const overview: ModelPlatformOverview = {
  stt: { providers: [], models: [] },
  llm: { providers: [], models: [] },
  tts: { providers: [], models: [] },
  selection: {
    selected_stt_provider_id: null,
    selected_stt_model_id: null,
    selected_llm_provider_id: null,
    selected_llm_model_id: null,
    selected_tts_provider_id: null,
    selected_tts_model_id: null,
    selected_tts_voice_id: null,
    selected_tts_profile_id: null,
    active_tts_provider_id: null,
    active_tts_model_id: null,
  },
};

beforeEach(() => vi.resetAllMocks());
describe("generated model platform transport", () => {
  it.each(["stt", "tts", "llm"] as const)(
    "requests only the %s catalog without reading the aggregate overview",
    async (domain) => {
      const catalog = overview[domain];
      mock.catalog.mockResolvedValueOnce({ status: "ok", data: catalog });
      expect(await getModelCatalog(domain)).toBe(catalog);
      expect(mock.catalog).toHaveBeenCalledExactlyOnceWith(domain);
      expect(mock.overview).not.toHaveBeenCalled();
    },
  );
  it("preserves independent domain errors and allows a later retry", async () => {
    mock.catalog
      .mockResolvedValueOnce({
        status: "error",
        error: "STT inventory is unavailable",
      })
      .mockRejectedValueOnce(new Error("IPC disconnected"))
      .mockResolvedValueOnce({ status: "ok", data: overview.stt });
    await expect(getModelCatalog("stt")).rejects.toThrow(
      "STT inventory is unavailable",
    );
    await expect(getModelCatalog("stt")).rejects.toThrow("IPC disconnected");
    expect(await getModelCatalog("stt")).toBe(overview.stt);
    expect(mock.overview).not.toHaveBeenCalled();
  });
  it("returns the typed native overview unchanged without a second JSON serialization", async () => {
    mock.overview.mockResolvedValue({ status: "ok", data: overview });
    expect(await getModelPlatformOverview()).toBe(overview);
  });
  it("preserves native and transport failures for callers to report and retry", async () => {
    mock.overview
      .mockResolvedValueOnce({
        status: "error",
        error: "Catalog preparation failed",
      })
      .mockRejectedValueOnce(new Error("IPC disconnected"))
      .mockResolvedValueOnce({ status: "ok", data: overview });
    await expect(getModelPlatformOverview()).rejects.toThrow(
      "Catalog preparation failed",
    );
    await expect(getModelPlatformOverview()).rejects.toThrow(
      "IPC disconnected",
    );
    expect(await getModelPlatformOverview()).toBe(overview);
  });
  it("uses typed selection and retains rejected changes as errors", async () => {
    mock.select
      .mockResolvedValueOnce({ status: "ok", data: null })
      .mockResolvedValueOnce({ status: "error", error: "Model is busy" });
    await setTtsPlatformSelection("system_builtin");
    expect(mock.select).toHaveBeenCalledWith("system_builtin", null);
    await expect(setTtsPlatformSelection("other", "model")).rejects.toThrow(
      "Model is busy",
    );
    expect(mock.select).toHaveBeenLastCalledWith("other", "model");
  });
});

describe("TTS preparation eligibility", () => {
  const installed: CatalogModelDescriptor = {
    id: "canonical-voice",
    provider_id: "canonical-provider",
    domain: "tts",
    source_kind: "runtime",
    label: "Voice",
    description: "",
    installed: true,
    selected: true,
    active: false,
    runnable: false,
    downloadable: true,
    source_label: "Publisher",
    source_url: null,
    license_label: null,
    locale: null,
    supported_languages: [],
    readiness_status: "installed",
    readiness_issues: [],
    storage_location: null,
    delivery_support: {
      expressiveness_mode: "unsupported",
      advanced_controls: [],
    },
    runtime: {
      id: "owned",
      label: "Owned",
      engine_family: "owned",
      auto_routed: true,
    },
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
  };
  it.each(["installed", "preparing", "failed", "ready"] as const)(
    "keeps %s native models accessible without claiming they have an execution lease",
    (state) => {
      const model = {
        ...installed,
        readiness_status: state,
        runnable: state === "ready",
      };
      expect(canPrepareTtsModel(model)).toBe(true);
      expect(model.active).toBe(false);
    },
  );
  it.each(["blocked", "missing"] as const)(
    "rejects %s even with a stale runnable flag",
    (state) => {
      expect(
        canPrepareTtsModel({
          ...installed,
          readiness_status: state,
          runnable: true,
        }),
      ).toBe(false);
    },
  );
  it("rejects absent assets, non-loadable installations and non-TTS descriptors", () => {
    expect(canPrepareTtsModel({ ...installed, installed: false })).toBe(false);
    expect(
      canPrepareTtsModel({
        ...installed,
        capabilities: { ...installed.capabilities, loadable: false },
      }),
    ).toBe(false);
    expect(canPrepareTtsModel({ ...installed, domain: "stt" })).toBe(false);
  });
});
