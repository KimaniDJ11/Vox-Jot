import { describe, expect, it, vi } from "vitest";
import type { VoiceInfo } from "@/bindings";
import {
  VoiceInventoryStore,
  voiceModelKey,
  type VoiceSelection,
} from "./voiceInventoryStore";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}
const selection = (modelId = "kokoro", providerId = "mlx"): VoiceSelection => ({
  providerId,
  modelId,
});
const voice = (id = "heart") => ({ id, label: id }) as VoiceInfo;
const flush = async () => {
  for (let turn = 0; turn < 8; turn++) await Promise.resolve();
};

describe("shared voice enumeration owner", () => {
  it("coalesces Reader, Story, Model Hub and Listen interest, including duplicate keys", async () => {
    const job = deferred<VoiceInfo[]>();
    const load = vi.fn(() => job.promise);
    const owner = new VoiceInventoryStore(load);
    const views = Array.from({ length: 4 }, () =>
      owner.observe([selection(), selection()]),
    );
    const stops = views.map((view) => view.subscribe(vi.fn()));
    await flush();
    expect(load).toHaveBeenCalledTimes(1);
    stops[0]();
    job.resolve([voice()]);
    await flush();
    for (const view of views)
      expect(view.getSnapshot().voicesByModelKey.get("mlx::kokoro")).toEqual([
        voice(),
      ]);
    const cached = views[1].getSnapshot();
    expect(views[1].getSnapshot()).toBe(cached);
    stops.forEach((stop) => stop());
    owner.dispose();
  });

  it("keeps empty success distinct from failure and leaves other keys' errors intact", async () => {
    const load = vi.fn(
      async ({ modelId }: VoiceSelection): Promise<VoiceInfo[]> => {
        if (modelId === "broken") throw new Error("Not ready");
        return [];
      },
    );
    const owner = new VoiceInventoryStore(load);
    const view = owner.observe([selection("empty"), selection("broken")]);
    const stop = view.subscribe(vi.fn());
    await flush();
    expect(view.getSnapshot().voicesByModelKey.get("mlx::empty")).toEqual([]);
    expect(view.getSnapshot().voicesByModelKey.has("mlx::broken")).toBe(false);
    await vi.waitFor(() =>
      expect(view.getSnapshot().errorsByModelKey.get("mlx::broken")).toBe(
        "Not ready",
      ),
    );
    expect(
      load.mock.calls.filter(([s]) => s.modelId === "broken"),
    ).toHaveLength(2);
    load.mockResolvedValue([voice("recovered")]);
    view.retryFailed();
    await flush();
    expect(load).toHaveBeenLastCalledWith(selection("broken"), true);
    expect(view.getSnapshot().failedKeys.size).toBe(0);
    expect(view.getSnapshot().voicesByModelKey.get("mlx::empty")).toEqual([]);
    stop();
    owner.dispose();
  });

  it("bounds all actual enumeration calls at two, including retries and invalidated work", async () => {
    const jobs: Array<ReturnType<typeof deferred<VoiceInfo[]>>> = [];
    const load = vi.fn(() => {
      const job = deferred<VoiceInfo[]>();
      jobs.push(job);
      return job.promise;
    });
    const owner = new VoiceInventoryStore(load);
    const view = owner.observe([
      selection("a"),
      selection("b"),
      selection("c"),
    ]);
    const stop = view.subscribe(vi.fn());
    await flush();
    expect(load).toHaveBeenCalledTimes(2);
    owner.invalidateSelection(selection("a"));
    await flush();
    expect(load).toHaveBeenCalledTimes(2);
    jobs[0].resolve([voice("obsolete")]);
    await flush();
    expect(load).toHaveBeenCalledTimes(3);
    expect(view.getSnapshot().voicesByModelKey.has("mlx::a")).toBe(false);
    jobs[1].resolve([]);
    await flush();
    expect(load).toHaveBeenCalledTimes(4);
    jobs[2].resolve([]);
    jobs[3].resolve([voice("fresh")]);
    await flush();
    expect(view.getSnapshot().voicesByModelKey.get("mlx::a")).toEqual([
      voice("fresh"),
    ]);
    stop();
    owner.dispose();
  });

  it("never invokes unstarted work after the last consumer closes", async () => {
    const jobs = [deferred<VoiceInfo[]>(), deferred<VoiceInfo[]>()];
    const load = vi.fn(() => jobs[load.mock.calls.length - 1].promise);
    const owner = new VoiceInventoryStore(load);
    const view = owner.observe([
      selection("a"),
      selection("b"),
      selection("c"),
    ]);
    const stop = view.subscribe(vi.fn());
    await flush();
    stop();
    jobs.forEach((job) => job.resolve([]));
    await flush();
    expect(load).toHaveBeenCalledTimes(2);
    const reopen = owner.observe([selection("c")]);
    load.mockResolvedValue([voice()]);
    const close = reopen.subscribe(vi.fn());
    await flush();
    expect(reopen.getSnapshot().voicesByModelKey.get("mlx::c")).toEqual([
      voice(),
    ]);
    close();
    owner.dispose();
  });

  it("reopens an invalidated running selection without getting stuck or accepting stale completion", async () => {
    const old = deferred<VoiceInfo[]>();
    const load = vi
      .fn()
      .mockReturnValueOnce(old.promise)
      .mockResolvedValue([voice("new")]);
    const owner = new VoiceInventoryStore(load);
    const view = owner.observe([selection()]);
    const stop = view.subscribe(vi.fn());
    await flush();
    view.refresh();
    stop();
    const close = view.subscribe(vi.fn());
    await flush();
    expect(load).toHaveBeenCalledTimes(1);
    old.resolve([voice("old")]);
    await flush();
    expect(view.getSnapshot().voicesByModelKey.get("mlx::kokoro")).toEqual([
      voice("new"),
    ]);
    expect(load).toHaveBeenCalledTimes(2);
    close();
    owner.dispose();
  });

  it("keeps providers and model selections independent and wakes only matching observers", async () => {
    const owner = new VoiceInventoryStore(async (s) => [voice(s.providerId)]);
    const first = owner.observe([selection("same", "one")]);
    const second = owner.observe([selection("same", "two")]);
    const a = vi.fn();
    const b = vi.fn();
    const stopA = first.subscribe(a);
    const stopB = second.subscribe(b);
    await flush();
    expect(first.getSnapshot().voicesByModelKey.get("one::same")).toEqual([
      voice("one"),
    ]);
    const stable = first.getSnapshot();
    a.mockClear();
    second.refresh();
    await flush();
    expect(a).not.toHaveBeenCalled();
    expect(first.getSnapshot()).toBe(stable);
    stopA();
    stopB();
    owner.dispose();
  });

  it("retains only the bounded inactive cache and never evicts an active key", async () => {
    const load = vi.fn(async () => []);
    const owner = new VoiceInventoryStore(load, undefined, 1);
    const active = owner.observe([selection("active")]);
    const stop = active.subscribe(vi.fn());
    for (const id of ["old", "recent"]) {
      const view = owner.observe([selection(id)]);
      const close = view.subscribe(vi.fn());
      await flush();
      close();
    }
    const cached = owner.observe([selection("recent")]);
    const close = cached.subscribe(vi.fn());
    await flush();
    expect(load).toHaveBeenCalledTimes(3);
    close();
    const expired = owner.observe([selection("old")]);
    const end = expired.subscribe(vi.fn());
    await flush();
    expect(load).toHaveBeenCalledTimes(4);
    expect(active.getSnapshot().voicesByModelKey.get("mlx::active")).toEqual(
      [],
    );
    end();
    stop();
    owner.dispose();
  });

  it("scopes install/removal to a canonical pair and preserves the native cache on automatic invalidation", async () => {
    const load = vi.fn(
      async (
        _selection: VoiceSelection,
        _refresh: boolean,
      ): Promise<VoiceInfo[]> => [],
    );
    const owner = new VoiceInventoryStore(load);
    const shared = owner.observe([
      selection("same", "one"),
      selection("same", "two"),
      selection("system-default", "system_builtin"),
    ]);
    const stop = shared.subscribe(vi.fn());
    await flush();
    owner.invalidateArtifact("one:same");
    await flush();
    expect(load).toHaveBeenCalledTimes(4);
    expect(load).toHaveBeenLastCalledWith(selection("same", "one"), false);
    owner.invalidateSelection(selection("same", "two"));
    await flush();
    expect(load).toHaveBeenLastCalledWith(selection("same", "two"), false);
    owner.invalidateAll();
    await flush();
    await vi.waitFor(() =>
      expect(shared.getSnapshot().loadingKeys.size).toBe(0),
    );
    expect(load.mock.calls.every(([, refresh]) => refresh === false)).toBe(
      true,
    );
    const system = owner.observe([
      selection("system-default", "system_builtin"),
    ]);
    system.refresh();
    await flush();
    expect(load).toHaveBeenLastCalledWith(
      selection("system-default", "system_builtin"),
      true,
    );
    stop();
    owner.dispose();
  });

  it("owns one event bridge, fences work on dispose, and handles synchronous loader failure", async () => {
    const disconnect = vi.fn();
    const connect = vi.fn(() => disconnect);
    const owner = new VoiceInventoryStore(() => {
      throw new Error("Transport unavailable");
    }, connect);
    const view = owner.observe([selection()]);
    const a = view.subscribe(vi.fn());
    const b = view.subscribe(vi.fn());
    await flush();
    expect(
      view.getSnapshot().errorsByModelKey.get(voiceModelKey("mlx", "kokoro")),
    ).toBe("Transport unavailable");
    expect(connect).toHaveBeenCalledTimes(1);
    a();
    b();
    owner.dispose();
    owner.dispose();
    expect(disconnect).toHaveBeenCalledTimes(1);
  });
});
