import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CatalogModelDescriptor } from "@/lib/modelPlatform";

const getTtsVoicesForSelection = vi.hoisted(() => vi.fn());
vi.mock("@/components/settings/general/listen/utils", () => ({
  getTtsVoicesForSelection,
}));

import { useVoiceInventory } from "./useVoiceInventory";

const model = {
  id: "kokoro",
  provider_id: "mlx",
  label: "Kokoro",
} as CatalogModelDescriptor;

describe("useVoiceInventory", () => {
  let root: Root;
  let host: HTMLDivElement;
  let inventory: ReturnType<typeof useVoiceInventory>;

  beforeEach(() => {
    vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
    getTtsVoicesForSelection.mockReset();
    host = document.createElement("div");
    root = createRoot(host);
  });

  afterEach(async () => {
    await act(async () => root.unmount());
    vi.unstubAllGlobals();
  });

  async function renderInventory() {
    function Harness() {
      inventory = useVoiceInventory([model]);
      return null;
    }
    await act(async () => root.render(<Harness />));
  }

  it("stores a successful voice list, including an empty one", async () => {
    let resolveVoices: (voices: unknown[]) => void = () => {};
    getTtsVoicesForSelection.mockReturnValue(
      new Promise((resolve) => {
        resolveVoices = resolve;
      }),
    );
    await renderInventory();
    expect(inventory.loadingKeys.has("mlx::kokoro")).toBe(true);
    await act(async () => {
      resolveVoices([]);
    });
    expect(inventory.voicesByModelKey.get("mlx::kokoro")).toEqual([]);
    expect(inventory.failedKeys.has("mlx::kokoro")).toBe(false);
  });

  it("retries a failed load once, then keeps that failure retryable", async () => {
    const rejects: Array<(error: Error) => void> = [];
    getTtsVoicesForSelection.mockImplementation(
      () =>
        new Promise((_resolve, reject) => {
          rejects.push(reject);
        }),
    );
    await renderInventory();
    await act(async () => {
      rejects[0]?.(new Error("offline"));
    });
    await act(async () => {
      await Promise.resolve();
    });
    expect(getTtsVoicesForSelection).toHaveBeenCalledTimes(2);
    await act(async () => {
      rejects[1]?.(new Error("offline"));
    });
    expect(inventory.voicesByModelKey.has("mlx::kokoro")).toBe(false);
    expect(inventory.failedKeys.has("mlx::kokoro")).toBe(true);

    let resolveVoices: (voices: unknown[]) => void = () => {};
    getTtsVoicesForSelection.mockReturnValue(
      new Promise((resolve) => {
        resolveVoices = resolve;
      }),
    );
    await act(async () => {
      inventory.retryFailed();
    });
    await act(async () => {
      resolveVoices([{ id: "heart", label: "Heart" }]);
    });
    expect(inventory.voicesByModelKey.get("mlx::kokoro")).toEqual([
      { id: "heart", label: "Heart" },
    ]);
    expect(inventory.failedKeys.has("mlx::kokoro")).toBe(false);
  });
});
