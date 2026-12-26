import { beforeEach, describe, expect, it, vi } from "vitest";

// Matches the real `listen` contract (a promise resolving to an unlisten fn) so
// module-scope listeners — the store's own and i18n's — can attach a `.catch`.
const listenMock = vi.hoisted(() =>
  vi.fn(
    (
      _eventName: string,
      _callback: (event: { payload: unknown }) => void,
    ): Promise<() => void> => Promise.resolve(() => {}),
  ),
);
const commandMocks = vi.hoisted(() => ({
  getAvailableModels: vi.fn(),
  getCurrentModel: vi.fn(),
  hasAnyModelsAvailable: vi.fn(),
  downloadModel: vi.fn(),
  cancelDownload: vi.fn(),
  getSettingsSnapshot: vi.fn(async () => ({
    revision: 0,
    settings: { app_language: "en" },
  })),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: listenMock,
}));

vi.mock("@/bindings", () => ({
  commands: commandMocks,
}));

import { useModelStore } from "@/stores/modelStore";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function resetStoreState() {
  for (const unlisten of useModelStore.getState().eventUnlisteners) {
    unlisten();
  }

  useModelStore.setState({
    models: [],
    currentModel: "",
    downloadingModels: {},
    extractingModels: {},
    cancellingModels: {},
    downloadOperations: {},
    downloadProgress: {},
    downloadStats: {},
    loading: true,
    error: null,
    hasAnyModels: false,
    isFirstRun: false,
    initialized: false,
    initializePromise: null,
    eventUnlisteners: [],
  });
}

describe("model store", () => {
  beforeEach(() => {
    resetStoreState();
    vi.clearAllMocks();
    listenMock.mockResolvedValue(() => {});
    commandMocks.getAvailableModels.mockResolvedValue({
      status: "ok",
      data: [],
    });
    commandMocks.hasAnyModelsAvailable.mockResolvedValue({
      status: "ok",
      data: false,
    });
  });

  it("shares one in-flight initialize call and registers listeners once", async () => {
    const modelsDeferred = deferred<{
      status: "ok";
      data: [];
    }>();
    const currentModelDeferred = deferred<{
      status: "ok";
      data: string;
    }>();
    const availabilityDeferred = deferred<{
      status: "ok";
      data: boolean;
    }>();

    commandMocks.getAvailableModels.mockReturnValue(modelsDeferred.promise);
    commandMocks.getCurrentModel.mockReturnValue(currentModelDeferred.promise);
    commandMocks.hasAnyModelsAvailable.mockReturnValue(
      availabilityDeferred.promise,
    );

    const init1 = useModelStore.getState().initialize();
    const init2 = useModelStore.getState().initialize();

    expect(commandMocks.getAvailableModels).toHaveBeenCalledTimes(1);
    expect(commandMocks.getCurrentModel).toHaveBeenCalledTimes(1);
    expect(commandMocks.hasAnyModelsAvailable).toHaveBeenCalledTimes(1);

    modelsDeferred.resolve({ status: "ok", data: [] });
    currentModelDeferred.resolve({ status: "ok", data: "small" });
    availabilityDeferred.resolve({ status: "ok", data: false });

    await Promise.all([init1, init2]);

    expect(listenMock).toHaveBeenCalledTimes(5);
    expect(useModelStore.getState().initialized).toBe(true);
    expect(useModelStore.getState().initializePromise).toBeNull();
    expect(useModelStore.getState().isFirstRun).toBe(true);
  });

  it("keeps a model marked as downloading when progress events arrive", async () => {
    const listeners: Record<string, (event: { payload: unknown }) => void> = {};
    listenMock.mockImplementation(
      async (
        eventName: string,
        callback: (event: { payload: unknown }) => void,
      ) => {
        listeners[eventName] = callback;
        return () => {};
      },
    );
    commandMocks.getAvailableModels.mockResolvedValue({
      status: "ok",
      data: [],
    });
    commandMocks.getCurrentModel.mockResolvedValue({ status: "ok", data: "" });
    commandMocks.hasAnyModelsAvailable.mockResolvedValue({
      status: "ok",
      data: false,
    });

    await useModelStore.getState().initialize();

    listeners["artifact-download-progress"]?.({
      payload: {
        domain: "stt",
        artifact_id: "large",
        phase: "downloading",
        downloaded_bytes: 512,
        total_bytes: 1024,
        percentage: 50,
      },
    });

    expect(useModelStore.getState().downloadingModels.large).toBe(true);
    expect(useModelStore.getState().downloadProgress.large?.percentage).toBe(
      50,
    );
  });

  it("recovers native admission without inventing download percentages", async () => {
    useModelStore.setState({
      downloadingModels: { medium: true },
      downloadProgress: {
        medium: {
          model_id: "medium",
          downloaded: 0,
          total: 0,
          percentage: 0,
        },
      },
    });
    commandMocks.getAvailableModels.mockResolvedValue({
      status: "ok",
      data: [
        {
          id: "medium",
          size_mb: 100,
          is_downloading: true,
          is_downloaded: false,
        },
      ],
    });

    await useModelStore.getState().loadModels();

    expect(useModelStore.getState().downloadingModels.medium).toBe(true);
    expect(useModelStore.getState().downloadProgress.medium?.percentage).toBe(
      0,
    );
  });

  it("does not invoke a duplicate native download while one is already active", async () => {
    const downloadDeferred = deferred<{
      status: "ok";
      data: null;
    }>();
    commandMocks.downloadModel.mockReturnValue(downloadDeferred.promise);
    commandMocks.getAvailableModels.mockResolvedValue({
      status: "ok",
      data: [],
    });

    const firstDownload = useModelStore.getState().downloadModel("small");
    const secondDownload = await useModelStore
      .getState()
      .downloadModel("small");

    expect(secondDownload).toBe(false);
    expect(commandMocks.downloadModel).toHaveBeenCalledTimes(1);
    expect(commandMocks.downloadModel).toHaveBeenCalledWith("small");

    downloadDeferred.resolve({ status: "ok", data: null });
    await firstDownload;
  });

  it("keeps cancellation pending through acknowledgement, extraction and terminal notification until the command drains", async () => {
    const callbacks: Record<string, (event: { payload: unknown }) => void> = {};
    listenMock.mockImplementation(async (name, callback) => {
      callbacks[name] = callback;
      return () => {};
    });
    commandMocks.getCurrentModel.mockResolvedValue({ status: "ok", data: "" });
    await useModelStore.getState().initialize();
    const pending = deferred<{ status: "error"; error: string }>();
    commandMocks.downloadModel.mockReturnValue(pending.promise);
    commandMocks.cancelDownload.mockResolvedValue({ status: "ok", data: null });
    const request = useModelStore.getState().downloadModel("small");
    callbacks["artifact-download-progress"]({
      payload: {
        domain: "stt",
        artifact_id: "small",
        phase: "installing",
        downloaded_bytes: 100,
        total_bytes: 100,
        percentage: 100,
      },
    });
    expect(useModelStore.getState().extractingModels.small).toBe(true);
    expect(useModelStore.getState().downloadProgress.small.percentage).toBe(99);
    await useModelStore.getState().cancelDownload("small");
    expect(useModelStore.getState().cancellingModels.small).toBeDefined();
    callbacks["artifact-download-progress"]({
      payload: {
        domain: "stt",
        artifact_id: "small",
        phase: "cancelled",
        downloaded_bytes: 0,
        total_bytes: 0,
        percentage: 0,
      },
    });
    await Promise.resolve();
    expect(useModelStore.getState().downloadingModels.small).toBe(true);
    expect(await useModelStore.getState().downloadModel("small")).toBe(false);
    pending.resolve({ status: "error", error: "Download cancelled." });
    expect(await request).toBe(false);
    expect(useModelStore.getState().downloadingModels.small).toBeUndefined();
    expect(useModelStore.getState().extractingModels.small).toBeUndefined();
    expect(useModelStore.getState().cancellingModels.small).toBeUndefined();
    expect(useModelStore.getState().error).toBeNull();
  });

  it("retains an owned operation when an installed prior generation is returned by polling", async () => {
    const pending = deferred<{ status: "error"; error: string }>();
    commandMocks.downloadModel.mockReturnValue(pending.promise);
    commandMocks.getAvailableModels.mockResolvedValue({
      status: "ok",
      data: [{ id: "small", is_downloaded: true, is_downloading: false }],
    });
    const request = useModelStore.getState().downloadModel("small");
    await useModelStore.getState().loadModels();
    expect(useModelStore.getState().downloadingModels.small).toBe(true);
    pending.resolve({ status: "error", error: "Publisher checksum mismatch." });
    expect(await request).toBe(false);
    expect(useModelStore.getState().models[0].is_downloaded).toBe(true);
    expect(useModelStore.getState().error).toContain("checksum mismatch");
  });

  it("allows cancellation retry after an error without clearing the active transfer", async () => {
    const pending = deferred<{ status: "error"; error: string }>();
    commandMocks.downloadModel.mockReturnValue(pending.promise);
    commandMocks.cancelDownload
      .mockResolvedValueOnce({
        status: "error",
        error: "Temporary IPC failure",
      })
      .mockResolvedValueOnce({ status: "ok", data: null });
    const request = useModelStore.getState().downloadModel("small");
    expect(await useModelStore.getState().cancelDownload("small")).toBe(false);
    expect(useModelStore.getState().downloadingModels.small).toBe(true);
    expect(useModelStore.getState().cancellingModels.small).toBeUndefined();
    expect(await useModelStore.getState().cancelDownload("small")).toBe(true);
    expect(commandMocks.cancelDownload).toHaveBeenCalledTimes(2);
    pending.resolve({ status: "error", error: "Download cancelled." });
    await request;
  });

  it("ignores an old cancellation error after a new transfer has started", async () => {
    const first = deferred<{ status: "error"; error: string }>();
    const second = deferred<{ status: "error"; error: string }>();
    const ack = deferred<{ status: "error"; error: string }>();
    commandMocks.downloadModel
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise);
    commandMocks.cancelDownload.mockReturnValue(ack.promise);
    const firstRequest = useModelStore.getState().downloadModel("small");
    const cancellation = useModelStore.getState().cancelDownload("small");
    first.resolve({ status: "error", error: "Download cancelled." });
    await firstRequest;
    const nextRequest = useModelStore.getState().downloadModel("small");
    ack.resolve({ status: "error", error: "Old cancellation error" });
    await cancellation;
    expect(useModelStore.getState().downloadingModels.small).toBe(true);
    expect(useModelStore.getState().error).toBeNull();
    second.resolve({ status: "error", error: "Download cancelled." });
    await nextRequest;
  });

  it("rejects a stale catalog snapshot captured before a transfer starts", async () => {
    const snapshot = deferred<{ status: "ok"; data: [] }>();
    const transfer = deferred<{ status: "error"; error: string }>();
    commandMocks.getAvailableModels
      .mockReturnValueOnce(snapshot.promise)
      .mockResolvedValue({ status: "ok", data: [] });
    commandMocks.downloadModel.mockReturnValue(transfer.promise);
    const refresh = useModelStore.getState().loadModels();
    const request = useModelStore.getState().downloadModel("small");
    snapshot.resolve({ status: "ok", data: [] });
    await refresh;
    expect(useModelStore.getState().downloadingModels.small).toBe(true);
    transfer.resolve({ status: "error", error: "Download cancelled." });
    await request;
  });

  it("does not rerender subscribers merely to start a background status request", async () => {
    const response = deferred<{ status: "ok"; data: [] }>();
    commandMocks.getAvailableModels.mockReturnValue(response.promise);
    const changed = vi.fn();
    const unlisten = useModelStore.subscribe(changed);
    const refresh = useModelStore.getState().loadModels();
    expect(changed).not.toHaveBeenCalled();
    response.resolve({ status: "ok", data: [] });
    await refresh;
    expect(changed).toHaveBeenCalled();
    unlisten();
  });

  it("does not mistake a failure mentioning cancellation for a cancelled result", async () => {
    commandMocks.downloadModel.mockResolvedValue({
      status: "error",
      error: "The cancelled mirror did not provide a publisher digest.",
    });
    expect(await useModelStore.getState().downloadModel("small")).toBe(false);
    expect(useModelStore.getState().error).toContain("publisher digest");
  });
});
