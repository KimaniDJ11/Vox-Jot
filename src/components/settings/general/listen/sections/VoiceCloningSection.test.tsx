import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type {
  CatalogModelDescriptor,
  ProviderDescriptor,
} from "@/lib/modelPlatform";
import { VoiceCloningSection } from "./VoiceCloningSection";
import { save } from "@tauri-apps/plugin-dialog";
import { pcmFixture } from "@/test/pcmFixture";

const commandMocks = vi.hoisted(() => ({
  voiceSampleStart: vi.fn(),
  voiceSampleStop: vi.fn(),
  voiceSampleCancel: vi.fn().mockResolvedValue(undefined),
  voiceSampleSave: vi.fn(),
  saveTtsVoiceProfileReferenceAudio: vi.fn(),
  installTtsModel: vi.fn(),
  cancelArtifactDownload: vi.fn(),
}));

vi.mock("react-i18next", () => ({
  Trans: () => null,
  useTranslation: () => ({
    t: (_key: string, options?: { defaultValue?: string }) =>
      options?.defaultValue ?? _key,
  }),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => vi.fn()),
}));

vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: vi.fn(async () => vi.fn()),
  }),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
  save: vi.fn(),
}));

vi.mock("@/bindings", () => ({
  commands: commandMocks,
}));

vi.mock("@/lib/ttsVoiceProfiles", () => ({
  createTtsVoiceProfile: vi.fn(),
  clearProfileCollectedData: vi.fn(),
  importTtsVoiceProfileSample: vi.fn(),
  setActiveImprovementProfile: vi.fn(),
}));

function installLocalStorageMock() {
  const store = new Map<string, string>();
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    value: {
      getItem: vi.fn((key: string) => store.get(key) ?? null),
      setItem: vi.fn((key: string, value: string) => {
        store.set(key, value);
      }),
      removeItem: vi.fn((key: string) => {
        store.delete(key);
      }),
      clear: vi.fn(() => {
        store.clear();
      }),
    },
  });
  Object.defineProperty(window, "localStorage", {
    configurable: true,
    value: globalThis.localStorage,
  });
}

const runtime = {
  id: "speech-runtime",
  label: "Speech runtime",
  engine_family: "openvoice",
  auto_routed: true,
};

const capabilities = {
  downloadable: true,
  loadable: true,
  local_only: true,
  supports_translation: false,
  supports_streaming: false,
  supports_voice_cloning: true,
  supports_instruction_prompt: false,
  supports_inline_tags: false,
};

const provider: ProviderDescriptor = {
  id: "openvoice",
  domain: "tts",
  source_kind: "runtime",
  label: "OpenVoice",
  description: "OpenVoice",
  source_label: "OpenVoice",
  source_url: null,
  runtime,
  available: true,
  local_only: true,
  license_label: null,
  capabilities,
};

const cloneModel: CatalogModelDescriptor = {
  id: "openvoice",
  provider_id: "openvoice",
  domain: "tts",
  source_kind: "runtime",
  label: "OpenVoice",
  description: "OpenVoice",
  installed: true,
  selected: false,
  active: true,
  runnable: true,
  downloadable: true,
  source_label: "OpenVoice",
  source_url: null,
  runtime,
  license_label: null,
  locale: null,
  supported_languages: ["en"],
  readiness_status: null,
  readiness_issues: [],
  capabilities,
  delivery_support: {
    expressiveness_mode: "unsupported",
    advanced_controls: [],
  },
};

describe("VoiceCloningSection", () => {
  beforeEach(() => {
    installLocalStorageMock();
    window.localStorage.clear();
    vi.clearAllMocks();
    commandMocks.installTtsModel.mockResolvedValue({
      status: "ok",
      data: null,
    });
    commandMocks.cancelArtifactDownload.mockResolvedValue({
      status: "ok",
      data: null,
    });
  });

  const render = async (node: React.ReactNode) => {
    const container = document.createElement("div");
    document.body.appendChild(container);
    let root: Root | null = null;

    await act(async () => {
      root = createRoot(container);
      root.render(node);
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

  const unavailableCloneModel: CatalogModelDescriptor = {
    ...cloneModel,
    installed: false,
    active: false,
    runnable: false,
  };

  it("renders with an existing clone profile", async () => {
    const view = await render(
      <VoiceCloningSection
        showTitle={false}
        speech={
          {
            settings: { tts_enabled: true },
            ttsEnabled: true,
            cloneCapableModels: [cloneModel],
            allProviders: [provider],
            activeModel: cloneModel,
            profiles: [
              {
                id: "profile-1",
                label: "Target",
                description: null,
                transcript: null,
                compatible_provider_ids: ["openvoice"],
                compatible_model_ids: ["openvoice"],
                has_reference_audio: true,
                reference_audio_path: "/tmp/target.wav",
                sample_rate_hz: 24000,
                ready: true,
                continuous_improvement_enabled: false,
                collected_audio_duration_secs: 0,
                satisfactory_threshold_secs: 0,
                fully_optimized: false,
              },
            ],
            busyProfileAction: null,
            loadingPlatform: false,
            statusMessage: null,
            setStatusMessage: vi.fn(),
            setBusyProfileAction: vi.fn(),
            refreshProfiles: vi.fn(),
            createPresetFromProfile: vi.fn(),
          } as never
        }
      />,
    );

    expect(view.container.textContent).toContain("Generate");
    expect(view.container.textContent).toContain("OpenVoice");
    expect(view.container.textContent).toContain("Add reference");

    await view.cleanup();
  });

  const captureSpeech = () => ({
    settings: { tts_enabled: true },
    ttsEnabled: true,
    cloneCapableModels: [cloneModel],
    allProviders: [provider],
    activeModel: cloneModel,
    profiles: [],
    busyProfileAction: null,
    loadingPlatform: false,
    statusMessage: null,
    setStatusMessage: vi.fn(),
    setBusyProfileAction: vi.fn(),
    refreshProfiles: vi.fn(),
    createPresetFromProfile: vi.fn(),
  });

  it("records and saves a complete native WAV through the normal reference-audio controls", async () => {
    const speech = captureSpeech();
    const wav = pcmFixture();
    commandMocks.voiceSampleStart.mockResolvedValue({
      status: "ok",
      data: null,
    });
    commandMocks.voiceSampleStop.mockResolvedValue({ status: "ok", data: wav });
    commandMocks.voiceSampleSave.mockResolvedValue({
      status: "ok",
      data: "/tmp/reference.wav",
    });
    vi.mocked(save).mockResolvedValue("/tmp/reference");
    const view = await render(<VoiceCloningSection speech={speech as never} />);
    await act(async () =>
      (
        view.container.querySelector(
          'button[aria-label="Record from microphone"]',
        ) as HTMLButtonElement
      ).click(),
    );
    expect(view.container.textContent).toContain("Recording… tap Stop");
    await act(async () =>
      (
        view.container.querySelector(
          'button[aria-label="Stop recording"]',
        ) as HTMLButtonElement
      ).click(),
    );
    expect(commandMocks.voiceSampleStop).toHaveBeenCalledExactlyOnceWith(
      commandMocks.voiceSampleStart.mock.calls[0][0],
    );
    expect(commandMocks.voiceSampleSave).toHaveBeenCalledExactlyOnceWith(
      "/tmp/reference.wav",
      wav,
    );
    expect(speech.setStatusMessage).toHaveBeenLastCalledWith(
      "Recording saved. Ready to generate.",
    );
    expect(view.container.textContent).toContain("reference.wav");
    await view.cleanup();
  });

  it("cancels pending microphone startup visibly and never treats late readiness as a recording", async () => {
    const speech = captureSpeech();
    let ready!: (result: { status: "ok"; data: null }) => void;
    commandMocks.voiceSampleStart.mockReturnValue(
      new Promise((done) => {
        ready = done;
      }),
    );
    commandMocks.voiceSampleCancel.mockResolvedValue(undefined);
    const view = await render(<VoiceCloningSection speech={speech as never} />);
    await act(async () =>
      (
        view.container.querySelector(
          'button[aria-label="Record from microphone"]',
        ) as HTMLButtonElement
      ).click(),
    );
    expect(speech.setStatusMessage).toHaveBeenLastCalledWith(
      "listen.voiceCloning.startingRecording",
    );
    expect(
      view.container.querySelector(
        '[aria-label="listen.voiceCloning.recordingAudio"]',
      ),
    ).toBeNull();
    await act(async () =>
      (
        view.container.querySelector(
          'button[aria-label="Stop recording"]',
        ) as HTMLButtonElement
      ).click(),
    );
    expect(commandMocks.voiceSampleCancel).toHaveBeenCalledWith(
      commandMocks.voiceSampleStart.mock.calls[0][0],
    );
    await act(async () => ready({ status: "ok", data: null }));
    expect(
      view.container.querySelector(
        'button[aria-label="Record from microphone"]',
      ),
    ).not.toBeNull();
    expect(commandMocks.voiceSampleStop).not.toHaveBeenCalled();
    expect(commandMocks.voiceSampleSave).not.toHaveBeenCalled();
    await view.cleanup();
  });

  it("closing a Save dialog's view prevents a late selection from writing or changing a new draft", async () => {
    const speech = captureSpeech();
    let choose!: (path: string | null) => void;
    commandMocks.voiceSampleStart.mockResolvedValue({
      status: "ok",
      data: null,
    });
    commandMocks.voiceSampleStop.mockResolvedValue({
      status: "ok",
      data: pcmFixture(),
    });
    vi.mocked(save).mockReturnValue(
      new Promise((done) => {
        choose = done;
      }),
    );
    const view = await render(<VoiceCloningSection speech={speech as never} />);
    await act(async () =>
      (
        view.container.querySelector(
          'button[aria-label="Record from microphone"]',
        ) as HTMLButtonElement
      ).click(),
    );
    await act(async () =>
      (
        view.container.querySelector(
          'button[aria-label="Stop recording"]',
        ) as HTMLButtonElement
      ).click(),
    );
    await view.cleanup();
    await act(async () => choose("/tmp/late.wav"));
    expect(commandMocks.voiceSampleSave).not.toHaveBeenCalled();
  });

  it("shows downloadable clone-capable models without marking them selected", async () => {
    const view = await render(
      <VoiceCloningSection
        showTitle={false}
        speech={
          {
            settings: { tts_enabled: true },
            ttsEnabled: true,
            cloneCapableModels: [unavailableCloneModel],
            allProviders: [provider],
            activeModel: null,
            profiles: [],
            busyProfileAction: null,
            loadingPlatform: false,
            statusMessage: null,
            setStatusMessage: vi.fn(),
            setBusyProfileAction: vi.fn(),
            refreshAll: vi.fn(),
            refreshProfiles: vi.fn(),
            createPresetFromProfile: vi.fn(),
          } as never
        }
      />,
    );

    const modelsButton = Array.from(
      view.container.querySelectorAll("button"),
    ).find((button) => button.textContent?.includes("Models"));

    await act(async () => {
      modelsButton?.click();
    });

    expect(document.body.textContent).toContain("OpenVoice");
    expect(document.body.textContent).not.toContain("Downloaded Models");
    expect(document.body.textContent).toContain("Available to Download");
    expect(document.body.textContent).toContain("Download required");
    expect(document.body.textContent).not.toContain("Selected");

    const downloadButton = document.body.querySelector(
      'button[aria-label="Download {{modelLabel}} for voice cloning"]',
    );

    await act(async () => {
      (downloadButton as HTMLButtonElement | null)?.click();
    });

    expect(commandMocks.installTtsModel).toHaveBeenCalledWith(
      "openvoice",
      "openvoice",
    );

    await view.cleanup();
  });

  it("keeps the model picker usable when TTS generation is disabled", async () => {
    const view = await render(
      <VoiceCloningSection
        showTitle={false}
        speech={
          {
            settings: { tts_enabled: false },
            ttsEnabled: false,
            cloneCapableModels: [unavailableCloneModel],
            allProviders: [provider],
            activeModel: null,
            profiles: [],
            busyProfileAction: null,
            loadingPlatform: false,
            statusMessage: null,
            setStatusMessage: vi.fn(),
            setBusyProfileAction: vi.fn(),
            refreshAll: vi.fn(),
            refreshProfiles: vi.fn(),
            createPresetFromProfile: vi.fn(),
          } as never
        }
      />,
    );

    const modelsButton = Array.from(
      view.container.querySelectorAll("button"),
    ).find((button) => button.textContent?.includes("Models"));

    expect(modelsButton).toBeTruthy();
    expect((modelsButton as HTMLButtonElement).disabled).toBe(false);

    await act(async () => {
      modelsButton?.click();
    });

    expect(document.body.textContent).toContain("Available to Download");

    const downloadButton = document.body.querySelector(
      'button[aria-label="Download {{modelLabel}} for voice cloning"]',
    ) as HTMLButtonElement | null;

    expect(downloadButton).toBeTruthy();
    expect(downloadButton?.disabled).toBe(false);

    await act(async () => {
      downloadButton?.click();
    });

    expect(commandMocks.installTtsModel).toHaveBeenCalledWith(
      "openvoice",
      "openvoice",
    );

    await view.cleanup();
  });
});
