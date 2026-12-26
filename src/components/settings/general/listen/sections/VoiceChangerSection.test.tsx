import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type {
  CatalogModelDescriptor,
  ProviderDescriptor,
} from "@/lib/modelPlatform";
import { VoiceChangerSection } from "./VoiceChangerSection";
import { convertVoiceRecording } from "@/lib/voiceChanger";
import { readFile } from "@tauri-apps/plugin-fs";
import { pcmFixture } from "@/test/pcmFixture";

const commandMocks = vi.hoisted(() => ({
  voiceSampleStart: vi.fn(),
  voiceSampleStop: vi.fn(),
  voiceSampleCancel: vi.fn().mockResolvedValue(undefined),
  installTtsModel: vi.fn(),
  cancelArtifactDownload: vi.fn(),
}));

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (_key: string, options?: { defaultValue?: string }) =>
      options?.defaultValue ?? _key,
  }),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async () => vi.fn()),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

vi.mock("@tauri-apps/plugin-fs", () => ({
  readFile: vi.fn(),
}));

vi.mock("@/bindings", () => ({
  commands: commandMocks,
}));

vi.mock("@/lib/voiceChanger", () => ({
  convertVoiceRecording: vi.fn(),
  convertVoiceSample: vi.fn(),
}));
vi.mock("@/components/ui/AudioPlayer", () => ({
  AudioPlayer: () => {
    const label = "Converted audio player";
    return <div>{label}</div>;
  },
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

const openVoiceModel: CatalogModelDescriptor = {
  id: "openvoice",
  provider_id: "openvoice",
  domain: "tts",
  source_kind: "runtime",
  label: "OpenVoice",
  description: "OpenVoice",
  installed: true,
  selected: false,
  active: false,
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

describe("VoiceChangerSection", () => {
  const voiceChangerDraftKey = "vox-jot-voice-changer-draft-v1";

  beforeEach(() => {
    installLocalStorageMock();
    window.localStorage.clear();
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
      async update(node: React.ReactNode) {
        await act(async () => root?.render(node));
      },
      async cleanup() {
        await act(async () => {
          root?.unmount();
        });
        container.remove();
      },
    };
  };

  const unavailableOpenVoiceModel: CatalogModelDescriptor = {
    ...openVoiceModel,
    installed: false,
    runnable: false,
  };

  it("renders the voice changer panel without blanking the app", async () => {
    const view = await render(
      <VoiceChangerSection
        showTitle={false}
        speech={
          {
            profileResourceStatus: "ready",
            profiles: [
              {
                id: "profile-1",
                label: "Target",
                description: null,
                sample_path: "/tmp/target.wav",
                transcript: null,
                provider_id: "openvoice",
                model_id: "openvoice",
                ready: true,
              },
            ],
            visibleModels: [openVoiceModel],
            visibleProviders: [provider],
            packs: [{ id: "openvoice", label: "OpenVoice", installed: true }],
            refreshAll: vi.fn(),
          } as never
        }
      />,
    );

    expect(view.container.textContent).toContain("OpenVoice");
    expect(view.container.textContent).toContain("Tone blend");

    await view.cleanup();
  });

  const captureSpeech = () => ({
    profileResourceStatus: "ready",
    profiles: [{ id: "profile-1", label: "Target", ready: true }],
    visibleModels: [openVoiceModel],
    visibleProviders: [provider],
    packs: [{ id: "openvoice", installed: true }],
    refreshAll: vi.fn(),
  });

  it("retains a target through profile failure and requires explicit repair when it disappears", async () => {
    const speech = captureSpeech();
    const view = await render(
      <VoiceChangerSection speech={speech as never} showTitle={false} />,
    );
    try {
      expect(view.container.querySelector("select")?.value).toBe("profile-1");
      await view.update(
        <VoiceChangerSection
          speech={{ ...speech, profileResourceStatus: "failed" } as never}
          showTitle={false}
        />,
      );
      expect(view.container.querySelector("select")?.value).toBe("profile-1");
      const changed = {
        ...speech,
        profiles: [{ id: "other", label: "Other target", ready: true }],
      };
      await view.update(
        <VoiceChangerSection speech={changed as never} showTitle={false} />,
      );
      expect(view.container.querySelector("select")?.value).toBe("");
      expect(
        view.container.querySelector("select")?.selectedOptions[0]?.textContent,
      ).toBe("Choose a target profile");
      await view.update(
        <VoiceChangerSection
          speech={{ ...changed, profiles: [...changed.profiles] } as never}
          showTitle={false}
        />,
      );
      expect(view.container.querySelector("select")?.value).toBe("");
    } finally {
      await view.cleanup();
    }
  });

  it("records decodable WAV bytes and converts them using canonical selected IDs", async () => {
    const wav = pcmFixture();
    commandMocks.voiceSampleStart.mockResolvedValue({
      status: "ok",
      data: null,
    });
    commandMocks.voiceSampleStop.mockResolvedValue({ status: "ok", data: wav });
    vi.mocked(convertVoiceRecording).mockResolvedValue({
      output_path: "/tmp/converted.wav",
      source_path: "/tmp/source.wav",
      target_profile_label: "Target",
      provider_id: "openvoice",
      model_id: "openvoice",
    });
    vi.mocked(readFile).mockResolvedValue(new Uint8Array(wav));
    Object.defineProperty(URL, "createObjectURL", {
      configurable: true,
      value: vi.fn(() => "blob:converted"),
    });
    Object.defineProperty(URL, "revokeObjectURL", {
      configurable: true,
      value: vi.fn(),
    });
    const view = await render(
      <VoiceChangerSection speech={captureSpeech() as never} />,
    );
    await act(async () =>
      Array.from(view.container.querySelectorAll("button"))
        .find((b) => b.textContent === "Record Mic")
        ?.click(),
    );
    expect(view.container.textContent).toContain("Listening.");
    await act(async () =>
      Array.from(view.container.querySelectorAll("button"))
        .find((b) => b.textContent === "Stop & Convert")
        ?.click(),
    );
    expect(commandMocks.voiceSampleStop).toHaveBeenCalledExactlyOnceWith(
      commandMocks.voiceSampleStart.mock.calls[0][0],
    );
    expect(convertVoiceRecording).toHaveBeenCalledExactlyOnceWith(
      wav,
      "profile-1",
      0.3,
      "openvoice",
      "openvoice",
    );
    expect(view.container.textContent).toContain("Converted audio player");
    await view.cleanup();
    expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:converted");
  });

  it("leaving during native microphone startup cancels that operation and never converts its late result", async () => {
    let ready!: (result: { status: "ok"; data: null }) => void;
    commandMocks.voiceSampleStart.mockReturnValue(
      new Promise((done) => {
        ready = done;
      }),
    );
    commandMocks.voiceSampleCancel.mockResolvedValue(undefined);
    const view = await render(
      <VoiceChangerSection speech={captureSpeech() as never} />,
    );
    await act(async () =>
      Array.from(view.container.querySelectorAll("button"))
        .find((b) => b.textContent === "Record Mic")
        ?.click(),
    );
    expect(view.container.textContent).toContain(
      "listen.voiceChanger.startingRecording",
    );
    await view.cleanup();
    expect(commandMocks.voiceSampleCancel).toHaveBeenCalledWith(
      commandMocks.voiceSampleStart.mock.calls[0][0],
    );
    await act(async () => ready({ status: "ok", data: null }));
    expect(convertVoiceRecording).not.toHaveBeenCalled();
  });

  it("renders while voice changer models are still loading", async () => {
    const view = await render(
      <VoiceChangerSection
        showTitle={false}
        speech={
          {
            profileResourceStatus: "ready",
            profiles: [],
            visibleModels: [],
            visibleProviders: [],
            packs: [],
            refreshAll: vi.fn(),
          } as never
        }
      />,
    );

    expect(view.container.textContent).toContain("No model selected");
    expect(view.container.textContent).toContain("No ready profiles");
    expect(view.container.textContent).toContain("Tone blend");

    await view.cleanup();
  });

  it("does not auto-select a voice changer catalog model that is not downloaded", async () => {
    window.localStorage.removeItem(voiceChangerDraftKey);

    const view = await render(
      <VoiceChangerSection
        showTitle={false}
        speech={
          {
            profileResourceStatus: "ready",
            profiles: [
              {
                id: "profile-1",
                label: "Target",
                description: null,
                sample_path: "/tmp/target.wav",
                transcript: null,
                provider_id: "openvoice",
                model_id: "openvoice",
                ready: true,
              },
            ],
            visibleModels: [unavailableOpenVoiceModel],
            visibleProviders: [provider],
            packs: [],
            refreshAll: vi.fn(),
          } as never
        }
      />,
    );

    expect(view.container.textContent).toContain("No model selected");
    expect(view.container.textContent).not.toContain("Ready");

    await view.cleanup();
  });

  it("shows downloadable voice changer models without marking them selected", async () => {
    window.localStorage.setItem(
      voiceChangerDraftKey,
      JSON.stringify({ providerId: "openvoice", modelId: "openvoice" }),
    );

    const view = await render(
      <VoiceChangerSection
        showTitle={false}
        speech={
          {
            profileResourceStatus: "ready",
            profiles: [],
            visibleModels: [unavailableOpenVoiceModel],
            visibleProviders: [provider],
            packs: [],
            refreshAll: vi.fn(),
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
      'button[aria-label="Download {{modelLabel}} for Voice Changer"]',
    );

    await act(async () => {
      (downloadButton as HTMLButtonElement | null)?.click();
    });

    expect(commandMocks.installTtsModel).toHaveBeenCalledWith(
      "openvoice",
      "openvoice",
    );

    await view.cleanup();
    window.localStorage.removeItem(voiceChangerDraftKey);
  });
});
