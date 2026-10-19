import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";

import { SoundDesignPanel } from "./SoundDesignPanel";
import { AudioPlaybackProvider } from "@/hooks/useAudioPlayback";
import { audioPlaybackFixture, deferred } from "@/test/audioPlaybackFixture";

const invokeMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => vi.fn()),
}));

vi.mock("sonner", () => ({
  toast: {
    error: vi.fn(),
    message: vi.fn(),
    success: vi.fn(),
  },
}));

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (_key: string, options?: { defaultValue?: string }) =>
      options?.defaultValue ?? _key,
  }),
}));

vi.mock("@/components/model-hub/modelHubTabs", () => ({
  openModelHub: vi.fn(),
}));

(
  globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT: boolean }
).IS_REACT_ACT_ENVIRONMENT = true;

const render = async (node: React.ReactNode, f = audioPlaybackFixture()) => {
  const container = document.createElement("div");
  document.body.appendChild(container);
  let root: Root | null = null;

  await act(async () => {
    root = createRoot(container);
    root.render(
      <AudioPlaybackProvider coordinator={f.coordinator}>
        {node}
      </AudioPlaybackProvider>,
    );
  });
  await act(async () => {
    await Promise.resolve();
  });

  return {
    container,
    async cleanup() {
      await act(async () => {
        root?.unmount();
      });
      container.remove();
    },
  };
};

describe("SoundDesignPanel", () => {
  it("uses the shared native session for project previews and exact scoped stop", async () => {
    const playing = deferred<void>();
    const f = audioPlaybackFixture();
    invokeMock.mockImplementation((command: string) =>
      command === "get_creative_audio_model_catalog"
        ? Promise.resolve({ install_root: "/tmp/creative", models: [] })
        : command === "play_story_audio"
          ? playing.promise
          : Promise.resolve(null),
    );
    const view = await render(
      <SoundDesignPanel
        projectId="story-1"
        sounds={[
          {
            id: "sound-1",
            title: "Bell",
            output_path: "/tmp/bell.wav",
            duration_ms: 4000,
            created_at_ms: 0,
          },
        ]}
        onSoundsChanged={vi.fn()}
      />,
      f,
    );
    const play = view.container.querySelector<HTMLButtonElement>(
      'button[aria-label="common.play"]',
    )!;
    await act(async () => play.click());
    expect(invokeMock).toHaveBeenCalledWith("play_story_audio", {
      path: "/tmp/bell.wav",
      sessionId: 1,
    });
    expect(play.getAttribute("aria-label")).toBe("common.stop");
    expect(play.disabled).toBe(false);
    await act(async () => play.click());
    expect(f.ended).toEqual([1]);
    expect(
      invokeMock.mock.calls.some(([command]) => command === "stop_story_audio"),
    ).toBe(false);
    await act(async () => playing.resolve());
    expect(play.getAttribute("aria-label")).toBe("common.play");
    await view.cleanup();
  });
  it("does not present a downloadable creative audio model as selected", async () => {
    invokeMock.mockResolvedValueOnce({
      install_root: "/tmp/vox-jot/creative-audio",
      models: [
        {
          id: "stable-audio-3-small-sfx",
          label: "Stable Audio 3 Small SFX",
          provider: "Stability AI",
          provider_id: "stability_ai",
          status_label: "Download required",
          installed: false,
          runnable: false,
          selected: false,
          active: false,
          downloadable: true,
          modes: ["sfx", "ambience"],
        },
      ],
    });

    const view = await render(
      <SoundDesignPanel
        projectId="story-1"
        sounds={[]}
        onSoundsChanged={vi.fn()}
      />,
    );

    expect(
      view.container.querySelector(
        'button[aria-label^="Selected creative audio model:"]',
      ),
    ).toBeNull();
    expect(view.container.textContent).not.toContain(
      "Stable Audio 3 Small SFX",
    );
    expect(view.container.textContent).toContain(
      "Download a creative audio model",
    );
    expect(view.container.textContent).toContain("Download required");

    await view.cleanup();
  });
});
