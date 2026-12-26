import { beforeEach, describe, expect, it, vi } from "vitest";
import type { OllamaStatus, RefineInstallOutcome } from "@/bindings";
const native = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: native.invoke }));
vi.mock("@/lib/tauriEvents", () => ({ listen: native.listen }));
import { useOllamaStore } from "./ollamaStore";
const ready = (model = "demo"): OllamaStatus => ({
  installed: true,
  setup_download_bytes: 0,
  running: true,
  models: [model],
  can_install: false,
  can_start: false,
  local_only: true,
  issue: null,
});
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((yes) => {
    resolve = yes;
  });
  return { promise, resolve };
}
beforeEach(() => {
  useOllamaStore.setState({
    status: null,
    statusRevision: 0,
    isChecking: false,
    statusCheckFailed: false,
    installedModels: [],
    pullingModels: new Set(),
    cancellingModels: new Set(),
    pullRevisions: {},
    pullDispatches: {},
    pullProgress: {},
    pullStages: {},
    recommendedModels: [],
  });
  native.listen.mockResolvedValue(vi.fn());
});
describe("configured Ollama management state", () => {
  it("cancels before progress registration finishes without dispatching a native installation", async () => {
    const registration = deferred<() => void>();
    const stop = vi.fn();
    native.listen.mockReturnValueOnce(registration.promise);
    const result = useOllamaStore.getState().pullModel("demo", "refine");
    await useOllamaStore.getState().cancelPull("demo");
    registration.resolve(stop);
    expect(await result).toBe("cancelled");
    expect(native.invoke).not.toHaveBeenCalled();
    expect(stop).toHaveBeenCalledOnce();
    expect(useOllamaStore.getState().pullingModels.size).toBe(0);
  });
  it("projects runtime preparation progress while retaining command-owned completion", async () => {
    const pending = deferred<RefineInstallOutcome>();
    native.invoke.mockReturnValue(pending.promise);
    const result = useOllamaStore.getState().pullModel("demo", "refine");
    await vi.waitFor(() =>
      expect(useOllamaStore.getState().pullDispatches.demo).toBe(1),
    );
    const handler = native.listen.mock.calls.find(
      ([event]) => event === "refine-download-progress",
    )![1];
    handler({
      payload: {
        model_id: "demo",
        stage: "downloading_runtime",
        percentage: 47,
      },
    });
    expect(useOllamaStore.getState().pullStages.demo).toBe(
      "downloading_runtime",
    );
    expect(useOllamaStore.getState().pullProgress.demo).toBe(47);
    expect(useOllamaStore.getState().pullingModels.has("demo")).toBe(true);
    pending.resolve("cancelled");
    expect(await result).toBe("cancelled");
  });

  it("routes onboarding installation and selection through the native intent owner", async () => {
    native.invoke.mockImplementation((command: string) =>
      Promise.resolve(
        command === "check_ollama_status" ? ready() : "succeeded",
      ),
    );
    expect(await useOllamaStore.getState().pullModel("demo", "refine")).toBe(
      "succeeded",
    );
    expect(native.invoke).toHaveBeenCalledWith("install_refine_model", {
      providerId: "ollama",
      modelId: "demo",
      sourceRepoId: null,
      sourceFileName: null,
    });
    expect(
      native.invoke.mock.calls.some(
        ([command]) => command === "pull_ollama_model",
      ),
    ).toBe(false);
  });
  it("fences a late inventory response after a newer status request", async () => {
    const old = deferred<OllamaStatus>();
    const current = deferred<OllamaStatus>();
    native.invoke
      .mockReturnValueOnce(old.promise)
      .mockReturnValueOnce(current.promise);
    const first = useOllamaStore.getState().checkStatus();
    const second = useOllamaStore.getState().checkStatus();
    current.resolve(ready("current"));
    await second;
    old.resolve(ready("old"));
    await first;
    expect(useOllamaStore.getState()).toMatchObject({
      installedModels: ["current"],
      isChecking: false,
    });
  });
  it("clears unverifiable inventory and offers no local setup action after IPC failure", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    useOllamaStore.setState({ status: ready(), installedModels: ["demo"] });
    native.invoke.mockRejectedValueOnce(new Error("fixture unavailable"));
    const failed = await useOllamaStore.getState().checkStatus();
    expect(failed).toMatchObject({
      models: [],
      running: false,
      can_install: false,
      can_start: false,
    });
    expect(useOllamaStore.getState()).toMatchObject({
      installedModels: [],
      statusCheckFailed: true,
    });
    native.invoke.mockResolvedValueOnce(ready("recovered"));
    await useOllamaStore.getState().checkStatus();
    expect(useOllamaStore.getState()).toMatchObject({
      installedModels: ["recovered"],
      statusCheckFailed: false,
    });
  });
  it("keeps a pull admitted through the command result despite terminal progress", async () => {
    const pending = deferred<RefineInstallOutcome>();
    const stop = vi.fn();
    native.listen.mockResolvedValueOnce(stop);
    native.invoke.mockImplementation((command: string) =>
      command === "pull_ollama_model"
        ? pending.promise
        : Promise.resolve(ready()),
    );
    const result = useOllamaStore.getState().pullModel("demo");
    await Promise.resolve();
    native.listen.mock.calls[0][1]({
      payload: { model: "demo", percent: 100, status: "success" },
    });
    expect(useOllamaStore.getState().pullingModels.has("demo")).toBe(true);
    expect(await useOllamaStore.getState().pullModel("demo")).toBe("busy");
    pending.resolve("succeeded");
    expect(await result).toBe("succeeded");
    expect(useOllamaStore.getState().pullingModels.has("demo")).toBe(false);
    expect(stop).toHaveBeenCalledTimes(1);
  });
  it("releases busy state when progress subscription fails before a command starts", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    native.listen.mockRejectedValue(
      new Error("fixture event subscription failed"),
    );
    expect(await useOllamaStore.getState().pullModel("demo")).toBe("failed");
    expect(native.invoke).not.toHaveBeenCalled();
    expect(useOllamaStore.getState()).toMatchObject({
      pullingModels: new Set(),
    });
  });
  it("retains admission after cancellation acknowledgment and returns only the native cancelled outcome", async () => {
    const pending = deferred<RefineInstallOutcome>();
    native.invoke.mockImplementation((command: string) =>
      command === "install_refine_model"
        ? pending.promise
        : Promise.resolve(null),
    );
    const result = useOllamaStore.getState().pullModel("demo", "refine");
    await vi.waitFor(() =>
      expect(useOllamaStore.getState().pullDispatches.demo).toBe(1),
    );
    await useOllamaStore.getState().cancelPull("demo");
    expect(useOllamaStore.getState().cancellingModels.has("demo")).toBe(true);
    expect(useOllamaStore.getState().pullingModels.has("demo")).toBe(true);
    expect(await useOllamaStore.getState().pullModel("demo", "refine")).toBe(
      "busy",
    );
    pending.resolve("cancelled");
    expect(await result).toBe("cancelled");
    expect(useOllamaStore.getState().pullingModels.size).toBe(0);
    expect(useOllamaStore.getState().cancellingModels.size).toBe(0);
    expect(
      native.invoke.mock.calls.some(
        ([command]) => command === "check_ollama_status",
      ),
    ).toBe(false);
  });
  it("keeps a late cancellation failure from clearing a newer pull's cancellation state", async () => {
    const first = deferred<RefineInstallOutcome>();
    const second = deferred<RefineInstallOutcome>();
    let failCancel!: (reason: Error) => void;
    const oldCancel = new Promise((_, reject) => {
      failCancel = reject;
    });
    let installs = 0,
      cancels = 0;
    native.invoke.mockImplementation((command: string) => {
      if (command === "install_refine_model")
        return ++installs === 1 ? first.promise : second.promise;
      if (command === "cancel_refine_model_install")
        return ++cancels === 1 ? oldCancel : Promise.resolve(null);
      return Promise.resolve(ready());
    });
    const oldResult = useOllamaStore.getState().pullModel("demo", "refine");
    await vi.waitFor(() =>
      expect(useOllamaStore.getState().pullDispatches.demo).toBe(1),
    );
    const cancelResult = useOllamaStore
      .getState()
      .cancelPull("demo")
      .catch(() => {});
    first.resolve("cancelled");
    await oldResult;
    const nextResult = useOllamaStore.getState().pullModel("demo", "refine");
    await vi.waitFor(() =>
      expect(useOllamaStore.getState().pullDispatches.demo).toBe(2),
    );
    await useOllamaStore.getState().cancelPull("demo");
    failCancel(new Error("late cancellation failed"));
    await cancelResult;
    expect(useOllamaStore.getState().cancellingModels.has("demo")).toBe(true);
    second.resolve("cancelled");
    expect(await nextResult).toBe("cancelled");
  });
  it("does not mark a different tag installed by a model-name prefix", async () => {
    useOllamaStore.setState({
      status: ready("demo:large"),
      installedModels: ["demo:large"],
    });
    native.invoke.mockResolvedValue([
      { id: "demo:small", label: "Small", description: "", is_pulled: false },
    ]);
    await useOllamaStore.getState().loadRecommendedModels();
    expect(useOllamaStore.getState().recommendedModels[0].is_pulled).toBe(
      false,
    );
    native.invoke.mockResolvedValueOnce(ready("demo:small"));
    await useOllamaStore.getState().checkStatus();
    expect(useOllamaStore.getState().recommendedModels[0].is_pulled).toBe(true);
  });
});
