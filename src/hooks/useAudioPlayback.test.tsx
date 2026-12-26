import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { AudioPlaybackProvider, useAudioPlayback } from "./useAudioPlayback";

const native = vi.hoisted(() => ({
  snapshot: vi.fn(),
  begin: vi.fn(),
  end: vi.fn(),
  stop: vi.fn(),
  error: vi.fn(),
}));
vi.mock("@/bindings", () => ({
  commands: {
    getAudioPolicy: native.snapshot,
    beginAudioPlayback: native.begin,
    endAudioPlayback: native.end,
    ttsStop: native.stop,
  },
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => () => {}),
}));
vi.mock("sonner", () => ({ toast: { error: native.error } }));
vi.mock("i18next", () => ({
  default: {
    t: (_key: string, options: { defaultValue: string }) =>
      options.defaultValue,
  },
}));

it("reports an unconfirmed release with an explicit Stop recovery action and never retries playback", async () => {
  (
    globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
  ).IS_REACT_ACT_ENVIRONMENT = true;
  const warning = vi.spyOn(console, "warn").mockImplementation(() => {});
  const policy = {
    revision: 0,
    interruption_epoch: 0,
    recording: false,
    active_session_id: null,
    closed: false,
  };
  native.snapshot.mockResolvedValue({
    policy,
    window_epoch: 0,
    request_sequence: 0,
  });
  native.begin.mockResolvedValue({
    status: "ok",
    data: {
      session_id: 1,
      policy: { ...policy, revision: 1, active_session_id: 1 },
    },
  });
  native.end.mockRejectedValue(new Error("Transport unavailable"));
  native.stop.mockResolvedValue({ status: "ok", data: null });
  let player!: ReturnType<typeof useAudioPlayback>;
  function Player() {
    player = useAudioPlayback(() => {});
    return null;
  }
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  await act(async () =>
    root.render(
      <AudioPlaybackProvider>
        <Player />
      </AudioPlaybackProvider>,
    ),
  );
  await act(async () => {
    await player.acquire();
  });
  await act(async () => player.release());
  expect(native.error).toHaveBeenCalledWith(
    "Audio stop could not be confirmed.",
    expect.any(Object),
  );
  expect(native.stop).not.toHaveBeenCalled();
  const action = native.error.mock.calls[0][1].action as {
    label: string;
    onClick: () => void;
  };
  expect(action.label).toBe("Stop audio");
  await act(async () => action.onClick());
  expect(native.stop).toHaveBeenCalledTimes(1);
  expect(native.begin).toHaveBeenCalledTimes(1);
  expect(warning).toHaveBeenCalledTimes(1);
  await act(async () => root.unmount());
  container.remove();
});
