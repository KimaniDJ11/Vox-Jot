import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
const mocks = vi.hoisted(() => ({
  start: vi.fn(),
  stop: vi.fn(),
  cancel: vi.fn(),
}));
vi.mock("@/bindings", () => ({
  commands: {
    voiceSampleStart: mocks.start,
    voiceSampleStop: mocks.stop,
    voiceSampleCancel: mocks.cancel,
  },
}));
import { useVoiceSampleRecording } from "./useVoiceSampleRecording";
import { pcmFixture } from "@/test/pcmFixture";
const deferred = <T,>() => {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
};

describe("scoped voice sample recording", () => {
  let root: Root;
  let container: HTMLDivElement;
  let recorder: ReturnType<typeof useVoiceSampleRecording>;
  function Host() {
    recorder = useVoiceSampleRecording();
    return null;
  }
  beforeEach(async () => {
    (
      globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
    ).IS_REACT_ACT_ENVIRONMENT = true;
    mocks.start.mockResolvedValue({ status: "ok", data: null });
    mocks.stop.mockResolvedValue({ status: "ok", data: pcmFixture() });
    mocks.cancel.mockResolvedValue(undefined);
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
    await act(async () => root.render(<Host />));
  });
  afterEach(async () => {
    await act(async () => root.unmount());
    container.remove();
  });

  it("represents pending startup honestly and prevents same-event duplicate starts", async () => {
    const pending = deferred<{ status: "ok"; data: null }>();
    mocks.start.mockReturnValueOnce(pending.promise);
    let operation!: Promise<boolean>;
    await act(async () => {
      operation = recorder.start();
      expect(await recorder.start()).toBe(false);
    });
    expect(recorder.phase).toBe("starting");
    expect(recorder.isActive).toBe(true);
    expect(mocks.start).toHaveBeenCalledTimes(1);
    await act(async () => {
      pending.resolve({ status: "ok", data: null });
      expect(await operation).toBe(true);
    });
    expect(recorder.phase).toBe("recording");
    const id = mocks.start.mock.calls[0][0];
    let sample!: Awaited<ReturnType<typeof recorder.stop>>;
    await act(async () => {
      sample = await recorder.stop();
    });
    expect(mocks.stop).toHaveBeenCalledExactlyOnceWith(id);
    expect(sample?.wavBytes).toEqual(pcmFixture());
    expect(sample?.isCurrent()).toBe(true);
    expect(recorder.phase).toBe("idle");
    await act(async () => {
      await recorder.start();
    });
    expect(sample?.isCurrent()).toBe(false);
  });

  it("cancels pending start and ignores late readiness without touching a newer recording", async () => {
    const pending = deferred<{ status: "ok"; data: null }>();
    mocks.start.mockReturnValueOnce(pending.promise);
    let operation!: Promise<boolean>;
    await act(async () => {
      operation = recorder.start();
    });
    const oldId = mocks.start.mock.calls[0][0];
    await act(async () => recorder.cancel());
    await act(async () => {
      await recorder.start();
    });
    const newId = mocks.start.mock.calls[1][0];
    expect(newId).not.toBe(oldId);
    await act(async () => {
      pending.resolve({ status: "ok", data: null });
      expect(await operation).toBe(false);
    });
    expect(recorder.phase).toBe("recording");
    expect(mocks.cancel).toHaveBeenCalledWith(oldId);
    expect(mocks.cancel).not.toHaveBeenCalledWith(newId);
  });

  it("unmount cancels pending start and native stop with their own IDs", async () => {
    const start = deferred<{ status: "ok"; data: null }>();
    mocks.start.mockReturnValueOnce(start.promise);
    let starting!: Promise<boolean>;
    await act(async () => {
      starting = recorder.start();
    });
    const oldId = mocks.start.mock.calls[0][0];
    await act(async () => root.render(null));
    expect(mocks.cancel).toHaveBeenCalledWith(oldId);
    await act(async () => {
      start.resolve({ status: "ok", data: null });
      await starting;
    });
    await act(async () => root.render(<Host />));
    await act(async () => {
      await recorder.start();
    });
    const newId = mocks.start.mock.calls[1][0];
    const stop = deferred<{ status: "ok"; data: number[] }>();
    mocks.stop.mockReturnValueOnce(stop.promise);
    let stopping!: ReturnType<typeof recorder.stop>;
    await act(async () => {
      stopping = recorder.stop();
    });
    expect(recorder.phase).toBe("stopping");
    await act(async () => root.render(null));
    expect(mocks.cancel).toHaveBeenCalledWith(newId);
    await act(async () => {
      stop.resolve({ status: "ok", data: [1, 2] });
      expect(await stopping).toBeNull();
    });
  });

  it("start and stop failures release UI ownership and remain retryable", async () => {
    mocks.start.mockResolvedValueOnce({
      status: "error",
      error: "permission denied",
    });
    await act(async () => {
      await expect(recorder.start()).rejects.toThrow("permission denied");
    });
    expect(recorder.phase).toBe("idle");
    await act(async () => {
      await recorder.start();
    });
    mocks.stop.mockResolvedValueOnce({
      status: "error",
      error: "device disconnected",
    });
    await act(async () => {
      await expect(recorder.stop()).rejects.toThrow("device disconnected");
    });
    expect(recorder.phase).toBe("idle");
    await act(async () => {
      await recorder.start();
    });
    expect(recorder.phase).toBe("recording");
  });

  it("duplicate stop never dispatches twice, and a completed sample cannot update a closed view", async () => {
    await act(async () => {
      await recorder.start();
    });
    const pending = deferred<{ status: "ok"; data: number[] }>();
    mocks.stop.mockReturnValueOnce(pending.promise);
    let operation!: ReturnType<typeof recorder.stop>;
    await act(async () => {
      operation = recorder.stop();
      expect(await recorder.stop()).toBeNull();
    });
    let sample!: Awaited<typeof operation>;
    await act(async () => {
      pending.resolve({ status: "ok", data: [1, 2] });
      sample = await operation;
    });
    expect(mocks.stop).toHaveBeenCalledTimes(1);
    await act(async () => root.render(null));
    expect(sample?.isCurrent()).toBe(false);
  });

  it("stop during pending startup cancels without manufacturing audio", async () => {
    const pending = deferred<{ status: "ok"; data: null }>();
    mocks.start.mockReturnValueOnce(pending.promise);
    let operation!: Promise<boolean>;
    await act(async () => {
      operation = recorder.start();
    });
    await act(async () => {
      expect(await recorder.stop()).toBeNull();
    });
    expect(mocks.stop).not.toHaveBeenCalled();
    expect(recorder.phase).toBe("idle");
    await act(async () => {
      pending.resolve({ status: "ok", data: null });
      expect(await operation).toBe(false);
    });
  });
});
