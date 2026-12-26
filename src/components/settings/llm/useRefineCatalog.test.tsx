import { act } from "react";
import { createRoot } from "react-dom/client";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { RefineModelCatalog, RefineReadinessSnapshot } from "@/bindings";
const native = vi.hoisted(() => ({ catalog: vi.fn(), status: vi.fn() }));
vi.mock("@/bindings", () => ({
  commands: {
    getRefineModelCatalog: native.catalog,
    getRefineModelReadiness: native.status,
  },
}));
import { useRefineCatalog } from "./useRefineCatalog";
const catalog: RefineModelCatalog = {
  providers: [],
  models: [
    {
      id: "local:a",
      title: "A",
      description: "",
      source_kind: "vox_jot_local",
      source_label: "Local",
      runtime_provider_id: "vox_jot_local",
      runtime_model_id: "a",
      runtime_label: "Local",
      installed: true,
      selected: false,
      can_select: true,
      can_prepare: true,
      readiness_status: "installed",
      readiness_issues: [],
      downloadable: false,
      requires_api_key: false,
      source_repo_id: null,
      source_file_name: null,
      source_url: null,
      note: null,
    },
  ],
};
const ready: RefineReadinessSnapshot = {
  selected_provider_id: "vox_jot_local",
  selected_model_id: "a",
  models: {
    "local:a": {
      readiness: { state: "ready", issues: [], active: false },
      selected: true,
    },
  },
};
const ok = <T,>(data: T) => ({ status: "ok" as const, data });
function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}
async function render() {
  let owner!: ReturnType<typeof useRefineCatalog>;
  function Probe() {
    owner = useRefineCatalog();
    return null;
  }
  const container = document.createElement("div");
  const root = createRoot(container);
  await act(async () => root.render(<Probe />));
  return {
    get owner() {
      return owner;
    },
    cleanup: async () => {
      await act(async () => root.unmount());
      container.remove();
    },
  };
}
beforeEach(() => {
  native.catalog.mockReset().mockResolvedValue(ok(catalog));
  native.status.mockReset().mockResolvedValue(ok(ready));
});
describe("Refine metadata and cached readiness ownership", () => {
  it("observes worker state through the cached command without repeating discovery", async () => {
    const view = await render();
    await act(async () => view.owner.loadCatalog());
    await act(async () => view.owner.refreshReadiness());
    expect(native.catalog).toHaveBeenCalledTimes(1);
    expect(native.status).toHaveBeenCalledWith([
      {
        id: "local:a",
        provider_id: "vox_jot_local",
        model_id: "a",
        listed: true,
      },
    ]);
    expect(view.owner.catalog?.models[0]).toMatchObject({
      selected: true,
      readiness_status: "ready",
    });
    await view.cleanup();
  });
  it("keeps errors attached to their resource and clears unverified readiness until retry", async () => {
    const view = await render();
    await act(async () => view.owner.loadCatalog());
    native.status.mockResolvedValueOnce({
      status: "error",
      error: "status unavailable",
    });
    await act(async () => view.owner.refreshReadiness());
    expect(view.owner.readinessError).toBe("status unavailable");
    expect(view.owner.catalog?.models[0].readiness_status).toBeNull();
    await act(async () => view.owner.loadCatalog());
    expect(view.owner.readinessError).toBe("status unavailable");
    expect(view.owner.catalog?.models[0].readiness_status).toBeNull();
    native.catalog.mockRejectedValueOnce("metadata unavailable");
    await act(async () => view.owner.loadCatalog());
    await act(async () => view.owner.refreshReadiness());
    expect(view.owner.error).toBe("metadata unavailable");
    expect(view.owner.readinessError).toBeNull();
    expect(view.owner.catalog?.models[0].readiness_status).toBe("ready");
    await view.cleanup();
  });
  it.each([false, true])(
    "ignores superseded metadata including failure=%s",
    async (fail) => {
      const old = deferred<ReturnType<typeof ok<RefineModelCatalog>>>();
      native.catalog.mockReturnValueOnce(old.promise);
      const view = await render();
      let pending!: Promise<void>;
      await act(async () => {
        pending = view.owner.loadCatalog();
      });
      const empty = { providers: [], models: [] };
      native.catalog.mockResolvedValueOnce(ok(empty));
      await act(async () => view.owner.loadCatalog());
      await act(async () => {
        if (fail) old.reject("stale metadata");
        else old.resolve(ok(catalog));
        await pending;
      });
      expect(view.owner.catalog).toEqual(empty);
      expect(view.owner.error).toBeNull();
      await view.cleanup();
    },
  );
  it("merges a newer cached state over an older metadata success", async () => {
    const view = await render();
    await act(async () => view.owner.loadCatalog());
    const old = deferred<ReturnType<typeof ok<RefineModelCatalog>>>();
    native.catalog.mockReturnValueOnce(old.promise);
    let pending!: Promise<void>;
    await act(async () => {
      pending = view.owner.loadCatalog({ silent: true });
    });
    await act(async () => view.owner.refreshReadiness());
    await act(async () => {
      old.resolve(ok(catalog));
      await pending;
    });
    expect(view.owner.catalog?.models[0]).toMatchObject({
      selected: true,
      readiness_status: "ready",
    });
    expect(view.owner.readinessError).toBeNull();
    await view.cleanup();
  });
  it("defers an early worker event until metadata supplies canonical model IDs", async () => {
    const view = await render();
    const pending = deferred<ReturnType<typeof ok<RefineModelCatalog>>>();
    native.catalog.mockReturnValueOnce(pending.promise);
    let full!: Promise<void>;
    await act(async () => {
      full = view.owner.loadCatalog();
    });
    await act(async () => view.owner.refreshReadiness());
    expect(native.status).not.toHaveBeenCalled();
    await act(async () => {
      pending.resolve(ok(catalog));
      await full;
    });
    expect(native.catalog).toHaveBeenCalledTimes(1);
    expect(native.status).toHaveBeenCalledTimes(1);
    expect(view.owner.catalog?.models[0].readiness_status).toBe("ready");
    await view.cleanup();
  });
  it("rejects an incomplete cached snapshot and fences late status failures", async () => {
    const view = await render();
    await act(async () => view.owner.loadCatalog());
    native.status.mockResolvedValueOnce(ok({ ...ready, models: {} }));
    await act(async () => view.owner.refreshReadiness());
    expect(view.owner.readinessError).toContain("incomplete");
    const stale = deferred<ReturnType<typeof ok<RefineReadinessSnapshot>>>();
    native.status.mockReturnValueOnce(stale.promise);
    let first!: Promise<void>;
    await act(async () => {
      first = view.owner.refreshReadiness();
    });
    await act(async () => view.owner.refreshReadiness());
    await act(async () => {
      stale.reject("stale status error");
      await first;
    });
    expect(view.owner.readinessError).toBeNull();
    expect(view.owner.catalog?.models[0].readiness_status).toBe("ready");
    await view.cleanup();
  });
  it("separates equal model names across providers and preserves failed retry details", async () => {
    const external = {
      ...catalog.models[0],
      id: "ollama:a",
      runtime_provider_id: "ollama",
      runtime_model_id: "a",
      selected: true,
      can_prepare: true,
    };
    const lm = {
      ...external,
      id: "lmstudio:a",
      runtime_provider_id: "lmstudio",
    };
    native.catalog.mockResolvedValueOnce(
      ok({ ...catalog, models: [...catalog.models, external, lm] }),
    );
    native.status.mockResolvedValueOnce(
      ok({
        ...ready,
        models: {
          ...ready.models,
          "ollama:a": {
            readiness: {
              state: "failed",
              issues: ["Ollama load failed; retry"],
              active: false,
            },
            selected: true,
          },
          "lmstudio:a": {
            readiness: { state: "installed", issues: [], active: false },
            selected: false,
          },
        },
      }),
    );
    const view = await render();
    await act(async () => view.owner.loadCatalog());
    await act(async () => view.owner.refreshReadiness());
    expect(native.status).toHaveBeenCalledWith([
      {
        id: "local:a",
        provider_id: "vox_jot_local",
        model_id: "a",
        listed: true,
      },
      { id: "ollama:a", provider_id: "ollama", model_id: "a", listed: true },
      {
        id: "lmstudio:a",
        provider_id: "lmstudio",
        model_id: "a",
        listed: true,
      },
    ]);
    expect(view.owner.catalog?.models[1]).toMatchObject({
      selected: true,
      readiness_status: "failed",
      readiness_issues: ["Ollama load failed; retry"],
    });
    expect(view.owner.catalog?.models[2]).toMatchObject({
      selected: false,
      readiness_status: "installed",
      readiness_issues: [],
    });
    await view.cleanup();
  });
});
