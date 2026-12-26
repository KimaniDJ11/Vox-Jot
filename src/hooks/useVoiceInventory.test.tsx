import { voiceInventoryStore } from "@/stores/voiceInventoryStore";
import { act, StrictMode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CatalogModelDescriptor } from "@/lib/modelPlatform";

const getTtsVoicesForSelection = vi.hoisted(() => vi.fn());
vi.mock("@/lib/ttsVoiceInventory", () => ({
  connectVoiceInventory: () => () => {},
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
    voiceInventoryStore.invalidateAll();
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

  it("shares one in-flight request through development remounts and keeps the remaining consumer live", async () => {
    let finish!: (voices: unknown[]) => void;
    getTtsVoicesForSelection.mockReturnValue(
      new Promise((resolve) => {
        finish = resolve;
      }),
    );
    const seen: Record<string, ReturnType<typeof useVoiceInventory>> = {};
    function Harness({ name }: { name: string }) {
      seen[name] = useVoiceInventory([model]);
      return null;
    }
    await act(async () =>
      root.render(
        <StrictMode>
          <Harness key="reader" name="reader" />
          <Harness key="story" name="story" />
        </StrictMode>,
      ),
    );
    expect(getTtsVoicesForSelection).toHaveBeenCalledTimes(1);
    await act(async () =>
      root.render(
        <StrictMode>
          <Harness key="story" name="story" />
        </StrictMode>,
      ),
    );
    await act(async () => {
      finish([{ id: "shared", label: "Shared" }]);
    });
    expect(seen.story.voicesByModelKey.get("mlx::kokoro")).toEqual([
      { id: "shared", label: "Shared" },
    ]);
    expect(getTtsVoicesForSelection).toHaveBeenCalledTimes(1);
  });

  it("switches keys without exposing a previous model's late result, and disabled views do not load", async () => {
    const finishes = new Map<string, (voices: unknown[]) => void>();
    getTtsVoicesForSelection.mockImplementation(
      (_provider, id: string) =>
        new Promise((resolve) => finishes.set(id, resolve)),
    );
    function Harness({
      id,
      enabled = true,
    }: {
      id: string;
      enabled?: boolean;
    }) {
      inventory = useVoiceInventory([{ ...model, id }], { enabled });
      return null;
    }
    await act(async () => root.render(<Harness id="first" />));
    await act(async () => root.render(<Harness id="second" />));
    await act(async () => {
      finishes.get("second")?.([{ id: "new", label: "New" }]);
    });
    await act(async () => {
      finishes.get("first")?.([{ id: "old", label: "Old" }]);
    });
    expect([...inventory.voicesByModelKey.keys()]).toEqual(["mlx::second"]);
    await act(async () => root.render(<Harness id="third" enabled={false} />));
    expect(getTtsVoicesForSelection).toHaveBeenCalledTimes(2);
    expect(inventory.loadingKeys.size).toBe(0);
    await act(async () => root.render(<Harness id="third" />));
    expect(getTtsVoicesForSelection).toHaveBeenCalledTimes(3);
    await act(async () => {
      finishes.get("third")?.([]);
    });
  });
});
