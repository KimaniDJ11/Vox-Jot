import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ModelPlatformOverview } from "@/bindings";
import {
  getModelPlatformOverview,
  setTtsPlatformSelection,
} from "./modelPlatform";

const mock = vi.hoisted(() => ({ overview: vi.fn(), select: vi.fn() }));
vi.mock("@/bindings", () => ({
  commands: {
    getModelPlatformOverview: mock.overview,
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
