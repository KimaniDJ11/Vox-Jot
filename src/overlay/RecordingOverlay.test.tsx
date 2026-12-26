import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

type EventCallback = (event: { payload: unknown }) => void;
type OverlaySettings = {
  screen_context_enabled?: boolean;
  show_live_partials?: boolean;
};
type DiagnosticsResult = { status: string; data: { status: string } };

// `@/i18n` subscribes and reads settings at import time, so the mocks need
// working defaults before the first test installs its own behavior.
const eventMocks = vi.hoisted(() => ({
  listen: vi.fn(async (_eventName: string, _callback: EventCallback) =>
    vi.fn(),
  ),
}));

const commandMocks = vi.hoisted(() => ({
  getSettingsSnapshot: vi.fn(
    async (): Promise<{ revision: number; settings: OverlaySettings }> => ({
      revision: 0,
      settings: {},
    }),
  ),
  getScreenContextDiagnostics: vi.fn(async (): Promise<DiagnosticsResult> => ({
    status: "ok",
    data: { status: "captured" },
  })),
  showDetailView: vi.fn(async () => ({ status: "ok", data: null })),
  ttsStop: vi.fn(async () => ({ status: "ok", data: null })),
  cancelOperation: vi.fn(async () => ({ status: "ok", data: null })),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: eventMocks.listen,
}));

vi.mock("@/bindings", () => ({
  commands: commandMocks,
}));

import RecordingOverlay from "./RecordingOverlay";

const OVERLAY_EVENTS = [
  "show-overlay",
  "show-speech-overlay",
  "hide-speech-overlay",
  "show-correction-overlay",
  "hide-overlay",
  "mic-level",
  "partial-transcription",
  "write-rule-matched",
  "write-rule-cleared",
  "settings-snapshot",
  "screen-context-status",
  "screen-context-capture",
];

describe("RecordingOverlay", () => {
  let container: HTMLDivElement;
  let root: Root;
  let callbacks: Map<string, EventCallback>;

  beforeEach(() => {
    (
      globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }
    ).IS_REACT_ACT_ENVIRONMENT = true;
    callbacks = new Map();
    eventMocks.listen.mockImplementation(
      async (eventName: string, callback: EventCallback) => {
        callbacks.set(eventName, callback);
        return vi.fn();
      },
    );
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
    container.remove();
  });

  it.each(["recording", "transcribing", "processing"])(
    "keeps Cancel accessible during %s",
    async (state) => {
      await act(async () => root.render(<RecordingOverlay />));
      await act(async () =>
        callbacks.get("show-overlay")?.({
          payload: { state, style: "bubble" },
        }),
      );
      const button = container.querySelector<HTMLButtonElement>(
        'button[aria-label="Cancel"]',
      );
      expect(button).not.toBeNull();
      expect(
        container.querySelector(".recording-overlay.is-interactive"),
      ).not.toBeNull();
      await act(async () => button?.click());
      expect(commandMocks.cancelOperation).toHaveBeenCalledTimes(1);
    },
  );

  // Regression: the overlay used to register its listeners only after
  // awaiting getSettingsSnapshot/getScreenContextDiagnostics, so a failing or
  // slow settings read left the overlay permanently deaf to `show-overlay`.
  it("subscribes to every overlay event even when the settings read rejects", async () => {
    commandMocks.getSettingsSnapshot.mockRejectedValue(
      new Error("ipc offline"),
    );
    commandMocks.getScreenContextDiagnostics.mockRejectedValue(
      new Error("ipc offline"),
    );
    const consoleError = vi
      .spyOn(console, "error")
      .mockImplementation(() => {});

    await act(async () => {
      root.render(<RecordingOverlay />);
    });

    for (const eventName of OVERLAY_EVENTS) {
      expect(callbacks.has(eventName)).toBe(true);
    }

    await act(async () => {
      callbacks.get("show-overlay")?.({
        payload: { state: "recording", style: "compact" },
      });
    });

    expect(container.querySelector(".recording-overlay")).not.toBeNull();
    consoleError.mockRestore();
  });

  it("shows the overlay for a show-overlay event that arrives before settings resolve", async () => {
    let resolveSettings!: (value: OverlaySettings) => void;
    commandMocks.getSettingsSnapshot.mockReturnValue(
      new Promise<OverlaySettings>((resolve) => {
        resolveSettings = resolve;
      }).then((settings) => ({ revision: 0, settings })),
    );
    commandMocks.getScreenContextDiagnostics.mockResolvedValue({
      status: "ok",
      data: { status: "captured" },
    });

    await act(async () => {
      root.render(<RecordingOverlay />);
    });

    await act(async () => {
      callbacks.get("show-overlay")?.({
        payload: { state: "recording", style: "compact" },
      });
    });
    expect(container.querySelector(".recording-overlay")).not.toBeNull();

    await act(async () => {
      resolveSettings({ screen_context_enabled: true });
    });
    expect(container.querySelector(".recording-overlay")).not.toBeNull();
  });

  it("follows live-partials in committed settings snapshots", async () => {
    await act(async () => {
      root.render(<RecordingOverlay />);
    });

    await act(async () => {
      callbacks.get("show-overlay")?.({
        payload: { state: "recording", style: "detailed" },
      });
      callbacks.get("partial-transcription")?.({ payload: "Draft text" });
    });
    expect(container.querySelector(".partial-text")?.textContent).toContain(
      "Draft text",
    );

    await act(async () => {
      callbacks.get("settings-snapshot")?.({
        payload: {
          revision: 1,
          settings: { show_live_partials: true, screen_context_enabled: true },
        },
      });
    });
    expect(container.querySelector(".partial-text")?.textContent).toContain(
      "Draft text",
    );

    await act(async () => {
      callbacks.get("settings-snapshot")?.({
        payload: {
          revision: 2,
          settings: { show_live_partials: false, screen_context_enabled: true },
        },
      });
    });
    expect(container.querySelector(".partial-text")).toBeNull();
  });

  it("shows an accessible speech-processing status and lets the user stop it", async () => {
    await act(async () => {
      root.render(<RecordingOverlay />);
    });

    await act(async () => {
      callbacks.get("show-speech-overlay")?.({
        payload: { requestId: 42, phase: "preparing" },
      });
    });

    const overlay = container.querySelector(".recording-overlay--speech");
    expect(overlay).not.toBeNull();
    expect(overlay?.textContent).toContain("Text to Speech");
    expect(overlay?.getAttribute("data-speech-phase")).toBe("preparing");

    const stopButton = container.querySelector<HTMLButtonElement>(
      'button[aria-label="Stop"]',
    );
    expect(stopButton).not.toBeNull();
    await act(async () => {
      stopButton?.click();
    });
    expect(commandMocks.ttsStop).toHaveBeenCalledTimes(1);
  });

  it("transitions through speech phases and shows error state with failed dot", async () => {
    await act(async () => {
      root.render(<RecordingOverlay />);
    });

    await act(async () => {
      callbacks.get("show-speech-overlay")?.({
        payload: { requestId: 43, phase: "preparing" },
      });
    });

    let overlay = container.querySelector(".recording-overlay--speech");
    expect(overlay?.textContent).toContain("Preparing speech…");

    await act(async () => {
      callbacks.get("show-speech-overlay")?.({
        payload: { requestId: 43, phase: "speaking" },
      });
    });
    expect(overlay?.textContent).toContain("Speaking…");

    await act(async () => {
      callbacks.get("show-speech-overlay")?.({
        payload: { requestId: 43, phase: "failed" },
      });
    });
    expect(overlay?.textContent).toContain("Speech failed");
    expect(container.querySelector(".status-dot--failed")).not.toBeNull();
    expect(
      container.querySelector<HTMLButtonElement>('button[aria-label="Stop"]'),
    ).toBeNull();
  });

  it("ignores stale speech overlay events with an older requestId", async () => {
    await act(async () => {
      root.render(<RecordingOverlay />);
    });

    await act(async () => {
      callbacks.get("show-speech-overlay")?.({
        payload: { requestId: 50, phase: "preparing" },
      });
    });

    let overlay = container.querySelector(".recording-overlay--speech");
    expect(overlay?.textContent).toContain("Preparing speech…");

    // Stale event with older requestId 49 should be ignored
    await act(async () => {
      callbacks.get("show-speech-overlay")?.({
        payload: { requestId: 49, phase: "speaking" },
      });
    });

    overlay = container.querySelector(".recording-overlay--speech");
    expect(overlay?.textContent).toContain("Preparing speech…");
    expect(overlay?.getAttribute("data-speech-phase")).toBe("preparing");
  });
});
