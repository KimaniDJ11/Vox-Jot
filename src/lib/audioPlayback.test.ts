import { describe, expect, it, vi } from "vitest";
import { audioPlaybackFixture, deferred } from "@/test/audioPlaybackFixture";
import type { WebAudioPolicy, WebPlaybackSession } from "@/bindings";

describe("native-owned web playback", () => {
  it("accepts current and prefetch receipts from the render call without a separate begin RPC", async () => {
    const f = audioPlaybackFixture();
    const renderAdmission = f.bridge.begin;
    f.bridge.begin = vi.fn(renderAdmission);
    const interrupted = vi.fn();
    const lease = f.coordinator.begin(interrupted, false);
    const intent = await lease.intentReady;
    expect(f.bridge.begin).not.toHaveBeenCalled();
    lease.accept(await renderAdmission(intent));
    expect(await lease.ready).toBe(1);
    lease.accept(await renderAdmission(intent));
    expect(f.started).toEqual([1]);
    expect(f.bridge.begin).not.toHaveBeenCalled();
    f.record();
    f.finishRecording();
    expect(() => lease.accept({ session_id: 1, policy: f.state })).toThrow(
      "cancelled",
    );
    expect(interrupted).toHaveBeenCalledTimes(1);
    expect(f.started).toEqual([1]);
  });

  it("retains native-admitted pending rendering during noninterrupting recording", async () => {
    const f = audioPlaybackFixture();
    const interrupted = vi.fn();
    const lease = f.coordinator.begin(interrupted, false);
    const intent = await lease.intentReady;
    const receipt = await f.bridge.begin(intent);
    f.record(false);
    expect(lease.signal.aborted).toBe(false);
    lease.accept(receipt);
    expect(await lease.ready).toBe(1);
    expect(interrupted).not.toHaveBeenCalled();
    lease.accept(await f.bridge.begin(intent));
    expect(lease.signal.aborted).toBe(false);
    lease.release();
  });

  it("accepts an event before the begin response and releases its exact session", async () => {
    const f = audioPlaybackFixture();
    const interrupted = vi.fn();
    const lease = f.coordinator.begin(interrupted);
    expect(await lease.ready).toBe(1);
    expect(lease.signal.aborted).toBe(false);
    lease.release();
    lease.release();
    expect(f.ended).toEqual([1]);
    expect(interrupted).not.toHaveBeenCalled();
  });

  it("subscribes before snapshot and rejects an older query and reordered events", async () => {
    const f = audioPlaybackFixture();
    const query = deferred<WebAudioPolicy>();
    f.bridge.snapshot = () => query.promise;
    const connected = f.coordinator.connect();
    await Promise.resolve();
    f.record();
    query.resolve({
      policy: {
        revision: 0,
        interruption_epoch: 0,
        recording: false,
        active_session_id: null,
        closed: false,
      },
      window_epoch: 0,
      request_sequence: 0,
    });
    await connected;
    f.coordinator.apply({
      revision: 0,
      interruption_epoch: 0,
      recording: false,
      active_session_id: null,
      closed: false,
    });
    await expect(f.coordinator.begin(vi.fn()).ready).rejects.toThrow(
      "Stop recording",
    );
    expect(f.started).toEqual([]);
  });

  it("recording cancels an established session permanently; ending recording never replays it", async () => {
    const f = audioPlaybackFixture();
    const interrupted = vi.fn();
    const lease = f.coordinator.begin(interrupted);
    await lease.ready;
    f.record();
    f.finishRecording();
    expect(lease.signal.aborted).toBe(true);
    expect(interrupted).toHaveBeenCalledTimes(1);
    expect(f.started).toEqual([1]);
    expect(f.ended).toEqual([1]);
    const next = f.coordinator.begin(vi.fn());
    expect(await next.ready).toBe(2);
  });

  it("retains allowed current playback during recording while refusing new playback", async () => {
    const f = audioPlaybackFixture();
    const lease = f.coordinator.begin(vi.fn());
    await lease.ready;
    f.record(false);
    expect(lease.signal.aborted).toBe(false);
    await expect(f.coordinator.begin(vi.fn()).ready).rejects.toThrow(
      "Stop recording",
    );
    expect(lease.signal.aborted).toBe(false);
    expect(f.started).toEqual([1]);
  });

  it("releases a late cancelled begin without stopping the replacement", async () => {
    const f = audioPlaybackFixture();
    const original = f.bridge.begin;
    const held = deferred<WebPlaybackSession>();
    let firstResponse: WebPlaybackSession;
    f.bridge.begin = vi
      .fn()
      .mockImplementationOnce(async (intent) => {
        firstResponse = await original(intent);
        return held.promise;
      })
      .mockImplementation(original);
    const old = f.coordinator.begin(vi.fn());
    const oldError = expect(old.ready).rejects.toMatchObject({
      name: "AbortError",
    });
    await vi.waitFor(() => expect(f.started).toEqual([1]));
    const next = f.coordinator.begin(vi.fn());
    expect(await next.ready).toBe(2);
    held.resolve(firstResponse!);
    await oldError;
    expect(next.signal.aborted).toBe(false);
    expect(f.state.active_session_id).toBe(2);
    expect(f.ended).toEqual([1]);
  });

  it("recording between native begin and its response rejects the late start", async () => {
    const f = audioPlaybackFixture();
    const held = deferred<WebPlaybackSession>();
    const original = f.bridge.begin;
    let response: WebPlaybackSession;
    f.bridge.begin = async (intent) => {
      response = await original(intent);
      return held.promise;
    };
    const lease = f.coordinator.begin(vi.fn());
    const failure = expect(lease.ready).rejects.toMatchObject({
      name: "AbortError",
    });
    await vi.waitFor(() => expect(f.started).toEqual([1]));
    f.record();
    f.finishRecording();
    held.resolve(response!);
    await failure;
    expect(f.state.active_session_id).toBeNull();
  });

  it("fails closed on subscription failure and retries on a fresh explicit play", async () => {
    const f = audioPlaybackFixture();
    const subscribe = f.bridge.subscribe;
    f.bridge.subscribe = vi
      .fn()
      .mockRejectedValueOnce(new Error("Events unavailable"))
      .mockImplementation(subscribe);
    await expect(f.coordinator.begin(vi.fn()).ready).rejects.toThrow(
      "Events unavailable",
    );
    expect(f.started).toEqual([]);
    expect(await f.coordinator.begin(vi.fn()).ready).toBe(1);
  });

  it("disposal cancels pending setup and an obsolete query cannot overwrite a remount", async () => {
    const f = audioPlaybackFixture();
    const held = deferred<WebAudioPolicy>();
    const snapshot = f.bridge.snapshot;
    f.bridge.snapshot = vi
      .fn()
      .mockImplementationOnce(() => held.promise)
      .mockImplementation(snapshot);
    const first = f.coordinator.connect();
    const rejected = expect(first).rejects.toMatchObject({
      name: "AbortError",
    });
    await Promise.resolve();
    f.coordinator.dispose();
    await f.coordinator.connect();
    f.record();
    held.resolve({
      policy: {
        revision: 999,
        interruption_epoch: 0,
        recording: false,
        active_session_id: null,
        closed: false,
      },
      window_epoch: 0,
      request_sequence: 0,
    });
    await rejected;
    await expect(f.coordinator.begin(vi.fn()).ready).rejects.toThrow(
      "Stop recording",
    );
  });

  it("global stop and shutdown cancel active work without creating a new playback", async () => {
    const f = audioPlaybackFixture();
    const lease = f.coordinator.begin(vi.fn());
    await lease.ready;
    f.publish({ active_session_id: null, closed: true });
    expect(lease.signal.aborted).toBe(true);
    await expect(f.coordinator.begin(vi.fn()).ready).rejects.toThrow(
      "shutting down",
    );
    expect(f.started).toEqual([1]);
  });

  it("reports an unconfirmed stop without replaying and ignores failure for an already superseded owner", async () => {
    const warning = vi.spyOn(console, "warn").mockImplementation(() => {});
    const f = audioPlaybackFixture();
    f.bridge.releaseFailed = vi.fn();
    f.bridge.end = vi
      .fn()
      .mockRejectedValue(new Error("transport unavailable"));
    const lease = f.coordinator.begin(vi.fn());
    await lease.ready;
    lease.release();
    await Promise.resolve();
    expect(f.bridge.releaseFailed).toHaveBeenCalledTimes(1);
    expect(lease.signal.aborted).toBe(true);
    expect(f.started).toEqual([1]);
    const next = f.coordinator.begin(vi.fn());
    await next.ready;
    f.publish({ active_session_id: 100 });
    await Promise.resolve();
    expect(f.bridge.releaseFailed).toHaveBeenCalledTimes(1);
    expect(warning).toHaveBeenCalledTimes(1);
  });

  it("a queued begin remains cancelled after Stop, even when native receives cancellation first", async () => {
    const f = audioPlaybackFixture();
    const gate = deferred<void>();
    const original = f.bridge.begin;
    const queued = vi.fn(async (intent: Parameters<typeof original>[0]) => {
      await gate.promise;
      return original(intent);
    });
    f.bridge.begin = queued;
    const old = f.coordinator.begin(vi.fn());
    const failed = expect(old.ready).rejects.toMatchObject({
      name: "AbortError",
    });
    await vi.waitFor(() => expect(queued).toHaveBeenCalledTimes(1));
    f.stop();
    gate.resolve();
    await failed;
    expect(f.started).toEqual([]);
    expect(f.state.active_session_id).toBeNull();
    const fresh = f.coordinator.begin(vi.fn());
    expect(await fresh.ready).toBe(1);
  });

  it("a cancelled queued request cannot preempt a replacement whose native begin runs first", async () => {
    const f = audioPlaybackFixture();
    const gate = deferred<void>();
    const original = f.bridge.begin;
    f.bridge.begin = vi
      .fn()
      .mockImplementationOnce(async (intent) => {
        await gate.promise;
        return original(intent);
      })
      .mockImplementation(original);
    const old = f.coordinator.begin(vi.fn());
    const failed = expect(old.ready).rejects.toMatchObject({
      name: "AbortError",
    });
    await vi.waitFor(() => expect(f.bridge.begin).toHaveBeenCalledTimes(1));
    const fresh = f.coordinator.begin(vi.fn());
    expect(await fresh.ready).toBe(1); // native ID differs from request sequence 2
    gate.resolve();
    await failed;
    expect(fresh.signal.aborted).toBe(false);
    expect(f.state.active_session_id).toBe(1);
    expect(f.started).toEqual([1]);
  });

  it("keeps the current player when replacement admission fails", async () => {
    const f = audioPlaybackFixture();
    const current = f.coordinator.begin(vi.fn());
    await current.ready;
    f.bridge.begin = vi
      .fn()
      .mockRejectedValue(new Error("admission unavailable"));
    await expect(f.coordinator.begin(vi.fn()).ready).rejects.toThrow(
      "admission unavailable",
    );
    expect(current.signal.aborted).toBe(false);
    expect(f.state.active_session_id).toBe(1);
  });
});
