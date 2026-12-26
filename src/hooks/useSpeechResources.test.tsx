import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import type { AppSettings, SettingsSnapshot } from "@/bindings";

const native = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: native.invoke }));
vi.mock("@/i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("@/lib/tauriEvents", () => ({
  listen: async () => () => {},
  listenRequired: async () => () => {},
}));
import { useSettingsStore } from "@/stores/settingsStore";
import { useTtsPresets } from "./useSpeechResources";

it("all saved-voice and audio-context readers keep the committed selection during an optimistic edit", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  let receipt!: (snapshot: SettingsSnapshot) => void;
  native.invoke.mockReturnValue(
    new Promise<SettingsSnapshot>((resolve) => {
      receipt = resolve;
    }),
  );
  const initial = {
    tts_voice_selection: { kind: "preset", preset_id: "native-voice" },
    tts_voice_presets: [
      { id: "native-voice", label: "Saved" },
      { id: "pending-voice", label: "Other saved voice" },
    ],
  } as AppSettings;
  useSettingsStore
    .getState()
    .acceptSettingsSnapshot({ revision: 1000, settings: initial });
  let view!: ReturnType<typeof useTtsPresets>;
  function Harness() {
    view = useTtsPresets();
    return null;
  }
  const host = document.createElement("div"),
    root = createRoot(host);
  try {
    await act(async () => root.render(<Harness />));
    const committed = view.voiceSettings;
    let update!: Promise<boolean>;
    await act(async () => {
      update = useSettingsStore
        .getState()
        .updateSetting("tts_voice_selection", {
          kind: "preset",
          preset_id: "pending-voice",
        });
    });
    expect(useSettingsStore.getState().settings?.tts_voice_selection).toEqual({
      kind: "preset",
      preset_id: "pending-voice",
    });
    expect(view.voiceSettings).toBe(committed);
    expect(view.presets.map((preset) => preset.id)).toEqual([
      "native-voice",
      "pending-voice",
    ]);
    await act(async () => {
      receipt({
        revision: 1001,
        settings: {
          ...initial,
          tts_voice_selection: { kind: "preset", preset_id: "pending-voice" },
          tts_voice_presets: initial.tts_voice_presets,
        } as AppSettings,
      });
      await update;
    });
    expect(view.voiceSettings.tts_voice_selection).toEqual({
      kind: "preset",
      preset_id: "pending-voice",
    });
    expect(view.presets.map((preset) => preset.id)).toEqual([
      "native-voice",
      "pending-voice",
    ]);
  } finally {
    await act(async () => root.unmount());
    vi.unstubAllGlobals();
  }
});
