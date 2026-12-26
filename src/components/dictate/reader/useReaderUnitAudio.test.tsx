import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { audioPlaybackFixture, deferred } from "@/test/audioPlaybackFixture";
import {
  readerDocumentFixture,
  readerSessionBridgeFixture,
} from "@/test/readerDocumentFixture";
import type { WebPlaybackIntent } from "@/bindings";
import { ReaderDocumentSession } from "./ReaderDocumentSession";
import type { ReadingUnit } from "./readerReadingUnits";
import { useReaderUnitAudio } from "./useReaderUnitAudio";

const mock = vi.hoisted(() => ({
  synthesize: vi.fn(),
  read: vi.fn(),
  create: vi.fn(),
  revoke: vi.fn(),
}));
vi.mock("./readerCommands", () => ({ synthesizeReaderUnit: mock.synthesize }));
vi.mock("@tauri-apps/plugin-fs", () => ({ readFile: mock.read }));
const unit: ReadingUnit = {
  id: "unit",
  text: "Fixture words",
  presetId: null,
  sectionIndex: 0,
  pageIndex: null,
  paragraphIndex: 0,
};

describe("Reader per-visit audio cache", () => {
  let root: Root;
  let element: HTMLDivElement;
  let f: ReturnType<typeof audioPlaybackFixture>;
  let session: ReaderDocumentSession;
  let document: ReturnType<typeof readerDocumentFixture>;
  let model: ReturnType<typeof useReaderUnitAudio>;
  const onRendered = vi.fn(async () => {});
  function Harness() {
    model = useReaderUnitAudio({
      document: document.handle,
      sessionKey: session.getSnapshot().revision,
      scope: session.scope(document),
      playbackRate: 1,
      language: null,
      onRendered,
    });
    return null;
  }
  const mount = async () => act(async () => root.render(<Harness />));
  const reopen = async () => {
    session.acceptOpen(session.beginOpen(document.path), document);
    await mount();
  };
  beforeEach(() => {
    (
      globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
    ).IS_REACT_ACT_ENVIRONMENT = true;
    element = window.document.createElement("div");
    window.document.body.append(element);
    root = createRoot(element);
    f = audioPlaybackFixture();
    session = new ReaderDocumentSession(readerSessionBridgeFixture());
    document = readerDocumentFixture();
    session.acceptOpen(session.beginOpen(document.path), document);
    onRendered.mockClear();
    mock.synthesize.mockReset();
    mock.read.mockReset();
    mock.create.mockReset();
    mock.revoke.mockReset();
    let nextUrl = 0;
    mock.create.mockImplementation(() => `blob:visit-${++nextUrl}`);
    vi.stubGlobal("URL", {
      createObjectURL: mock.create,
      revokeObjectURL: mock.revoke,
    });
    mock.read.mockResolvedValue(new Uint8Array([1, 2, 3]));
    mock.synthesize.mockImplementation(
      async (_id: string, intent: WebPlaybackIntent) => ({
        session: await f.bridge.begin(intent),
        render: {
          path: "/fixture.wav",
          duration_ms: 1000,
          words: [],
          cache_hit: false,
          aligned: false,
        },
      }),
    );
  });
  afterEach(async () => {
    await act(async () => root.unmount());
    f.coordinator.dispose();
    element.remove();
    vi.unstubAllGlobals();
  });

  it("rejects late current and prefetched native results before reading files or allocating URLs", async () => {
    const gate = deferred<void>();
    const normal = mock.synthesize.getMockImplementation()!;
    mock.synthesize.mockImplementation(async (...args) => {
      const value = await normal(...args);
      await gate.promise;
      return value;
    });
    await mount();
    const lease = f.coordinator.begin(() => {}, false);
    const current = model.loadUnit(unit, lease).catch((error) => error);
    const prefetch = model
      .loadUnit({ ...unit, id: "prefetch" }, lease, false)
      .catch((error) => error);
    await act(async () => {
      await lease.intentReady;
    });
    await reopen();
    gate.resolve();
    expect((await current).message).toMatch(/cancelled|replaced/i);
    expect((await prefetch).message).toMatch(/cancelled|replaced/i);
    expect(mock.read).not.toHaveBeenCalled();
    expect(mock.create).not.toHaveBeenCalled();
    expect(onRendered).not.toHaveBeenCalled();
  });

  it("fences an already-started file read when the book is reopened", async () => {
    const read = deferred<Uint8Array>();
    mock.read.mockReturnValueOnce(read.promise);
    await mount();
    const lease = f.coordinator.begin(() => {}, false);
    const current = model.loadUnit(unit, lease).catch((error) => error);
    await act(async () => {
      await lease.ready;
    });
    expect(mock.read).toHaveBeenCalledTimes(1);
    await reopen();
    read.resolve(new Uint8Array([1, 2]));
    expect((await current).message).toMatch(/cancelled|replaced/i);
    expect(mock.create).not.toHaveBeenCalled();
  });

  it("releases old URLs exactly once and does not reuse their values for the same book ID", async () => {
    await mount();
    const first = f.coordinator.begin(() => {}, false);
    expect((await model.loadUnit(unit, first)).src).toBe("blob:visit-1");
    expect((await model.loadUnit(unit, first)).src).toBe("blob:visit-1");
    expect(mock.synthesize).toHaveBeenCalledTimes(1);
    await reopen();
    expect(mock.revoke.mock.calls).toEqual([["blob:visit-1"]]);
    const second = f.coordinator.begin(() => {}, false);
    expect((await model.loadUnit(unit, second)).src).toBe("blob:visit-2");
    expect(mock.synthesize).toHaveBeenCalledTimes(2);
  });

  it("retries a failed render rather than caching its failure", async () => {
    mock.synthesize.mockRejectedValueOnce(new Error("Provider failed"));
    await mount();
    const lease = f.coordinator.begin(() => {}, false);
    await expect(model.loadUnit(unit, lease)).rejects.toThrow(
      "Provider failed",
    );
    expect((await model.loadUnit(unit, lease)).src).toBe("blob:visit-1");
    expect(mock.synthesize).toHaveBeenCalledTimes(2);
  });
});
