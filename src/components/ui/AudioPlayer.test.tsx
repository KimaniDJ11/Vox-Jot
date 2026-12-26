import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AudioPlayer } from "./AudioPlayer";
import { AudioPlaybackProvider } from "@/hooks/useAudioPlayback";
import { audioPlaybackFixture, deferred } from "@/test/audioPlaybackFixture";

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string) =>
      key === "common.pause" ? "Pause" : key === "common.play" ? "Play" : key,
  }),
}));

describe("shared audio player lifecycle", () => {
  let root: Root;
  let container: HTMLDivElement;
  let f: ReturnType<typeof audioPlaybackFixture>;
  let mounted: boolean;
  const revoke = vi.fn();
  const audio = () => container.querySelector("audio")!;
  const button = () => container.querySelector("button")!;
  const click = () => act(async () => button().click());
  const render = async (props: Parameters<typeof AudioPlayer>[0]) => {
    await act(async () =>
      root.render(
        <AudioPlaybackProvider coordinator={f.coordinator}>
          <AudioPlayer {...props} />
        </AudioPlaybackProvider>,
      ),
    );
  };
  beforeEach(() => {
    (
      globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
    ).IS_REACT_ACT_ENVIRONMENT = true;
    f = audioPlaybackFixture();
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
    mounted = true;
    vi.spyOn(HTMLMediaElement.prototype, "play").mockImplementation(
      async function (this: HTMLMediaElement) {
        Object.defineProperty(this, "paused", {
          value: false,
          configurable: true,
        });
        this.dispatchEvent(new Event("play"));
      },
    );
    vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(function (
      this: HTMLMediaElement,
    ) {
      const wasPaused = this.paused;
      Object.defineProperty(this, "paused", {
        value: true,
        configurable: true,
      });
      if (!wasPaused) this.dispatchEvent(new Event("pause"));
    });
    vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(() => {});
    vi.stubGlobal(
      "requestAnimationFrame",
      vi.fn(() => 1),
    );
    vi.stubGlobal("cancelAnimationFrame", vi.fn());
    vi.stubGlobal(
      "URL",
      class extends URL {
        static revokeObjectURL = revoke;
      },
    );
  });
  afterEach(async () => {
    if (mounted) await act(async () => root.unmount());
    container.remove();
    vi.unstubAllGlobals();
  });

  it("keeps loaded audio and position on recording interruption and requires an explicit resume", async () => {
    await render({ onLoadRequest: async () => "blob:ready" });
    await click();
    audio().currentTime = 1.2;
    button().focus();
    await act(async () => f.record());
    expect(audio().paused).toBe(true);
    expect(audio().currentTime).toBe(1.2);
    expect(document.activeElement).toBe(button());
    await act(async () => f.finishRecording());
    expect(HTMLMediaElement.prototype.play).toHaveBeenCalledTimes(1);
    await click();
    expect(audio().paused).toBe(false);
    expect(audio().currentTime).toBe(1.2);
    expect(f.started).toEqual([1, 2]);
  });

  it("rejects a late load after recording and revokes its unowned blob exactly once", async () => {
    const pending = deferred<string>();
    await render({ onLoadRequest: () => pending.promise });
    await click();
    await act(async () => f.record());
    await act(async () => pending.resolve("blob:late"));
    expect(audio().getAttribute("src")).toBeNull();
    expect(HTMLMediaElement.prototype.play).not.toHaveBeenCalled();
    expect(revoke.mock.calls).toEqual([["blob:late"]]);
  });

  it("reports blocked play inline and can retry after recording finishes", async () => {
    await render({ src: "data:audio/wav;base64,fixture" });
    await act(async () => f.record());
    await click();
    expect(container.querySelector('[role="alert"]')?.textContent).toContain(
      "Stop recording",
    );
    expect(HTMLMediaElement.prototype.play).not.toHaveBeenCalled();
    await act(async () => f.finishRecording());
    await click();
    expect(container.querySelector('[role="alert"]')).toBeNull();
    expect(audio().paused).toBe(false);
  });

  it("uses the same owned session for native playback and leaves Stop usable during the request", async () => {
    const native = deferred<void>();
    const playNative = vi.fn((_id: number) => native.promise);
    await render({
      src: "data:audio/wav;base64,fixture",
      onPlayRequest: playNative,
    });
    await click();
    expect(playNative).toHaveBeenCalledWith(1);
    expect(button().disabled).toBe(false);
    expect(button().getAttribute("aria-label")).toBe("Pause");
    expect(HTMLMediaElement.prototype.play).not.toHaveBeenCalled();
    await click();
    expect(f.ended).toEqual([1]);
    await act(async () => native.resolve());
    expect(f.state.active_session_id).toBeNull();
    expect(button().getAttribute("aria-label")).toBe("Play");
  });

  it("releases admission and displays decoding errors instead of leaving a playing indicator", async () => {
    await render({ onLoadRequest: async () => "blob:bad" });
    await click();
    await act(async () => {
      Object.defineProperty(audio(), "error", {
        value: { message: "Invalid audio", code: 4 },
        configurable: true,
      });
      audio().dispatchEvent(new Event("error"));
    });
    expect(container.querySelector('[role="alert"]')?.textContent).toBe(
      "Invalid audio",
    );
    expect(f.ended).toEqual([1]);
    expect(audio().paused).toBe(true);
  });

  it("shows a native preview failure before releasing the window-owned session", async () => {
    await render({
      src: "data:audio/wav;base64,fixture",
      onPlayRequest: async () => {
        throw new Error("Audio file is missing.");
      },
    });
    await click();
    expect(container.querySelector('[role="alert"]')?.textContent).toBe(
      "Audio file is missing.",
    );
    expect(button().getAttribute("aria-label")).toBe("Play");
    expect(button().disabled).toBe(false);
    expect(f.ended).toEqual([1]);
    expect(HTMLMediaElement.prototype.play).not.toHaveBeenCalled();
  });

  it("unmount stops the actual element even after its React ref is detached", async () => {
    await render({ src: "data:audio/wav;base64,fixture" });
    await click();
    const element = audio();
    expect(element.paused).toBe(false);
    await act(async () => root.unmount());
    mounted = false;
    expect(element.paused).toBe(true);
    expect(f.ended).toEqual([1]);
  });

  it("shows required-listener failures and retries setup through the same Play control", async () => {
    vi.spyOn(console, "warn").mockImplementation(() => {});
    const subscribe = f.bridge.subscribe;
    f.bridge.subscribe = vi
      .fn()
      .mockRejectedValue(new Error("Audio events unavailable"));
    await render({ src: "data:audio/wav;base64,fixture" });
    await click();
    expect(container.querySelector('[role="alert"]')?.textContent).toBe(
      "Audio events unavailable",
    );
    expect(HTMLMediaElement.prototype.play).not.toHaveBeenCalled();
    expect(f.started).toEqual([]);
    f.bridge.subscribe = subscribe;
    await click();
    expect(audio().paused).toBe(false);
    expect(container.querySelector('[role="alert"]')).toBeNull();
  });
});
