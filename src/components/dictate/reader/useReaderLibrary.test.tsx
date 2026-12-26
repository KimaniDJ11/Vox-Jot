import { act, StrictMode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { deferred } from "@/test/audioPlaybackFixture";
import type { ReaderLibraryItem } from "./readerLibrary";
import { useReaderLibrary } from "./useReaderLibrary";

const f = vi.hoisted(() => ({ list: vi.fn(), listen: vi.fn() }));
vi.mock("./readerCommands", () => ({ listReaderDocuments: f.list }));
vi.mock("@tauri-apps/api/event", () => ({ listen: f.listen }));
const item = (id: number): ReaderLibraryItem => ({
  id: String(id),
  path: `/${id}.txt`,
  name: `${id}.txt`,
  kind: "text",
  sizeBytes: 1,
  sourceModifiedMs: null,
  wordCount: 1,
  pageCount: 1,
  sectionCount: 1,
  extractionEngine: "fixture",
  thumbnailDataUrl: null,
  openedAt: id,
});

describe("Reader native library projection", () => {
  let root: Root;
  let element: HTMLDivElement;
  let model: ReturnType<typeof useReaderLibrary>;
  let update: () => void;
  let stop: ReturnType<typeof vi.fn<() => void>>;
  let mounted: boolean;
  function Harness() {
    model = useReaderLibrary();
    return <output>{model.library.map((row) => row.name).join(",")}</output>;
  }
  const mount = () =>
    act(async () => {
      root.render(<Harness />);
    });
  beforeEach(() => {
    (
      globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
    ).IS_REACT_ACT_ENVIRONMENT = true;
    element = document.createElement("div");
    document.body.append(element);
    root = createRoot(element);
    mounted = true;
    stop = vi.fn();
    f.list.mockResolvedValue([]);
    f.listen.mockImplementation(
      async (_event: string, callback: () => void) => {
        update = callback;
        return stop;
      },
    );
    const values = new Map<string, string>();
    vi.stubGlobal("localStorage", {
      getItem: (key: string) => values.get(key) ?? null,
      setItem: (key: string, value: string) => values.set(key, value),
      removeItem: (key: string) => values.delete(key),
    });
  });
  afterEach(async () => {
    if (mounted) await act(async () => root.unmount());
    element.remove();
    vi.unstubAllGlobals();
  });

  it("never adopts browser rows and removes the retired library key", async () => {
    window.localStorage.setItem(
      "voxjot:reader-document-library:v2",
      JSON.stringify([item(999)]),
    );
    const native = deferred<ReaderLibraryItem[]>();
    f.list.mockReturnValue(native.promise);
    await mount();
    expect(model.library).toEqual([]);
    expect(model.loading).toBe(true);
    expect(
      window.localStorage.getItem("voxjot:reader-document-library:v2"),
    ).toBeNull();
    await act(async () => native.resolve([]));
    expect(model.library).toEqual([]);
    expect(model.loading).toBe(false);
  });

  it("keeps every native row beyond the former 48-item limit", async () => {
    const rows = Array.from({ length: 200 }, (_, id) => item(id));
    f.list.mockResolvedValue(rows);
    await mount();
    expect(model.library).toHaveLength(200);
    expect(model.library[199]).toEqual(item(199));
    expect(
      window.localStorage.getItem("voxjot:reader-document-library:v2"),
    ).toBeNull();
  });

  it("coalesces concurrent refreshes and rejects an older native snapshot", async () => {
    await mount();
    f.list.mockClear();
    const old = deferred<ReaderLibraryItem[]>();
    const latest = deferred<ReaderLibraryItem[]>();
    f.list.mockReturnValueOnce(old.promise).mockReturnValueOnce(latest.promise);
    await act(async () => {
      model.refresh();
      model.refresh();
      update();
      model.refresh();
    });
    expect(f.list).toHaveBeenCalledTimes(1);
    await act(async () => old.resolve([item(1)]));
    expect(model.library).toEqual([]);
    expect(f.list).toHaveBeenCalledTimes(2);
    await act(async () => latest.resolve([item(2)]));
    expect(model.library).toEqual([item(2)]);
  });

  it("native empty notifications clear a prior list, including after deletion", async () => {
    f.list.mockResolvedValue([item(1)]);
    await mount();
    expect(model.library).toEqual([item(1)]);
    f.list.mockResolvedValue([]);
    await act(async () => update());
    expect(model.library).toEqual([]);
  });

  it("keeps rows on native failure and supports an explicit retry", async () => {
    f.list.mockResolvedValue([item(1)]);
    await mount();
    f.list.mockRejectedValue(new Error("Archive temporarily unavailable"));
    await act(async () => model.refresh());
    expect(model.library).toEqual([item(1)]);
    expect(model.error).toContain("Archive temporarily unavailable");
    f.list.mockResolvedValue([item(2)]);
    await act(async () => model.retry());
    expect(model.library).toEqual([item(2)]);
    expect(model.error).toBe("");
    expect(stop).toHaveBeenCalledTimes(1);
  });

  it("a successful list cannot erase a failed update subscription and retry reconnects", async () => {
    f.listen.mockRejectedValueOnce(new Error("Updates disconnected"));
    await mount();
    expect(model.error).toContain("Updates disconnected");
    f.list.mockResolvedValue([item(1)]);
    await act(async () => model.refresh());
    expect(model.library).toEqual([item(1)]);
    expect(model.error).toContain("Updates disconnected");
    await act(async () => model.retry());
    expect(model.error).toBe("");
    expect(f.listen).toHaveBeenCalledTimes(2);
  });

  it("closes a late listener after unmount without adopting its old query", async () => {
    const listing = deferred<ReaderLibraryItem[]>();
    const subscription = deferred<() => void>();
    f.list.mockReturnValue(listing.promise);
    f.listen.mockReturnValue(subscription.promise);
    await mount();
    await act(async () => root.unmount());
    mounted = false;
    await act(async () => {
      subscription.resolve(stop);
      listing.resolve([item(1)]);
    });
    expect(stop).toHaveBeenCalledTimes(1);
    expect(element.textContent).toBe("");
  });

  it("storage access failures cannot turn disposable browser metadata into an authority", async () => {
    const remove = vi
      .spyOn(Storage.prototype, "removeItem")
      .mockImplementation(() => {
        throw new Error("Storage disabled");
      });
    f.list.mockResolvedValue([item(7)]);
    await mount();
    expect(model.library).toEqual([item(7)]);
    expect(model.error).toBe("");
    remove.mockRestore();
  });
  it("a closed event bridge during unmount cannot crash the Reader surface", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    await mount();
    stop.mockImplementation(() => {
      throw new Error("bridge closed");
    });
    await act(async () => root.unmount());
    mounted = false;
    expect(warn).toHaveBeenCalledWith(
      "Reader library subscription cleanup failed:",
      expect.any(Error),
    );
  });
  it("StrictMode remount rejects the old query and keeps one usable subscription", async () => {
    const first = deferred<ReaderLibraryItem[]>();
    f.list.mockReturnValueOnce(first.promise).mockResolvedValue([item(2)]);
    await act(async () =>
      root.render(
        <StrictMode>
          <Harness />
        </StrictMode>,
      ),
    );
    await act(async () => first.resolve([item(1)]));
    expect(model.library).toEqual([item(2)]);
    expect(f.listen).toHaveBeenCalledTimes(2);
    expect(stop).toHaveBeenCalledTimes(1);
    f.list.mockResolvedValue([item(3)]);
    await act(async () => update());
    expect(model.library).toEqual([item(3)]);
  });
});
