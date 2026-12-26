import { describe, expect, it, vi } from "vitest";
import { SpeechResourceStore } from "./SpeechResourceStore";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

describe("shared speech metadata resources", () => {
  it("shares one actual read across simultaneous views without serializing a different key", async () => {
    const blocked = deferred<string[]>();
    const catalog = vi.fn(async () => ["model"]);
    const profiles = vi.fn(() => blocked.promise);
    const owner = new SpeechResourceStore({ catalog, profiles });
    const first = owner.observe("catalog"),
      second = owner.observe("catalog"),
      clone = owner.observe("profiles");
    first.subscribe(() => {});
    second.subscribe(() => {});
    clone.subscribe(() => {});
    await first.refresh();
    expect(catalog).toHaveBeenCalledTimes(1);
    expect(profiles).toHaveBeenCalledTimes(1);
    expect(second.getSnapshot()).toBe(first.getSnapshot());
    expect(first.getSnapshot().data).toEqual(["model"]);
    expect(clone.getSnapshot().status).toBe("loading");
    blocked.resolve(["profile"]);
    await clone.refresh();
    expect(clone.getSnapshot().data).toEqual(["profile"]);
  });

  it("keeps a profile failure when the catalog succeeds and retries only the requested failed key", async () => {
    const catalog = vi.fn(async () => ["model"]);
    const profiles = vi
      .fn<() => Promise<string[]>>()
      .mockRejectedValueOnce("Profiles unavailable")
      .mockResolvedValueOnce(["clone"]);
    const owner = new SpeechResourceStore({ catalog, profiles });
    const models = owner.observe("catalog"),
      clones = owner.observe("profiles");
    models.subscribe(() => {});
    clones.subscribe(() => {});
    await Promise.all([models.refresh(), clones.refresh()]);
    expect(clones.getSnapshot()).toMatchObject({
      status: "failed",
      error: "Profiles unavailable",
    });
    await models.refresh();
    expect(clones.getSnapshot().error).toBe("Profiles unavailable");
    await clones.refresh();
    expect(clones.getSnapshot()).toMatchObject({
      status: "ready",
      data: ["clone"],
      error: null,
    });
    expect(catalog).toHaveBeenCalledTimes(2);
    expect(profiles).toHaveBeenCalledTimes(2);
  });

  it("distinguishes an empty successful resource from a failed load", async () => {
    const load = vi.fn(async () => [] as string[]);
    const owner = new SpeechResourceStore({ models: load });
    const view = owner.observe("models");
    const stop = view.subscribe(() => {});
    await view.refresh();
    stop();
    const later = owner.observe("models");
    later.subscribe(() => {});
    expect(later.getSnapshot()).toMatchObject({
      status: "ready",
      data: [],
      error: null,
    });
    expect(load).toHaveBeenCalledTimes(1);
  });

  it("retains last usable data through a failed refresh and recovers without caching failure as empty", async () => {
    const load = vi
      .fn<() => Promise<string[]>>()
      .mockResolvedValueOnce(["saved"])
      .mockRejectedValueOnce(new Error("Retry me"))
      .mockResolvedValueOnce(["new"]);
    const owner = new SpeechResourceStore({ models: load });
    const view = owner.observe("models");
    view.subscribe(() => {});
    await view.refresh();
    await view.refresh();
    expect(view.getSnapshot()).toMatchObject({
      status: "failed",
      data: ["saved"],
      error: "Retry me",
    });
    await view.refresh();
    expect(view.getSnapshot()).toMatchObject({
      status: "ready",
      data: ["new"],
      error: null,
    });
  });

  it("discards an obsolete response and waits for its actual invoke to drain before starting its replacement", async () => {
    const old = deferred<string[]>(),
      fresh = deferred<string[]>();
    const load = vi
      .fn<() => Promise<string[]>>()
      .mockImplementationOnce(() => old.promise)
      .mockImplementationOnce(() => fresh.promise);
    const owner = new SpeechResourceStore({ models: load });
    const view = owner.observe("models");
    view.subscribe(() => {});
    await vi.waitFor(() => expect(load).toHaveBeenCalledTimes(1));
    owner.invalidate("models");
    owner.invalidate("models");
    expect(load).toHaveBeenCalledTimes(1);
    old.resolve(["obsolete"]);
    await vi.waitFor(() => expect(load).toHaveBeenCalledTimes(2));
    expect(view.getSnapshot().data).toBeUndefined();
    fresh.resolve(["current"]);
    await view.refresh();
    expect(view.getSnapshot().data).toEqual(["current"]);
    expect(load).toHaveBeenCalledTimes(2);
  });

  it("does not invoke for a queued view closed before the microtask or invalidate inactive resources eagerly", async () => {
    const load = vi.fn(async () => ["voice"]);
    const owner = new SpeechResourceStore({ models: load });
    const view = owner.observe("models");
    const stop = view.subscribe(() => {});
    stop();
    await Promise.resolve();
    await Promise.resolve();
    expect(load).not.toHaveBeenCalled();
    owner.invalidate("models");
    await view.refresh();
    expect(load).not.toHaveBeenCalled();
    view.subscribe(() => {});
    await view.refresh();
    expect(load).toHaveBeenCalledTimes(1);
  });

  it("coalesces development remounts in the same commit", async () => {
    const load = vi.fn(async () => ["voice"]);
    const owner = new SpeechResourceStore({ models: load });
    const view = owner.observe("models");
    view.subscribe(() => {})();
    view.subscribe(() => {});
    await view.refresh();
    expect(load).toHaveBeenCalledTimes(1);
  });

  it("does not notify an unmounted view when an actual read finishes", async () => {
    const pending = deferred<string[]>();
    const load = vi.fn(() => pending.promise);
    const owner = new SpeechResourceStore({ models: load });
    const view = owner.observe("models");
    const notify = vi.fn();
    const stop = view.subscribe(notify);
    await vi.waitFor(() => expect(load).toHaveBeenCalledTimes(1));
    stop();
    notify.mockClear();
    pending.resolve(["cached"]);
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
    expect(notify).not.toHaveBeenCalled();
    view.subscribe(() => {});
    await view.refresh();
    expect(view.getSnapshot().data).toEqual(["cached"]);
  });

  it("keeps inactive invalidations cold and refreshes when a view returns", async () => {
    const load = vi.fn(async () => ["model"]);
    const owner = new SpeechResourceStore({ models: load });
    const view = owner.observe("models");
    const stop = view.subscribe(() => {});
    await view.refresh();
    stop();
    owner.invalidate("models");
    expect(load).toHaveBeenCalledTimes(1);
    view.subscribe(() => {});
    await view.refresh();
    expect(load).toHaveBeenCalledTimes(2);
  });

  it("fails visibly when required invalidation registration fails and reconnects once on retry", async () => {
    const disconnect = vi.fn();
    const connect = vi
      .fn<() => Promise<() => void>>()
      .mockRejectedValueOnce(new Error("Listener unavailable"))
      .mockResolvedValueOnce(disconnect);
    const load = vi.fn(async () => ["model"]);
    const owner = new SpeechResourceStore({ models: load }, connect);
    const view = owner.observe("models");
    view.subscribe(() => {});
    await view.refresh();
    expect(view.getSnapshot().error).toBe("Listener unavailable");
    expect(load).not.toHaveBeenCalled();
    await view.refresh();
    expect(connect).toHaveBeenCalledTimes(2);
    expect(load).toHaveBeenCalledTimes(1);
    owner.dispose();
    owner.dispose();
    expect(disconnect).toHaveBeenCalledTimes(1);
  });

  it("disposes late listener registration and never starts a read after teardown", async () => {
    const registration = deferred<() => void>();
    const disconnect = vi.fn(),
      load = vi.fn(async () => []);
    const owner = new SpeechResourceStore(
      { models: load },
      () => registration.promise,
    );
    const view = owner.observe("models");
    view.subscribe(() => {});
    await Promise.resolve();
    owner.dispose();
    registration.resolve(disconnect);
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
    expect(disconnect).toHaveBeenCalledTimes(1);
    expect(load).not.toHaveBeenCalled();
  });

  it("turns synchronous loader errors into retryable state and keeps cached snapshot reads stable", async () => {
    const load = vi
      .fn<() => Promise<string[]>>()
      .mockImplementationOnce(() => {
        throw new Error("Broken read");
      })
      .mockResolvedValueOnce(["ready"]);
    const owner = new SpeechResourceStore({ models: load });
    const view = owner.observe("models");
    view.subscribe(() => {});
    await view.refresh();
    const failed = view.getSnapshot();
    expect(failed.error).toBe("Broken read");
    expect(view.getSnapshot()).toBe(failed);
    await Promise.all([view.refresh(), view.refresh(), view.refresh()]);
    expect(load).toHaveBeenCalledTimes(2);
    expect(view.getSnapshot().data).toEqual(["ready"]);
  });
});
