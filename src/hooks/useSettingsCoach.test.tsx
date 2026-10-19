import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SettingsCoachReply } from "@/bindings";
const mocks = vi.hoisted(() => ({
  open: vi.fn(),
  ask: vi.fn(),
  close: vi.fn(),
}));
vi.mock("@/bindings", () => ({
  commands: {
    settingsCoachOpen: mocks.open,
    settingsCoachAsk: mocks.ask,
    settingsCoachClose: mocks.close,
  },
}));
import { useSettingsCoach } from "./useSettingsCoach";
const deferred = <T,>() => {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => {
    resolve = done;
  });
  return { promise, resolve };
};
const reply = (answer: string) => ({
  status: "ok" as const,
  data: {
    answer,
    actions: [{ label: "Open shortcuts", section_id: "shortcuts" }],
  },
});

describe("Settings Coach view ownership", () => {
  let root: Root;
  let container: HTMLDivElement;
  let coach: ReturnType<typeof useSettingsCoach>;
  function Host() {
    coach = useSettingsCoach("Could not ask Coach.");
    return null;
  }
  beforeEach(async () => {
    (
      globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
    ).IS_REACT_ACT_ENVIRONMENT = true;
    mocks.open.mockResolvedValue({ status: "ok", data: "view-1" });
    mocks.ask.mockResolvedValue(reply("answer"));
    mocks.close.mockResolvedValue(undefined);
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
    await act(async () => root.render(<Host />));
  });
  afterEach(async () => {
    await act(async () => root.unmount());
    container.remove();
  });

  it("opens lazily, excludes duplicate events, and keeps the same view for complete exchanges", async () => {
    expect(mocks.open).not.toHaveBeenCalled();
    const pending = deferred<{ status: "ok"; data: SettingsCoachReply }>();
    mocks.ask.mockReturnValueOnce(pending.promise);
    let operation!: Promise<boolean>;
    await act(async () => {
      operation = coach.ask("  first  ");
      expect(await coach.ask("duplicate")).toBe(false);
    });
    expect(coach.isSending).toBe(true);
    expect(mocks.ask).toHaveBeenCalledExactlyOnceWith("view-1", "first");
    await act(async () => {
      pending.resolve(reply("first answer"));
      expect(await operation).toBe(true);
    });
    expect(coach.answer).toBe("first answer");
    expect(coach.actions[0].section_id).toBe("shortcuts");
    expect(coach.isSending).toBe(false);
    await act(async () => {
      await coach.ask("next");
    });
    expect(mocks.open).toHaveBeenCalledTimes(1);
    expect(mocks.ask).toHaveBeenLastCalledWith("view-1", "next");
  });

  it("a closed view cancels a pending native open without sending its question", async () => {
    const pending = deferred<{ status: "ok"; data: string }>();
    mocks.open.mockReturnValue(pending.promise);
    let operation!: Promise<boolean>;
    await act(async () => {
      operation = coach.ask("pending");
    });
    await act(async () => root.render(null));
    await act(async () => {
      pending.resolve({ status: "ok", data: "closed-view" });
      expect(await operation).toBe(false);
    });
    expect(mocks.close).toHaveBeenCalledExactlyOnceWith("closed-view");
    expect(mocks.ask).not.toHaveBeenCalled();
  });

  it("closed requests cannot overwrite a reopened view or close its session", async () => {
    const pending = deferred<{ status: "ok"; data: SettingsCoachReply }>();
    mocks.ask.mockReturnValueOnce(pending.promise);
    let operation!: Promise<boolean>;
    await act(async () => {
      operation = coach.ask("old question");
    });
    await act(async () => root.render(null));
    expect(mocks.close).toHaveBeenCalledWith("view-1");
    mocks.open.mockResolvedValueOnce({ status: "ok", data: "view-2" });
    await act(async () => root.render(<Host />));
    await act(async () => {
      await coach.ask("new question");
    });
    await act(async () => {
      pending.resolve(reply("stale answer"));
      expect(await operation).toBe(false);
    });
    expect(coach.answer).toBe("answer");
    expect(mocks.close).not.toHaveBeenCalledWith("view-2");
  });

  it("failed preparation and provider requests leave visible retryable errors and release busy state", async () => {
    mocks.open.mockResolvedValueOnce({
      status: "error",
      error: "session unavailable",
    });
    await act(async () => {
      expect(await coach.ask("question")).toBe(false);
    });
    expect(coach.error).toBe("session unavailable");
    expect(coach.isSending).toBe(false);
    mocks.ask.mockResolvedValueOnce({
      status: "error",
      error: "provider offline",
    });
    await act(async () => {
      expect(await coach.ask("question")).toBe(false);
    });
    expect(coach.error).toBe("provider offline");
    await act(async () => {
      expect(await coach.ask("question")).toBe(true);
    });
    expect(coach.error).toBe("");
    expect(mocks.open).toHaveBeenCalledTimes(2);
    expect(mocks.ask).toHaveBeenCalledTimes(2);
  });
});
