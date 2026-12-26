import { act } from "react";
import { createRoot } from "react-dom/client";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ModelInfo, DomainCatalog, ModelReadinessState } from "@/bindings";

const mock = vi.hoisted(() => ({
  catalog: vi.fn<() => Promise<DomainCatalog>>(),
  models: [] as ModelInfo[],
}));
vi.mock("@/lib/modelPlatform", () => ({
  getModelCatalog: mock.catalog,
}));
vi.mock("@/stores/modelStore", () => ({
  useModelStore: () => ({
    models: mock.models,
    currentModel: "small",
    downloadingModels: {},
    downloadProgress: {},
    downloadStats: {},
    extractingModels: {},
    cancellingModels: {},
    loading: false,
    error: null,
    downloadModel: vi.fn(),
    cancelDownload: vi.fn(),
    selectModel: vi.fn(),
    deleteModel: vi.fn(),
  }),
}));
vi.mock("react-i18next", async (importOriginal) => ({
  ...(await importOriginal<typeof import("react-i18next")>()),
  useTranslation: () => ({
    t: (key: string, options?: { defaultValue?: string }) =>
      options?.defaultValue ?? key,
  }),
}));
vi.mock("@/components/model-hub/ModelListControls", () => ({
  default: () => null,
}));
import { ModelsSettings } from "./ModelsSettings";

function catalog(state: ModelReadinessState): DomainCatalog {
  return {
    providers: [],
    models: [
      {
        id: "small",
        provider_id: "stt_whisper",
        domain: "stt",
        source_kind: "builtin",
        label: "Small",
        description: "Small model",
        installed: true,
        selected: true,
        active: state === "ready",
        runnable: state === "ready",
        downloadable: true,
        source_label: "Whisper",
        source_url: null,
        license_label: null,
        locale: null,
        supported_languages: ["en"],
        runtime: {
          id: "whisper",
          label: "Whisper",
          engine_family: "whisper",
          auto_routed: true,
        },
        readiness_status: state,
        readiness_issues: [],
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
        delivery_support: {
          expressiveness_mode: "unsupported",
          advanced_controls: [],
        },
      },
    ],
  };
}

beforeEach(() => {
  mock.models = [
    {
      id: "small",
      name: "Small",
      description: "Small model",
      filename: "small.bin",
      url: null,
      sha256: null,
      size_mb: 400,
      is_downloaded: true,
      is_downloading: false,
      is_directory: false,
      engine_type: "Whisper",
      accuracy_score: 0.8,
      speed_score: 0.8,
      supports_translation: false,
      is_recommended: false,
      supported_languages: ["en"],
      is_custom: false,
    },
  ];
});

async function render() {
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  const refresh = async () =>
    act(async () =>
      root.render(<ModelsSettings showActiveModelBanner={false} />),
    );
  await refresh();
  return {
    container,
    refresh,
    cleanup: async () => {
      await act(async () => root.unmount());
      container.remove();
    },
  };
}

describe("STT readiness refresh", () => {
  it.each([false, true])(
    "ignores superseded response including stale error=%s",
    async (reject) => {
      let resolveOld!: (value: DomainCatalog) => void;
      let rejectOld!: (reason: Error) => void;
      mock.catalog.mockReturnValueOnce(
        new Promise((resolve, fail) => {
          resolveOld = resolve;
          rejectOld = fail;
        }),
      );
      const view = await render();
      mock.models = [...mock.models];
      mock.catalog.mockResolvedValueOnce(catalog("ready"));
      await view.refresh();
      expect(view.container.textContent).toContain("Ready");
      await act(async () => {
        if (reject) rejectOld(new Error("Stale snapshot"));
        else resolveOld(catalog("installed"));
      });
      expect(view.container.textContent).toContain("Ready");
      expect(view.container.querySelector('[role="alert"]')).toBeNull();
      await view.cleanup();
    },
  );

  it("clears stale readiness on failure and lets the user retry", async () => {
    mock.catalog.mockResolvedValueOnce(catalog("ready"));
    const view = await render();
    expect(view.container.textContent).toContain("Ready");
    mock.models = [...mock.models];
    mock.catalog.mockRejectedValueOnce(
      new Error("Readiness snapshot unavailable"),
    );
    await view.refresh();
    expect(view.container.textContent).not.toContain("Ready");
    expect(view.container.textContent).toContain("Selected");
    const alert = view.container.querySelector('[role="alert"]');
    expect(alert?.textContent).toContain("Readiness snapshot unavailable");
    mock.catalog.mockResolvedValueOnce(catalog("preparing"));
    await act(async () => {
      (alert?.querySelector("button") as HTMLButtonElement).click();
    });
    expect(view.container.querySelector('[role="alert"]')).toBeNull();
    expect(view.container.textContent).toContain("Preparing");
    await view.cleanup();
  });
});
