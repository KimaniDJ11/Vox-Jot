import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { SpeechResourceStore } from "@/stores/SpeechResourceStore";
import type { SpeechResources } from "./speechResources";

const mock = vi.hoisted(() => ({
  catalog: vi.fn(),
  profiles: vi.fn(),
  packs: vi.fn(),
  refreshSettings: vi.fn(),
  events: new Map<string, (event: { payload: unknown }) => void>(),
  settingsListeners: new Set<() => void>(),
  state: { committedSettings: null as unknown },
  failEvent: null as string | null,
  stopped: [] as string[],
}));
vi.mock("@/bindings", () => ({
  commands: { getAvailableTtsPacks: mock.packs },
}));
vi.mock("@/lib/modelPlatform", () => ({ getModelCatalog: mock.catalog }));
vi.mock("@/lib/ttsVoiceProfiles", () => ({
  listTtsVoiceProfiles: mock.profiles,
}));
vi.mock("@/lib/tauriEvents", () => ({
  listenRequired: async (
    event: string,
    handler: (event: { payload: unknown }) => void,
  ) => {
    if (event === mock.failEvent) throw new Error("Event registration failed");
    mock.events.set(event, handler);
    return () => {
      mock.events.delete(event);
      mock.stopped.push(event);
    };
  },
}));
vi.mock("@/stores/settingsStore", () => ({
  useSettingsStore: {
    getState: () => ({ ...mock.state, refreshSettings: mock.refreshSettings }),
    subscribe: (_selector: unknown, listener: () => void) => {
      mock.settingsListeners.add(listener);
      return () => mock.settingsListeners.delete(listener);
    },
  },
}));

let owner: SpeechResourceStore<SpeechResources>;
beforeEach(async () => {
  vi.resetModules();
  mock.events.clear();
  mock.settingsListeners.clear();
  mock.stopped.length = 0;
  mock.failEvent = null;
  mock.state.committedSettings = null;
  mock.catalog.mockReset().mockResolvedValue({ providers: [], models: [] });
  mock.profiles.mockReset().mockResolvedValue([]);
  mock.packs.mockReset().mockResolvedValue({ status: "ok", data: [] });
  mock.refreshSettings.mockReset().mockResolvedValue(undefined);
  owner = (await import("./speechResources")).speechResources;
});
afterEach(() => owner.dispose());
const event = (name: string, payload: unknown = {}) =>
  mock.events.get(name)!({ payload });

it("routes profile notifications and terminal TTS artifact invalidations to their own active resources", async () => {
  const catalog = owner.observe("catalog"),
    profiles = owner.observe("profiles"),
    packs = owner.observe("packs");
  for (const view of [catalog, profiles, packs]) view.subscribe(() => {});
  await Promise.all([catalog.refresh(), profiles.refresh(), packs.refresh()]);
  event("tts-profiles-changed");
  await profiles.refresh();
  expect(mock.profiles).toHaveBeenCalledTimes(2);
  expect(mock.catalog).toHaveBeenCalledTimes(1);
  event("voice-profile-progress");
  event("voice-profile-optimized");
  await profiles.refresh();
  expect(mock.profiles).toHaveBeenCalledTimes(3);
  event("artifact-download-progress", { domain: "stt", phase: "complete" });
  expect(mock.catalog).toHaveBeenCalledTimes(1);
  event("artifact-download-progress", { domain: "tts", phase: "complete" });
  await Promise.all([catalog.refresh(), packs.refresh()]);
  expect(mock.catalog).toHaveBeenCalledTimes(2);
  expect(mock.packs).toHaveBeenCalledTimes(2);
  expect(mock.profiles).toHaveBeenCalledTimes(3);
});

it("keeps storage invalidation cold for inactive keys while refreshing subscribers", async () => {
  const catalog = owner.observe("catalog");
  catalog.subscribe(() => {});
  await catalog.refresh();
  event("external-model-storage-changed");
  await catalog.refresh();
  expect(mock.catalog).toHaveBeenCalledTimes(2);
  expect(mock.profiles).not.toHaveBeenCalled();
  expect(mock.packs).not.toHaveBeenCalled();
  const profiles = owner.observe("profiles");
  profiles.subscribe(() => {});
  await profiles.refresh();
  expect(mock.profiles).toHaveBeenCalledTimes(1);
});

it("reconciles committed provider/model changes without refreshing on unrelated settings", async () => {
  const selected = (provider: string, model: string) => ({
    tts_voice_presets: [],
    tts_voice_selection: {
      kind: "configured",
      voice: { provider_id: provider, model_id: model },
    },
  });
  mock.state.committedSettings = selected("system_builtin", "system-default");
  const catalog = owner.observe("catalog");
  catalog.subscribe(() => {});
  await catalog.refresh();
  for (const notify of mock.settingsListeners) notify();
  expect(mock.catalog).toHaveBeenCalledTimes(1);
  mock.state.committedSettings = selected("mlx_kokoro", "kokoro-82m");
  for (const notify of mock.settingsListeners) notify();
  await catalog.refresh();
  expect(mock.catalog).toHaveBeenCalledTimes(2);
});

it("cleans partial required registrations and makes a failed connection retryable", async () => {
  mock.failEvent = "tts-profiles-changed";
  const catalog = owner.observe("catalog");
  catalog.subscribe(() => {});
  await catalog.refresh();
  expect(catalog.getSnapshot().error).toBe("Event registration failed");
  expect(mock.catalog).not.toHaveBeenCalled();
  expect(mock.events.size).toBe(0);
  mock.failEvent = null;
  await catalog.refresh();
  expect(catalog.getSnapshot().status).toBe("ready");
  expect(mock.catalog).toHaveBeenCalledTimes(1);
  owner.dispose();
  expect(mock.events.size).toBe(0);
  expect(mock.settingsListeners.size).toBe(0);
});

it("refreshes metadata and canonical settings in the background on focus without discarding usable data", async () => {
  const catalog = owner.observe("catalog");
  catalog.subscribe(() => {});
  await catalog.refresh();
  const data = catalog.getSnapshot().data;
  window.dispatchEvent(new Event("focus"));
  expect(catalog.getSnapshot().data).toBe(data);
  await catalog.refresh();
  expect(mock.catalog).toHaveBeenCalledTimes(2);
  expect(mock.refreshSettings).toHaveBeenCalledTimes(1);
  expect(mock.profiles).not.toHaveBeenCalled();
});
