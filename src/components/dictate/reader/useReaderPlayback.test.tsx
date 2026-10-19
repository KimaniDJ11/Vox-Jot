import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AudioPlaybackProvider } from "@/hooks/useAudioPlayback";
import { audioPlaybackFixture, deferred } from "@/test/audioPlaybackFixture";
import {
  useReaderPlayback,
  type ReaderPlaybackController,
  type ReaderUnitAudio,
} from "./useReaderPlayback";
import type { ReadingUnit } from "./readerReadingUnits";
import type { AudioPlaybackLease } from "@/lib/audioPlayback";

class TestAudio extends EventTarget {
  src = "";
  preload = "";
  currentTime = 0;
  paused = true;
  ended = false;
  error = null;
  play = vi.fn(async () => {
    this.paused = false;
    this.ended = false;
  });
  pause = vi.fn(() => {
    this.paused = true;
  });
  finish() {
    this.ended = true;
    this.dispatchEvent(new Event("ended"));
  }
}
const units: ReadingUnit[] = [0, 1, 2].map((i) => ({
  id: `unit-${i}`,
  text: `Part ${i}`,
  pageIndex: null,
  sectionIndex: i,
  paragraphIndex: 0,
  presetId: null,
}));
const rendered = (id: string): ReaderUnitAudio => ({
  src: `blob:${id}`,
  durationMs: 4000,
  words: [
    { text: "Part", startMs: 0, endMs: 2000 },
    { text: id, startMs: 2000, endMs: 4000 },
  ],
});

describe("Reader playback sessions", () => {
  let root: Root;
  let container: HTMLDivElement;
  let audio: TestAudio;
  let f: ReturnType<typeof audioPlaybackFixture>;
  let player: ReaderPlaybackController;
  let load: ReturnType<
    typeof vi.fn<
      (unit: ReadingUnit, lease: AudioPlaybackLease) => Promise<ReaderUnitAudio>
    >
  >;
  let prefetch: ReturnType<
    typeof vi.fn<
      (unit: ReadingUnit | undefined, lease: AudioPlaybackLease) => void
    >
  >;
  let onError: ReturnType<typeof vi.fn<(error: unknown) => void>>;
  let onProgress: ReturnType<
    typeof vi.fn<(index: number, positionMs: number) => void>
  >;
  let mounted: boolean;

  function Harness({
    document = "book",
    list = units,
    initialIndex = 0,
    initialPositionMs = 0,
  }: {
    document?: string;
    list?: ReadingUnit[];
    initialIndex?: number;
    initialPositionMs?: number;
  }) {
    player = useReaderPlayback({
      units: list,
      resetKey: document,
      initialIndex,
      initialPositionMs,
      loadUnit: load,
      prefetchUnit: prefetch,
      onError,
      onProgress,
    });
    return (
      <output>
        {player.status} {player.index} {player.positionMs}
      </output>
    );
  }
  const mount = async (props: Parameters<typeof Harness>[0] = {}) => {
    await act(async () =>
      root.render(
        <AudioPlaybackProvider coordinator={f.coordinator}>
          <Harness {...props} />
        </AudioPlaybackProvider>,
      ),
    );
  };
  const invoke = async (action: () => void) => {
    await act(async () => {
      action();
    });
  };
  beforeEach(() => {
    (
      globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
    ).IS_REACT_ACT_ENVIRONMENT = true;
    audio = new TestAudio();
    vi.stubGlobal(
      "Audio",
      vi.fn(function () {
        return audio;
      }),
    );
    vi.stubGlobal(
      "requestAnimationFrame",
      vi.fn(() => 1),
    );
    vi.stubGlobal("cancelAnimationFrame", vi.fn());
    f = audioPlaybackFixture();
    load = vi.fn(async (unit: ReadingUnit, lease: AudioPlaybackLease) => {
      await lease.admit();
      return rendered(unit.id);
    });
    prefetch = vi.fn();
    onError = vi.fn();
    onProgress = vi.fn();
    container = document.createElement("div");
    document.body.append(container);
    root = createRoot(container);
    mounted = true;
  });
  afterEach(async () => {
    if (mounted) await act(async () => root.unmount());
    container.remove();
    vi.unstubAllGlobals();
  });

  it("shares one admission with prefetch and automatic unit progression, then releases on completion", async () => {
    await mount();
    await invoke(() => player.play());
    const lease = load.mock.calls[0][1];
    expect(lease.id).toBe(1);
    expect(prefetch.mock.calls[0]).toEqual([units[1], lease]);
    expect(prefetch.mock.calls[1]).toEqual([units[2], lease]);
    expect(audio.src).toBe("blob:unit-0");
    for (let i = 1; i < 3; i++) {
      await invoke(() => audio.finish());
      expect(player.index).toBe(i);
      expect(load.mock.calls[i][1]).toBe(lease);
    }
    expect(f.started).toEqual([1]);
    await invoke(() => audio.finish());
    expect(player.status).toBe("idle");
    expect(f.ended).toEqual([1]);
  });

  it("pause cancels pending synthesis and resume starts a fresh scope without late playback", async () => {
    const pending = deferred<ReaderUnitAudio>();
    load.mockImplementationOnce(async (_unit, lease) => {
      await lease.admit();
      return pending.promise;
    });
    await mount();
    await invoke(() => player.play());
    const old = load.mock.calls[0][1];
    await invoke(() => player.pause());
    expect(old.signal.aborted).toBe(true);
    expect(player.status).toBe("paused");
    await invoke(() => pending.resolve(rendered("late")));
    expect(audio.play).not.toHaveBeenCalled();
    await invoke(() => player.resume());
    expect(audio.play).toHaveBeenCalledTimes(1);
    expect(f.started).toEqual([1, 2]);
    expect(load.mock.calls[1][1].id).toBe(2);
    expect(onError).not.toHaveBeenCalled();
  });

  it("recording pauses at the real media position and never resumes automatically", async () => {
    await mount();
    await invoke(() => player.play());
    audio.currentTime = 1.45;
    await invoke(() => f.record());
    expect(player.status).toBe("paused");
    expect(player.positionMs).toBe(1450);
    expect(audio.paused).toBe(true);
    await invoke(() => f.finishRecording());
    expect(audio.play).toHaveBeenCalledTimes(1);
    await invoke(() => player.resume());
    expect(audio.currentTime).toBe(1.45);
    expect(player.currentWords).toHaveLength(2);
    expect(f.started).toEqual([1, 2]);
  });

  it("an allowed current Reader session continues across units during noninterrupting recording", async () => {
    await mount();
    await invoke(() => player.play());
    await invoke(() => f.record(false));
    expect(player.status).toBe("playing");
    await invoke(() => audio.finish());
    expect(player.index).toBe(1);
    expect(f.started).toEqual([1]);
    expect(onError).not.toHaveBeenCalled();
  });

  it("new play during recording is visibly rejected and remains retryable", async () => {
    await mount();
    await invoke(() => f.record());
    await invoke(() => player.play());
    expect(player.status).toBe("idle");
    expect((onError.mock.calls[0][0] as Error).message).toContain(
      "Stop recording",
    );
    expect(f.started).toEqual([]);
    expect(audio.play).not.toHaveBeenCalled();
    await invoke(() => f.finishRecording());
    await invoke(() => player.play());
    expect(player.status).toBe("playing");
    expect(f.started).toEqual([1]);
  });

  it("seek and a document switch cancel old loads and restore the new saved position", async () => {
    const old = deferred<ReaderUnitAudio>();
    load.mockImplementationOnce(async (_unit, lease) => {
      await lease.admit();
      return old.promise;
    });
    await mount();
    await invoke(() => player.play());
    const lease = load.mock.calls[0][1];
    await invoke(() => player.playAt(1));
    expect(lease.signal.aborted).toBe(true);
    expect(audio.src).toBe("blob:unit-1");
    await mount({ document: "new", initialIndex: 2, initialPositionMs: 900 });
    expect(player.status).toBe("idle");
    expect(player.index).toBe(2);
    expect(player.positionMs).toBe(900);
    await invoke(() => old.resolve(rendered("old-document")));
    expect(audio.src).toBe("blob:unit-1");
    await invoke(() => player.play());
    expect(audio.src).toBe("blob:unit-2");
    expect(audio.currentTime).toBe(0.9);
  });

  it("a failed unit releases prefetch and retries using a fresh session", async () => {
    load.mockImplementationOnce(async (_unit, lease) => {
      await lease.admit();
      throw new Error("Synthesis failed");
    });
    await mount();
    await invoke(() => player.play());
    expect(player.status).toBe("idle");
    expect(load.mock.calls[0][1].signal.aborted).toBe(true);
    expect((onError.mock.calls[0][0] as Error).message).toBe(
      "Synthesis failed",
    );
    await invoke(() => player.play());
    expect(player.status).toBe("playing");
    expect(f.started).toEqual([1, 2]);
  });

  it("late media-play fulfillment after recording cannot restart paused audio", async () => {
    const playing = deferred<void>();
    audio.play.mockImplementationOnce(() => playing.promise);
    await mount();
    await invoke(() => player.play());
    await invoke(() => f.record());
    audio.paused = false; // simulate a late WebKit play() completion
    await invoke(() => playing.resolve());
    expect(audio.paused).toBe(true);
    expect(player.status).toBe("paused");
    expect(onError).not.toHaveBeenCalled();
  });

  it("unmount cancels current and prefetched synthesis even when a native result arrives later", async () => {
    const pending = deferred<ReaderUnitAudio>();
    load.mockImplementationOnce(async (_unit, lease) => {
      await lease.admit();
      return pending.promise;
    });
    await mount();
    await invoke(() => player.play());
    const lease = load.mock.calls[0][1];
    await act(async () => root.unmount());
    mounted = false;
    expect(lease.signal.aborted).toBe(true);
    pending.resolve(rendered("late"));
    await Promise.resolve();
    expect(audio.play).not.toHaveBeenCalled();
  });

  it("restores an initially open document and ignores ended events after pause", async () => {
    await mount({ initialIndex: 1, initialPositionMs: 1300 });
    expect(player.index).toBe(1);
    expect(player.positionMs).toBe(1300);
    await invoke(() => player.play());
    expect(audio.src).toBe("blob:unit-1");
    expect(audio.currentTime).toBe(1.3);
    await invoke(() => player.pause());
    await invoke(() => audio.finish());
    expect(player.index).toBe(1);
    expect(player.status).toBe("paused");
    expect(load).toHaveBeenCalledTimes(1);
  });
});
