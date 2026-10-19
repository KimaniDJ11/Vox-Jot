import { act } from "react";
import { createRoot } from "react-dom/client";
import {
  afterAll,
  beforeAll,
  beforeEach,
  describe,
  expect,
  it,
  vi,
} from "vitest";
import type { OcrModelDescriptor } from "@/bindings";

const mocks = vi.hoisted(() => ({
  commands: {
    getOcrModelCatalog: vi.fn(),
    getActiveOcrDownloads: vi.fn(),
    prepareOcrRuntime: vi.fn(),
    importOcrModelFromDisk: vi.fn(),
    downloadOcrModel: vi.fn(),
    deleteOcrModel: vi.fn(),
    setOcrModelSelection: vi.fn(),
    setModelHubNativeDialogActive: vi.fn(),
    cancelArtifactDownload: vi.fn(),
  },
  pickFolder: vi.fn(),
  listeners: new Map<string, (event: { payload: unknown }) => void>(),
}));
vi.mock("@/bindings", () => ({ commands: mocks.commands }));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, options?: Record<string, unknown>) =>
      String(options?.defaultValue ?? key).replace(
        /\{\{(\w+)\}\}/g,
        (_, name) => String(options?.[name] ?? name),
      ),
  }),
}));
vi.mock("@/hooks/useSettings", () => ({
  useSettingsSlice: () => ({
    screen_context_ocr_engine: "native_then_backup",
    screen_context_ocr_neural_model_id: null,
  }),
  useUpdateSetting: () => vi.fn(),
}));
vi.mock("@/hooks/usePortalTarget", () => ({ usePortalTarget: () => null }));
vi.mock("@/hooks/useTauriEvent", () => ({
  useTauriEvent: (
    name: string,
    callback: (event: { payload: unknown }) => void,
  ) => {
    mocks.listeners.set(name, callback);
  },
}));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: vi.fn() }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: mocks.pickFolder }));

import OcrEnginesSection from "./OcrEnginesSection";

const model: OcrModelDescriptor = {
  id: "qwen2.5-vl-3b",
  title: "Qwen2.5 VL 3B",
  vendor: "Qwen",
  description: "OCR model",
  source_kind: "hugging_face",
  backend: "transformers_vl",
  size_hint_label: "6 GB",
  languages_label: "Multilingual",
  installed: true,
  storage_location: "local",
  install_path: "/managed/ocr/qwen",
  selected: false,
  runnable: false,
  hf_repo_id: "Qwen/Qwen2.5-VL-3B-Instruct",
  license_label: "Qwen Research License",
  upstream_url: "https://huggingface.co/Qwen/Qwen2.5-VL-3B-Instruct",
  hf_repo_url: "https://huggingface.co/Qwen/Qwen2.5-VL-3B-Instruct",
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

async function view() {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  await act(async () => {
    root.render(<OcrEnginesSection />);
  });
  const button = (label: string) =>
    Array.from(container.querySelectorAll("button")).find(
      (b) => b.getAttribute("aria-label") === label || b.textContent === label,
    );
  return {
    container,
    button,
    async cleanup() {
      await act(async () => root.unmount());
      container.remove();
    },
  };
}
async function emit(stage: string, error?: string) {
  await act(async () => {
    mocks.listeners.get("ocr-download-progress")?.({
      payload: { catalog_id: model.id, stage, percentage: 50, error },
    });
  });
}
async function cancel(v: Awaited<ReturnType<typeof view>>) {
  await act(async () => v.button("Cancel download")!.click());
  await act(async () => v.button("Cancel download")!.click());
}

describe("OCR runtime preparation cancellation", () => {
  const environment = globalThis as typeof globalThis & {
    IS_REACT_ACT_ENVIRONMENT?: boolean;
  };
  const originalActEnvironment = environment.IS_REACT_ACT_ENVIRONMENT;
  beforeAll(() => {
    environment.IS_REACT_ACT_ENVIRONMENT = true;
  });
  afterAll(() => {
    environment.IS_REACT_ACT_ENVIRONMENT = originalActEnvironment;
  });
  beforeEach(() => {
    vi.clearAllMocks();
    mocks.listeners.clear();
    mocks.commands.getOcrModelCatalog.mockResolvedValue({
      status: "ok",
      data: { install_root: "/managed/ocr", models: [model] },
    });
    mocks.commands.getActiveOcrDownloads.mockResolvedValue([]);
    mocks.commands.setModelHubNativeDialogActive.mockResolvedValue({
      status: "ok",
      data: null,
    });
    mocks.pickFolder.mockResolvedValue("/chosen/model");
    mocks.commands.cancelArtifactDownload.mockResolvedValue({
      status: "ok",
      data: null,
    });
  });

  it.each(["runtime-downloading", "runtime-installing"])(
    "keeps cancellation pending through acknowledgment during %s, then permits retry after native drain",
    async (stage) => {
      const native = deferred<{ status: string; error: string }>();
      mocks.commands.prepareOcrRuntime.mockReturnValueOnce(native.promise);
      const v = await view();
      try {
        await act(async () =>
          v.button("Set up OCR runtime for Qwen2.5 VL 3B")!.click(),
        );
        await emit(stage);
        expect(v.button("Cancel download")).toBeDefined();
        await cancel(v);
        expect(mocks.commands.cancelArtifactDownload).toHaveBeenCalledWith(
          "ocr",
          model.id,
        );
        expect(v.container.textContent).toContain("Cancelling download...");
        expect(v.button("Cancel download")?.disabled).toBe(true);
        await act(async () =>
          native.resolve({ status: "error", error: "Download cancelled." }),
        );
        expect(v.container.textContent).toContain("Download cancelled");
        expect(v.button("Resume")).toBeDefined();
      } finally {
        await v.cleanup();
      }
    },
  );

  it("makes a failed cancel request retryable without claiming the installation stopped", async () => {
    mocks.commands.prepareOcrRuntime.mockReturnValueOnce(new Promise(() => {}));
    mocks.commands.cancelArtifactDownload.mockResolvedValueOnce({
      status: "error",
      error: "Cancellation could not be requested.",
    });
    const v = await view();
    try {
      await act(async () =>
        v.button("Set up OCR runtime for Qwen2.5 VL 3B")!.click(),
      );
      await cancel(v);
      expect(v.container.textContent).toContain(
        "Cancellation could not be requested.",
      );
      expect(v.button("Cancel download")?.disabled).toBe(false);
      expect(v.container.textContent).not.toContain("Download cancelled");
    } finally {
      await v.cleanup();
    }
  });

  it("ignores a late cancel acknowledgment error after a native terminal result", async () => {
    mocks.commands.getActiveOcrDownloads.mockResolvedValue([model.id]);
    const ack = deferred<{ status: string; error: string }>();
    mocks.commands.cancelArtifactDownload.mockReturnValueOnce(ack.promise);
    const v = await view();
    try {
      await emit("runtime-installing");
      await cancel(v);
      await emit("failed", "Download cancelled.");
      await act(async () =>
        ack.resolve({ status: "error", error: "Old request ended." }),
      );
      expect(v.container.textContent).not.toContain("Old request ended.");
      expect(v.button("Resume")).toBeDefined();
    } finally {
      await v.cleanup();
    }
  });
  it("keeps folder-copy cancellation owned through validation and terminal events, then retries the same chosen source", async () => {
    mocks.commands.getOcrModelCatalog.mockResolvedValue({
      status: "ok",
      data: {
        install_root: "/managed/ocr",
        models: [{ ...model, installed: false }],
      },
    });
    const first = deferred<{ status: string; error: string }>();
    const second = deferred<{ status: string; data: OcrModelDescriptor }>();
    mocks.commands.importOcrModelFromDisk
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise);
    const v = await view();
    try {
      await act(async () => v.button("Import from folder")!.click());
      expect(mocks.commands.importOcrModelFromDisk).toHaveBeenCalledWith(
        model.id,
        "/chosen/model",
        false,
      );
      await emit("importing");
      expect(v.button("Cancel download")).toBeDefined();
      await cancel(v);
      await emit("installing");
      await emit("complete");
      expect(v.container.textContent).toContain("Cancelling download...");
      expect(v.button("Cancel download")?.disabled).toBe(true);
      await act(async () =>
        first.resolve({ status: "error", error: "Download cancelled." }),
      );
      expect(v.container.textContent).toContain("Download cancelled");
      expect(v.button("Resume")).toBeDefined();
      await act(async () => v.button("Resume")!.click());
      expect(mocks.pickFolder).toHaveBeenCalledTimes(1);
      expect(mocks.commands.importOcrModelFromDisk).toHaveBeenNthCalledWith(
        2,
        model.id,
        "/chosen/model",
        false,
      );
      expect(mocks.commands.downloadOcrModel).not.toHaveBeenCalled();
      mocks.commands.getOcrModelCatalog.mockResolvedValue({
        status: "ok",
        data: {
          install_root: "/managed/ocr",
          models: [{ ...model, installed: true, runnable: true }],
        },
      });
      await act(async () =>
        second.resolve({ status: "ok", data: { ...model, runnable: true } }),
      );
      expect(v.container.querySelector('[role="progressbar"]')).toBeNull();
      expect(mocks.commands.setOcrModelSelection).not.toHaveBeenCalled();
    } finally {
      await v.cleanup();
    }
  });
  it("makes replacement reachable without deleting first and confirms the exact target before native import", async () => {
    mocks.commands.importOcrModelFromDisk.mockResolvedValue({
      status: "error",
      error: "The OCR model is in use; prior files preserved.",
    });
    const v = await view();
    try {
      await act(async () => v.button("Replace from folder")!.click());
      expect(mocks.commands.importOcrModelFromDisk).not.toHaveBeenCalled();
      expect(v.container.textContent).toContain(
        "current model stays available",
      );
      await act(async () => v.button("Cancel")!.click());
      expect(mocks.commands.importOcrModelFromDisk).not.toHaveBeenCalled();
      await act(async () => v.button("Replace from folder")!.click());
      await act(async () => v.button("Replace")!.click());
      expect(mocks.commands.importOcrModelFromDisk).toHaveBeenCalledWith(
        model.id,
        "/chosen/model",
        true,
      );
      expect(mocks.commands.deleteOcrModel).not.toHaveBeenCalled();
      expect(v.container.textContent).toContain("prior files preserved");
      await act(async () =>
        mocks.listeners.get("external-model-storage-changed")?.({
          payload: null,
        }),
      );
      expect(v.container.textContent).toContain("prior files preserved");
    } finally {
      await v.cleanup();
    }
  });
  it("a folder-picker cancellation does not start work and always closes native dialog ownership", async () => {
    mocks.pickFolder.mockResolvedValueOnce(null);
    const v = await view();
    try {
      await act(async () => v.button("Replace from folder")!.click());
      expect(mocks.commands.importOcrModelFromDisk).not.toHaveBeenCalled();
      expect(
        mocks.commands.setModelHubNativeDialogActive,
      ).toHaveBeenNthCalledWith(1, true);
      expect(
        mocks.commands.setModelHubNativeDialogActive,
      ).toHaveBeenLastCalledWith(false);
    } finally {
      await v.cleanup();
    }
  });
  it("leaving the model view fences late import results without selecting or starting another operation", async () => {
    mocks.commands.getOcrModelCatalog.mockResolvedValue({
      status: "ok",
      data: {
        install_root: "/managed/ocr",
        models: [{ ...model, installed: false }],
      },
    });
    const native = deferred<{ status: string; data: OcrModelDescriptor }>();
    mocks.commands.importOcrModelFromDisk.mockReturnValueOnce(native.promise);
    const v = await view();
    await act(async () => v.button("Import from folder")!.click());
    await v.cleanup();
    await act(async () => native.resolve({ status: "ok", data: model }));
    expect(mocks.commands.setOcrModelSelection).not.toHaveBeenCalled();
    expect(mocks.commands.importOcrModelFromDisk).toHaveBeenCalledTimes(1);
  });
  it("keeps an import failure separate from a catalog transport failure and clears only the recovered resource", async () => {
    mocks.commands.importOcrModelFromDisk.mockResolvedValue({
      status: "error",
      error: "The model source is incomplete.",
    });
    const v = await view();
    try {
      await act(async () => v.button("Replace from folder")!.click());
      await act(async () => v.button("Replace")!.click());
      expect(v.container.textContent).toContain("source is incomplete");
      mocks.commands.getOcrModelCatalog.mockRejectedValueOnce(
        new Error("The catalog connection ended."),
      );
      await act(async () =>
        mocks.listeners.get("external-model-storage-changed")?.({
          payload: null,
        }),
      );
      expect(
        v.container.querySelector('[role="alert"]')?.textContent,
      ).toContain("source is incomplete");
      await act(async () => v.button("Dismiss")!.click());
      expect(
        v.container.querySelector('[role="alert"]')?.textContent,
      ).toContain("catalog connection ended");
      await act(async () =>
        mocks.listeners.get("external-model-storage-changed")?.({
          payload: null,
        }),
      );
      expect(v.container.querySelector('[role="alert"]')).toBeNull();
      expect(v.container.textContent).toContain("source is incomplete");
    } finally {
      await v.cleanup();
    }
  });
});
