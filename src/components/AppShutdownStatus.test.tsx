import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ShutdownPhase } from "@/bindings";

const mocks = vi.hoisted(() => ({ listen: vi.fn(), status: vi.fn() }));
vi.mock("@/lib/tauriEvents", () => ({ listen: mocks.listen }));
vi.mock("@/bindings", () => ({
  commands: { getAppShutdownStatus: mocks.status },
}));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (_key: string, options: { defaultValue: string }) =>
      options.defaultValue,
  }),
}));
import { AppShutdownStatus } from "./AppShutdownStatus";

describe("native shutdown status", () => {
  let root: Root;
  let container: HTMLDivElement;
  let invalidate: () => void;
  const unlisten = vi.fn();
  const pending: Array<(phase: ShutdownPhase) => void> = [];

  beforeEach(() => {
    (
      globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
    ).IS_REACT_ACT_ENVIRONMENT = true;
    pending.length = 0;
    vi.clearAllMocks();
    mocks.listen.mockImplementation(
      async (_name: string, callback: () => void) => {
        invalidate = callback;
        return unlisten;
      },
    );
    mocks.status.mockImplementation(
      () => new Promise<ShutdownPhase>((resolve) => pending.push(resolve)),
    );
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => root.unmount());
    container.remove();
  });

  const mount = () => act(async () => root.render(<AppShutdownStatus />));
  const resolve = (request: number, phase: ShutdownPhase) =>
    act(async () => pending[request](phase));

  it("reads existing drain after subscribing and shows accessible status without taking focus", async () => {
    const focused = document.createElement("button");
    document.body.append(focused);
    focused.focus();
    await mount();
    expect(mocks.listen).toHaveBeenCalledWith(
      "app-shutdown-changed",
      expect.any(Function),
    );
    await resolve(0, "draining");
    expect(container.querySelector('[role="status"]')?.textContent).toContain(
      "Finishing current work",
    );
    expect(container.querySelector('[aria-live="polite"]')).not.toBeNull();
    expect(container.querySelector("button")).toBeNull();
    expect(document.activeElement).toBe(focused);
    focused.remove();
  });

  it("ignores older snapshots after failure or a newer quit attempt", async () => {
    await mount();
    await act(async () => invalidate());
    await resolve(1, "draining");
    await resolve(0, "running");
    expect(container.querySelector('[role="status"]')).not.toBeNull();
    await act(async () => invalidate());
    await act(async () => invalidate());
    await resolve(3, "draining");
    await resolve(2, "failed");
    expect(container.querySelector('[role="status"]')).not.toBeNull();
    await act(async () => invalidate());
    await resolve(4, "failed");
    expect(container.querySelector('[role="status"]')).toBeNull();
    await act(async () => invalidate());
    await resolve(5, "ready");
    expect(container.querySelector('[role="status"]')).toBeNull();
  });

  it("does not claim drain finished when a status query fails", async () => {
    const warning = vi.spyOn(console, "warn").mockImplementation(() => {});
    await mount();
    await resolve(0, "draining");
    mocks.status.mockRejectedValueOnce(new Error("IPC unavailable"));
    await act(async () => invalidate());
    expect(container.querySelector('[role="status"]')).not.toBeNull();
    expect(warning).toHaveBeenCalledOnce();
    warning.mockRestore();
  });

  it("cleans up a late subscription without reading after unmount", async () => {
    let subscribed!: (cleanup: () => void) => void;
    mocks.listen.mockImplementation(
      () =>
        new Promise((resolve) => {
          subscribed = resolve;
        }),
    );
    await mount();
    await act(async () => root.unmount());
    await act(async () => subscribed(unlisten));
    expect(unlisten).toHaveBeenCalledOnce();
    expect(mocks.status).not.toHaveBeenCalled();
  });
});
