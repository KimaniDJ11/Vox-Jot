import { afterEach, describe, expect, it, vi } from "vitest";
const mocks = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: mocks.invoke }));
vi.mock("@/lib/tauriEvents", () => ({ listen: mocks.listen }));
import {
  connectVoiceInventory,
  getTtsVoicesForSelection,
} from "./ttsVoiceInventory";
import type { VoiceInventoryStore } from "@/stores/voiceInventoryStore";

afterEach(() => vi.unstubAllGlobals());

describe("voice inventory transport and invalidation", () => {
  it("refreshes the explicit provider/model without reading current app selection", async () => {
    mocks.invoke.mockResolvedValue([]);
    await getTtsVoicesForSelection("system_builtin", "system-default", true);
    expect(mocks.invoke).toHaveBeenCalledWith("get_tts_voices_for_selection", {
      providerId: "system_builtin",
      modelId: "system-default",
      refresh: true,
    });
    await getTtsVoicesForSelection("mlx_kokoro", "kokoro");
    expect(mocks.invoke).toHaveBeenLastCalledWith(
      "get_tts_voices_for_selection",
      { providerId: "mlx_kokoro", modelId: "kokoro", refresh: false },
    );
  });

  it("invalidates on catalog/storage/install/removal, and focus retries failures only", async () => {
    const handlers = new Map<string, (event: { payload: unknown }) => void>();
    const unlisten = vi.fn();
    mocks.listen.mockImplementation(
      async (name: string, handler: (event: { payload: unknown }) => void) => {
        handlers.set(name, handler);
        return unlisten;
      },
    );
    const owner = {
      invalidateAll: vi.fn(),
      invalidateSelection: vi.fn(),
      invalidateArtifact: vi.fn(),
      retryFailed: vi.fn(),
      dispose: vi.fn(),
    };
    const close = connectVoiceInventory(
      owner as unknown as VoiceInventoryStore,
    );
    await Promise.resolve();
    handlers.get("external-model-storage-changed")?.({ payload: null });
    handlers.get("managed-speech-catalog-changed")?.({ payload: null });
    handlers.get("artifact-download-progress")?.({
      payload: { domain: "tts", phase: "downloading" },
    });
    handlers.get("artifact-download-progress")?.({
      payload: { domain: "stt", phase: "complete" },
    });
    expect(owner.invalidateAll).toHaveBeenCalledTimes(2);
    handlers.get("artifact-download-progress")?.({
      payload: { domain: "tts", phase: "complete", artifact_id: "mlx:kokoro" },
    });
    handlers.get("tts-voice-inventory-changed")?.({
      payload: { provider_id: "mlx", model_id: "kokoro" },
    });
    expect(owner.invalidateAll).toHaveBeenCalledTimes(2);
    expect(owner.invalidateArtifact).toHaveBeenCalledWith("mlx:kokoro");
    expect(owner.invalidateSelection).toHaveBeenCalledWith({
      providerId: "mlx",
      modelId: "kokoro",
    });
    vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    window.dispatchEvent(new Event("focus"));
    expect(owner.retryFailed).toHaveBeenCalledTimes(1);
    close();
    close();
    expect(unlisten).toHaveBeenCalledTimes(4);
    window.dispatchEvent(new Event("focus"));
    expect(owner.retryFailed).toHaveBeenCalledTimes(1);
  });

  it("disposes listeners whose registration completes after teardown", async () => {
    const resolvers: Array<(fn: () => void) => void> = [];
    mocks.listen.mockImplementation(
      () => new Promise((resolve) => resolvers.push(resolve)),
    );
    const close = connectVoiceInventory({} as VoiceInventoryStore);
    close();
    const unlisten = vi.fn();
    resolvers.forEach((resolve) => resolve(unlisten));
    await Promise.resolve();
    expect(unlisten).toHaveBeenCalledTimes(4);
  });
});
