import { create } from "zustand";
import { subscribeWithSelector } from "zustand/middleware";
import { produce } from "immer";
import { listen, type UnlistenFn } from "@/lib/tauriEvents";
import i18n from "@/i18n";
import { commands, type ArtifactProgress, type ModelInfo } from "@/bindings";

interface DownloadProgress {
  model_id: string;
  downloaded: number;
  total: number;
  percentage: number;
}

interface DownloadStats {
  startTime: number;
  lastUpdate: number;
  totalDownloaded: number;
  speed: number; // MB/s
}

const BYTES_PER_MIB = 1024 * 1024;
const downloadWasCancelled = (error: unknown) =>
  String(error).trim().toLowerCase() === "download cancelled.";

// Using Record instead of Set/Map for Immer compatibility
interface ModelsStore {
  models: ModelInfo[];
  currentModel: string;
  downloadingModels: Record<string, true>;
  extractingModels: Record<string, true>;
  cancellingModels: Record<string, number>;
  downloadOperations: Record<string, number>;
  downloadProgress: Record<string, DownloadProgress>;
  downloadStats: Record<string, DownloadStats>;
  loading: boolean;
  error: string | null;
  hasAnyModels: boolean;
  isFirstRun: boolean;
  initialized: boolean;
  initializePromise: Promise<void> | null;
  eventUnlisteners: UnlistenFn[];

  // Actions
  initialize: () => Promise<void>;
  loadModels: () => Promise<void>;
  loadCurrentModel: () => Promise<void>;
  checkFirstRun: () => Promise<boolean>;
  selectModel: (modelId: string) => Promise<boolean>;
  downloadModel: (modelId: string) => Promise<boolean>;
  cancelDownload: (modelId: string) => Promise<boolean>;
  deleteModel: (modelId: string) => Promise<boolean>;
  getModelInfo: (modelId: string) => ModelInfo | undefined;
  isModelDownloading: (modelId: string) => boolean;
  isModelExtracting: (modelId: string) => boolean;
  getDownloadProgress: (modelId: string) => DownloadProgress | undefined;

  // Internal setters
  setModels: (models: ModelInfo[]) => void;
  setCurrentModel: (modelId: string) => void;
  setError: (error: string | null) => void;
  setLoading: (loading: boolean) => void;
}

export const useModelStore = create<ModelsStore>()(
  subscribeWithSelector((set, get) => {
    // Per-store generations fence asynchronous work without rerendering model
    // lists merely because a background poll or operation has started.
    let operationSequence = 0;
    let catalogRequest = 0;
    return {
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

      // Internal setters
      setModels: (models) => set({ models }),
      setCurrentModel: (currentModel) => set({ currentModel }),
      setError: (error) => set({ error }),
      setLoading: (loading) => set({ loading }),

      loadModels: async () => {
        const request = ++catalogRequest;
        const mutation = operationSequence;
        try {
          const result = await commands.getAvailableModels();
          if (request !== catalogRequest || mutation !== operationSequence)
            return;
          if (result.status === "ok") {
            set({ models: result.data });

            // Sync downloading state from backend
            set(
              produce((state) => {
                const backendDownloading: Record<string, true> = {};
                result.data
                  .filter((m) => m.is_downloading)
                  .forEach((m) => {
                    backendDownloading[m.id] = true;
                  });
                // Native admission stays busy through cancellation/drain. A window
                // that missed progress displays an honest indeterminate transfer.
                for (const model of result.data) {
                  if (!backendDownloading[model.id]) continue;
                  state.downloadingModels[model.id] = true;
                }

                // Only the invoking command can clear its own pending operation.
                Object.keys(state.downloadingModels).forEach((id) => {
                  if (
                    !backendDownloading[id] &&
                    !state.downloadOperations[id]
                  ) {
                    delete state.downloadingModels[id];
                    delete state.downloadProgress[id];
                    delete state.downloadStats[id];
                    delete state.extractingModels[id];
                    delete state.cancellingModels[id];
                  }
                });
              }),
            );
          } else {
            set({
              error: i18n.t("modelStore.errors.loadModels", {
                detail: result.error,
              }),
            });
          }
        } catch (err) {
          if (request !== catalogRequest || mutation !== operationSequence)
            return;
          set({
            error: i18n.t("modelStore.errors.loadModels", { detail: err }),
          });
        } finally {
          if (request === catalogRequest) set({ loading: false });
        }
      },

      loadCurrentModel: async () => {
        try {
          const result = await commands.getCurrentModel();
          if (result.status === "ok") {
            set({ currentModel: result.data });
          }
        } catch (err) {
          console.error("Failed to load current model:", err);
        }
      },

      checkFirstRun: async () => {
        try {
          const result = await commands.hasAnyModelsAvailable();
          if (result.status === "ok") {
            const hasModels = result.data;
            set({ hasAnyModels: hasModels, isFirstRun: !hasModels });
            return !hasModels;
          }
          return false;
        } catch (err) {
          console.error("Failed to check model availability:", err);
          return false;
        }
      },

      selectModel: async (modelId: string) => {
        try {
          set({ error: null });
          const result = await commands.setActiveModel(modelId);
          if (result.status === "ok") {
            set({
              currentModel: modelId,
              isFirstRun: false,
              hasAnyModels: true,
            });
            return true;
          } else {
            set({
              error: i18n.t("modelStore.errors.switchModel", {
                detail: result.error,
              }),
            });
            return false;
          }
        } catch (err) {
          set({
            error: i18n.t("modelStore.errors.switchModel", { detail: err }),
          });
          return false;
        }
      },

      downloadModel: async (modelId: string) => {
        if (
          modelId in get().downloadingModels ||
          modelId in get().extractingModels
        )
          return false;
        const operation = ++operationSequence;
        set(
          produce((state: ModelsStore) => {
            state.downloadOperations[modelId] = operation;
            state.downloadingModels[modelId] = true;
            state.error = null;
            state.downloadProgress[modelId] = {
              model_id: modelId,
              downloaded: 0,
              total: 0,
              percentage: 0,
            };
          }),
        );
        const poll =
          typeof window === "undefined"
            ? null
            : window.setInterval(() => {
                void get().loadModels();
              }, 1000);
        let installed = false;
        try {
          const result = await commands.downloadModel(modelId);
          installed = result.status === "ok";
          if (
            result.status === "error" &&
            !downloadWasCancelled(result.error)
          ) {
            set({
              error: i18n.t("modelStore.errors.downloadModel", {
                detail: result.error,
              }),
            });
          }
        } catch (error) {
          if (!downloadWasCancelled(error)) {
            set({
              error: i18n.t("modelStore.errors.downloadModel", {
                detail: error,
              }),
            });
          }
        } finally {
          if (poll !== null) window.clearInterval(poll);
          if (get().downloadOperations[modelId] === operation)
            operationSequence += 1;
          set(
            produce((state: ModelsStore) => {
              if (state.downloadOperations[modelId] !== operation) return;
              delete state.downloadOperations[modelId];
              delete state.downloadingModels[modelId];
              delete state.extractingModels[modelId];
              delete state.cancellingModels[modelId];
              delete state.downloadProgress[modelId];
              delete state.downloadStats[modelId];
            }),
          );
        }
        await get().loadModels();
        if (installed) await get().checkFirstRun();
        return installed;
      },

      cancelDownload: async (modelId: string) => {
        if (modelId in get().cancellingModels) return true;
        const operation = get().downloadOperations[modelId];
        const cancellation = ++operationSequence;
        set(
          produce((state: ModelsStore) => {
            state.cancellingModels[modelId] = cancellation;
            state.error = null;
          }),
        );
        try {
          const result = await commands.cancelDownload(modelId);
          if (result.status === "ok") {
            // A window observing another owner's job has no invoking promise to
            // reconcile it. Poll admission once in case its terminal event raced
            // this acknowledgement; a live worker remains visibly busy.
            if (operation === undefined) await get().loadModels();
            return true;
          }
          throw result.error;
        } catch (error) {
          // An old acknowledgement cannot clear a newer operation or cancellation.
          if (
            get().cancellingModels[modelId] === cancellation &&
            get().downloadOperations[modelId] === operation
          ) {
            set(
              produce((state: ModelsStore) => {
                delete state.cancellingModels[modelId];
                state.error = i18n.t("modelStore.errors.cancelDownload", {
                  detail: error,
                });
              }),
            );
          }
          return false;
        }
      },

      deleteModel: async (modelId: string) => {
        try {
          set({ error: null });
          const result = await commands.deleteModel(modelId);
          if (result.status === "ok") {
            await get().loadModels();
            await get().loadCurrentModel();
            return true;
          } else {
            set({
              error: i18n.t("modelStore.errors.deleteModel", {
                detail: result.error,
              }),
            });
            return false;
          }
        } catch (err) {
          set({
            error: i18n.t("modelStore.errors.deleteModel", { detail: err }),
          });
          return false;
        }
      },

      getModelInfo: (modelId: string) => {
        return get().models.find((model) => model.id === modelId);
      },

      isModelDownloading: (modelId: string) => {
        return modelId in get().downloadingModels;
      },

      isModelExtracting: (modelId: string) => {
        return modelId in get().extractingModels;
      },

      getDownloadProgress: (modelId: string) => {
        return get().downloadProgress[modelId];
      },

      initialize: async () => {
        if (get().initialized) return;

        const existingPromise = get().initializePromise;
        if (existingPromise) {
          return existingPromise;
        }

        const { loadModels, loadCurrentModel, checkFirstRun } = get();

        const initializePromise = (async () => {
          // Load initial data
          await Promise.all([
            loadModels(),
            loadCurrentModel(),
            checkFirstRun(),
          ]);

          // Set up event listeners after data load. Awaiting registration avoids
          // marking the store initialized before it can receive backend updates.
          const eventUnlisteners = await Promise.all([
            listen<ArtifactProgress>("artifact-download-progress", (event) => {
              const progress = event.payload;
              if (progress.domain !== "stt") return;
              const id = progress.artifact_id;
              const terminal = ["complete", "cancelled", "failed"].includes(
                progress.phase,
              );
              const now = Date.now();
              set(
                produce((state: ModelsStore) => {
                  if (terminal) {
                    // The invoking command owns its result until native work drains.
                    if (state.downloadOperations[id]) return;
                    delete state.downloadingModels[id];
                    delete state.extractingModels[id];
                    delete state.cancellingModels[id];
                    delete state.downloadProgress[id];
                    delete state.downloadStats[id];
                    if (progress.phase === "failed")
                      state.error =
                        progress.error ??
                        i18n.t("modelStore.errors.downloadModel");
                    return;
                  }
                  state.downloadingModels[id] = true;
                  if (progress.phase === "installing")
                    state.extractingModels[id] = true;
                  state.downloadProgress[id] = {
                    model_id: id,
                    downloaded: progress.downloaded_bytes,
                    total: progress.total_bytes,
                    percentage: Math.min(99, progress.percentage ?? 0),
                  };
                  const current = state.downloadStats[id];
                  if (!current) {
                    state.downloadStats[id] = {
                      startTime: now,
                      lastUpdate: now,
                      totalDownloaded: progress.downloaded_bytes,
                      speed: 0,
                    };
                  } else if (now - current.lastUpdate > 500) {
                    const speed = Math.max(
                      0,
                      (progress.downloaded_bytes - current.totalDownloaded) /
                        BYTES_PER_MIB /
                        ((now - current.lastUpdate) / 1000),
                    );
                    state.downloadStats[id] = {
                      startTime: current.startTime,
                      lastUpdate: now,
                      totalDownloaded: progress.downloaded_bytes,
                      speed:
                        current.speed > 0
                          ? current.speed * 0.8 + speed * 0.2
                          : speed,
                    };
                  }
                }),
              );
              if (terminal) void get().loadModels();
            }),

            listen<string>("model-deleted", () => {
              void get().loadModels();
              void get().loadCurrentModel();
            }),

            listen<string>("active-model-changed", (event) => {
              set({
                currentModel: event.payload,
                isFirstRun: false,
                hasAnyModels: true,
              });
            }),

            listen("model-state-changed", () => {
              void get().loadModels();
              void get().loadCurrentModel();
            }),

            listen("external-model-storage-changed", () => {
              void get().loadModels();
              void get().loadCurrentModel();
            }),
          ]);

          set({ initialized: true, eventUnlisteners });
        })();

        set({ initializePromise });

        try {
          await initializePromise;
        } finally {
          if (get().initializePromise === initializePromise) {
            set({ initializePromise: null });
          }
        }
      },
    };
  }),
);
