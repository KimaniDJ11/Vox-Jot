import { beforeEach, describe, expect, it, vi } from "vitest";

const eventMocks = vi.hoisted(() => ({
  listen: vi.fn(),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: eventMocks.listen,
}));

import { listen, listenRequired } from "@/lib/tauriEvents";

describe("resilient Tauri events", () => {
  it("rejects required registration failures instead of admitting an unobserved player", async () => {
    eventMocks.listen.mockRejectedValue(
      new Error("event transport unavailable"),
    );
    await expect(
      listenRequired("audio-policy-changed", vi.fn()),
    ).rejects.toThrow("event transport unavailable");
  });

  it("uses the same idempotent safe teardown for required listeners", async () => {
    const warning = vi.spyOn(console, "warn").mockImplementation(() => {});
    const raw = vi.fn(() => Promise.reject(new Error("window closed")));
    eventMocks.listen.mockResolvedValue(raw);
    const dispose = await listenRequired("audio-policy-changed", vi.fn());
    dispose();
    dispose();
    await Promise.resolve();
    expect(raw).toHaveBeenCalledTimes(1);
    expect(warning).toHaveBeenCalledTimes(1);
  });
  beforeEach(() => {
    eventMocks.listen.mockReset();
    vi.restoreAllMocks();
  });

  it("makes cleanup idempotent and consumes asynchronous teardown failures", async () => {
    const warning = vi.spyOn(console, "warn").mockImplementation(() => {});
    const rawUnlisten = vi
      .fn()
      .mockReturnValue(Promise.reject(new Error("listener registry reset")));
    eventMocks.listen.mockResolvedValue(rawUnlisten);

    const unlisten = await listen("lifecycle-event", vi.fn());
    unlisten();
    unlisten();
    await Promise.resolve();

    expect(rawUnlisten).toHaveBeenCalledTimes(1);
    expect(warning).toHaveBeenCalledWith(
      "Failed to unlisten for Tauri event 'lifecycle-event':",
      expect.any(Error),
    );
  });

  it("contains synchronous cleanup failures", async () => {
    const warning = vi.spyOn(console, "warn").mockImplementation(() => {});
    eventMocks.listen.mockResolvedValue(() => {
      throw new Error("webview already destroyed");
    });

    const unlisten = await listen("window-event", vi.fn());

    expect(() => unlisten()).not.toThrow();
    expect(warning).toHaveBeenCalledWith(
      "Failed to unlisten for Tauri event 'window-event':",
      expect.any(Error),
    );
  });

  it("turns registration teardown races into a logged no-op listener", async () => {
    const warning = vi.spyOn(console, "warn").mockImplementation(() => {});
    eventMocks.listen.mockRejectedValue(new Error("window closing"));

    const unlisten = await listen("closing-event", vi.fn());

    expect(() => unlisten()).not.toThrow();
    expect(warning).toHaveBeenCalledWith(
      "Failed to listen for Tauri event 'closing-event':",
      expect.any(Error),
    );
  });
});
