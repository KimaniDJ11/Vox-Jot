import { create } from "zustand";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@/lib/tauriEvents";
import type {
  OllamaStatus,
  OllamaModelInfo,
  RefineInstallOutcome,
} from "@/bindings";
export type { OllamaStatus, OllamaModelInfo } from "@/bindings";

export interface OllamaPullProgress {
  model: string;
  status: string;
  percent: number;
  total: number;
  completed: number;
}

interface OllamaStore {
  // Status
  status: OllamaStatus | null;
  /** A server or IPC failure leaves an explicit issue and no unverifiable model inventory. */
  statusCheckFailed: boolean;
  statusRevision: number;
  isChecking: boolean;
  installedModels: string[];

  // Recommended models (from Rust)
  recommendedModels: OllamaModelInfo[];

  // Pull progress: model name -> percent
  pullProgress: Record<string, number>;
  pullStages: Record<string, string>;
  pullingModels: Set<string>;
  cancellingModels: Set<string>;
  pullRevisions: Record<string, number>;
  pullDispatches: Record<string, number>;

  // Actions
  checkStatus: () => Promise<OllamaStatus>;
  pullModel: (
    modelName: string,
    intent?: "download" | "refine",
  ) => Promise<RefineInstallOutcome | "failed" | "busy">;
  cancelPull: (modelName: string) => Promise<void>;
  deleteModel: (modelName: string) => Promise<boolean>;
  loadRecommendedModels: () => Promise<void>;
}

function annotateInventory(
  models: OllamaModelInfo[],
  installed: string[],
): OllamaModelInfo[] {
  return models.map((model) => ({
    ...model,
    is_pulled: installed.some(
      (id) =>
        id === model.id ||
        id === `${model.id}:latest` ||
        model.id === `${id}:latest`,
    ),
  }));
}

export const useOllamaStore = create<OllamaStore>((set, get) => ({
  status: null,
  statusCheckFailed: false,
  statusRevision: 0,
  isChecking: false,
  installedModels: [],
  recommendedModels: [],
  pullProgress: {},
  pullStages: {},
  pullingModels: new Set(),
  cancellingModels: new Set(),
  pullRevisions: {},
  pullDispatches: {},

  checkStatus: async () => {
    const revision = get().statusRevision + 1;
    set({
      statusRevision: revision,
      isChecking: true,
      statusCheckFailed: false,
    });
    try {
      const status = await invoke<OllamaStatus>("check_ollama_status");
      if (get().statusRevision !== revision) return get().status ?? status;
      set({
        status,
        installedModels: status.models,
        recommendedModels: annotateInventory(
          get().recommendedModels,
          status.models,
        ),
        isChecking: false,
        statusCheckFailed: Boolean(status.issue),
      });
      return status;
    } catch (e) {
      console.error("Failed to check Ollama status:", e);
      const fallback: OllamaStatus = {
        installed: false,
        setup_download_bytes: 0,
        running: false,
        models: [],
        can_install: false,
        can_start: false,
        local_only: true,
        issue: "Cannot check the configured Ollama server. Retry model status.",
      };
      if (get().statusRevision !== revision) return get().status ?? fallback;
      set({
        status: fallback,
        installedModels: [],
        recommendedModels: annotateInventory(get().recommendedModels, []),
        isChecking: false,
        statusCheckFailed: true,
      });
      return fallback;
    }
  },

  pullModel: async (modelName: string, intent = "download") => {
    if (get().pullingModels.has(modelName)) return "busy";
    const revision = (get().pullRevisions[modelName] ?? 0) + 1;
    set((state) => ({
      pullingModels: new Set(state.pullingModels).add(modelName),
      pullRevisions: { ...state.pullRevisions, [modelName]: revision },
      pullProgress: { ...state.pullProgress, [modelName]: 1 },
      pullStages: { ...state.pullStages, [modelName]: "preparing" },
    }));
    const subscriptions: (() => void)[] = [];
    try {
      subscriptions.push(
        await listen<OllamaPullProgress>("ollama-pull-progress", (event) => {
          if (
            event.payload.model === modelName &&
            get().pullRevisions[modelName] === revision
          )
            set((state) => ({
              pullProgress: {
                ...state.pullProgress,
                [modelName]: event.payload.percent,
              },
              pullStages: { ...state.pullStages, [modelName]: "downloading" },
            }));
        }),
      );
      if (intent === "refine")
        subscriptions.push(
          await listen<{
            model_id: string;
            stage: string;
            percentage?: number;
          }>("refine-download-progress", (event) => {
            if (
              event.payload.model_id !== modelName ||
              get().pullRevisions[modelName] !== revision ||
              ![
                "downloading_runtime",
                "installing_runtime",
                "starting_runtime",
              ].includes(event.payload.stage)
            )
              return;
            set((state) => ({
              pullStages: {
                ...state.pullStages,
                [modelName]: event.payload.stage,
              },
              pullProgress: {
                ...state.pullProgress,
                [modelName]: event.payload.percentage ?? 0,
              },
            }));
          }),
        );
      if (get().cancellingModels.has(modelName)) return "cancelled";
      set((state) => ({
        pullDispatches: { ...state.pullDispatches, [modelName]: revision },
      }));
      let outcome: RefineInstallOutcome;
      if (intent === "refine") {
        outcome = await invoke<RefineInstallOutcome>("install_refine_model", {
          providerId: "ollama",
          modelId: modelName,
          sourceRepoId: null,
          sourceFileName: null,
        });
      } else {
        outcome = await invoke<RefineInstallOutcome>("pull_ollama_model", {
          modelName,
        });
      }
      if (outcome === "cancelled") return outcome;
      set((state) => ({
        pullProgress: { ...state.pullProgress, [modelName]: 100 },
      }));
      await get().checkStatus();
      return "succeeded";
    } catch (e) {
      console.error("Failed to pull Ollama model:", { modelName, error: e });
      return "failed";
    } finally {
      set((state) => {
        if (state.pullRevisions[modelName] !== revision) return {};
        const pullingModels = new Set(state.pullingModels);
        pullingModels.delete(modelName);
        const cancellingModels = new Set(state.cancellingModels);
        cancellingModels.delete(modelName);
        return { pullingModels, cancellingModels };
      });
      for (const unsubscribe of subscriptions) unsubscribe();
    }
  },

  cancelPull: async (modelName: string) => {
    if (
      !get().pullingModels.has(modelName) ||
      get().cancellingModels.has(modelName)
    )
      return;
    const revision = get().pullRevisions[modelName];
    set((state) => ({
      cancellingModels: new Set(state.cancellingModels).add(modelName),
    }));
    if (get().pullDispatches[modelName] !== revision) return;
    try {
      await invoke("cancel_refine_model_install", {
        providerId: "ollama",
        modelId: modelName,
      });
    } catch (error) {
      if (get().pullRevisions[modelName] === revision)
        set((state) => {
          const cancellingModels = new Set(state.cancellingModels);
          cancellingModels.delete(modelName);
          return { cancellingModels };
        });
      throw error;
    }
  },

  deleteModel: async (modelName: string) => {
    try {
      await invoke("delete_ollama_model", { modelName });
      await get().checkStatus();
      return true;
    } catch (e) {
      console.error("Failed to delete Ollama model:", { modelName, error: e });
      return false;
    }
  },

  loadRecommendedModels: async () => {
    try {
      const models = await invoke<OllamaModelInfo[]>(
        "get_recommended_ollama_models",
      );
      set({
        recommendedModels: annotateInventory(models, get().installedModels),
      });
    } catch (e) {
      console.error("Failed to load recommended Ollama models:", e);
    }
  },
}));
