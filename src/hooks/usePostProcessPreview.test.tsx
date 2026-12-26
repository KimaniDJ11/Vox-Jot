import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({ listen: vi.fn(), resolve: vi.fn() }));
vi.mock("@/lib/tauriEvents", () => ({ listen: mocks.listen }));
vi.mock("@/bindings", () => ({
  commands: { resolvePostProcessPreview: mocks.resolve },
}));
import { usePostProcessPreview } from "./usePostProcessPreview";

describe("operation-owned previews", () => {
  let root: Root;
  let container: HTMLDivElement;
  let preview: ReturnType<typeof usePostProcessPreview>;
  let callbacks: Map<string, (event: { payload: unknown }) => void>;
  const onError = vi.fn();
  function Host() {
    preview = usePostProcessPreview(onError);
    return (
      <textarea
        value={preview.previewDraft}
        onChange={(event) => preview.setPreviewDraft(event.target.value)}
      />
    );
  }
  const show = (id: string) =>
    callbacks.get("post-process-preview-request")?.({
      payload: {
        request_id: id,
        source_text: "source",
        preview_text: id,
        translated_text: null,
        destination_label: null,
        origin: "post_process",
      },
    });

  beforeEach(async () => {
    (
      globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
    ).IS_REACT_ACT_ENVIRONMENT = true;
    callbacks = new Map();
    mocks.listen.mockImplementation(
      async (name: string, callback: (event: { payload: unknown }) => void) => {
        callbacks.set(name, callback);
        return vi.fn();
      },
    );
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
    await act(async () => root.render(<Host />));
  });
  afterEach(async () => {
    await act(async () => root.unmount());
    container.remove();
  });

  it("closes cancelled requests while ignoring a superseded request's closure", async () => {
    await act(async () => show("old"));
    await act(async () => show("new"));
    await act(async () =>
      callbacks.get("post-process-preview-closed")?.({ payload: "old" }),
    );
    expect(preview.pendingPreview?.request_id).toBe("new");
    await act(async () =>
      callbacks.get("post-process-preview-closed")?.({ payload: "new" }),
    );
    expect(preview.pendingPreview).toBeNull();
    expect(preview.previewDraft).toBe("");
  });

  it("an older acceptance cannot erase a newer request or its edit", async () => {
    let finish!: (result: { status: "ok"; data: null }) => void;
    mocks.resolve.mockImplementation(
      () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    );
    await act(async () => show("old"));
    let operation!: Promise<void>;
    await act(async () => {
      operation = preview.resolvePreview(true);
    });
    await act(async () => show("new"));
    await act(async () => preview.setPreviewDraft("new edited draft"));
    await act(async () => {
      finish({ status: "ok", data: null });
      await operation;
    });
    expect(preview.pendingPreview?.request_id).toBe("new");
    expect(preview.previewDraft).toBe("new edited draft");
    expect(preview.isResolvingPreview).toBe(false);
  });

  it("ignores an old command failure after cancellation and a new preview", async () => {
    let finish!: (result: { status: "error"; error: string }) => void;
    mocks.resolve.mockImplementation(
      () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    );
    await act(async () => show("old"));
    let operation!: Promise<void>;
    await act(async () => {
      operation = preview.resolvePreview(true);
    });
    await act(async () =>
      callbacks.get("post-process-preview-closed")?.({ payload: "old" }),
    );
    await act(async () => show("new"));
    await act(async () => {
      finish({ status: "error", error: "old request cancelled" });
      await operation;
    });
    expect(onError).not.toHaveBeenCalled();
    expect(preview.pendingPreview?.request_id).toBe("new");
  });

  it("deduplicates resolution and retains edits after a failed command", async () => {
    let finish!: (result: { status: "error"; error: string }) => void;
    mocks.resolve.mockImplementation(
      () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    );
    await act(async () => show("current"));
    await act(async () => preview.setPreviewDraft("edited"));
    let operation!: Promise<void>;
    await act(async () => {
      operation = preview.resolvePreview(true);
      void preview.resolvePreview(true);
    });
    expect(mocks.resolve).toHaveBeenCalledTimes(1);
    expect(mocks.resolve).toHaveBeenCalledWith("current", true, "edited");
    await act(async () => {
      finish({ status: "error", error: "IPC unavailable" });
      await operation;
    });
    expect(onError).toHaveBeenCalledWith("IPC unavailable");
    expect(preview.previewDraft).toBe("edited");
    expect(preview.isResolvingPreview).toBe(false);
  });
});
