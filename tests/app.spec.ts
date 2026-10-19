import { expect, test, type Page } from "@playwright/test";
import type {
  AudioPolicySnapshot,
  RefineModelDescriptor,
  OcrModelDescriptor,
  WebPlaybackIntent,
  ReaderStoredDocument,
  ModelPlatformOverview,
  TtsVoicePreset,
} from "../src/bindings";

import ttsControlContract from "../test-data/contracts/tts-controls.json" with { type: "json" };

const pageErrors = new WeakMap<Page, string[]>();
const consoleErrors = new WeakMap<Page, string[]>();
const consoleWarnings = new WeakMap<Page, string[]>();

type VoxJotTestBridge = {
  __voxJotAudioElements: HTMLAudioElement[];
  __voxJotEmit: (event: string, payload: unknown) => void;
  __voxJotPreviewResolution?: (args: Record<string, unknown>) => Promise<null>;
  __voxJotFinishPreview?: () => void;
  __voxJotCommandCalls: Array<{ cmd: string; args: Record<string, unknown> }>;
  __voxJotSetRecording: (recording: boolean, interrupt?: boolean) => void;
  __voxJotFinishAudioRead: () => void;
  __voxJotFinishReaderRender: () => void;
  __voxJotFinishCoach: () => void;
  __voxJotFinishOcrRuntime: () => void;
  __voxJotFinishSttInstall: (
    outcome: "success" | "cancelled" | "failed",
  ) => void;
  __voxJotFinishRefineCancelError: (index: number) => void;
  __voxJotFinishRefineInstall: (
    outcome?: "success" | "cancelled_after_commit" | "failed",
  ) => void;
  __voxJotShutdownPhase: "running" | "draining" | "ready" | "failed";

  __voxJotFinishOcrImport: (
    outcome: "success" | "cancelled_after_commit" | "failed",
  ) => void;
};

declare global {
  interface Window extends VoxJotTestBridge {}
}

test.beforeEach(async ({ page }) => {
  pageErrors.set(page, []);
  consoleErrors.set(page, []);
  consoleWarnings.set(page, []);
  page.on("pageerror", (error) => pageErrors.get(page)?.push(error.message));
  page.on("console", (message) => {
    if (message.type() === "error") {
      consoleErrors.get(page)?.push(message.text());
    } else if (message.type() === "warning") {
      consoleWarnings.get(page)?.push(message.text());
    }
  });
});

test.afterEach(async ({ page }) => {
  expect(pageErrors.get(page) ?? [], "uncaught browser errors").toEqual([]);
  expect(consoleErrors.get(page) ?? [], "browser console errors").toEqual([]);
  expect(consoleWarnings.get(page) ?? [], "browser console warnings").toEqual(
    [],
  );
});

type Scenario = {
  appleAvailable: boolean;
  modelOverview?: ModelPlatformOverview;
  ttsPresets?: TtsVoicePreset[];
  hasAnyModels: boolean;
  historyEntries: Array<Record<string, unknown>>;
  permissions: {
    accessibility: boolean;
    inputMonitoring: boolean;
    microphone: boolean;
    screenRecording: boolean;
  };
  postOnboardingPermissions?: {
    accessibility?: boolean;
    inputMonitoring?: boolean;
    microphone?: boolean;
    screenRecording?: boolean;
  };
  platform: "macos" | "windows" | "linux";
  settings: Record<string, unknown>;
  models: Array<Record<string, unknown>>;
  corrections?: Array<Record<string, unknown>>;
  watchFolders?: Array<Record<string, unknown>>;
  readerDocuments?: ReaderStoredDocument[];
  readerRemoveFailures?: number;
  shutdownPhase?: VoxJotTestBridge["__voxJotShutdownPhase"];
  copyFailure?: boolean;
  delayedAudioRead?: boolean;
  delayedReaderRender?: boolean;
  delayedCoach?: boolean;
  coachFailures?: number;
  ocrModels?: OcrModelDescriptor[];
  ocrCancelFailures?: number;
  ocrPickerCancelled?: boolean;
  sttStage?: "downloading" | "installing";
  sttCancelFailures?: number;
  refineModels?: RefineModelDescriptor[];
  refineStage?: "downloading" | "installing_runtime";
  refineCancelFailures?: number;
  refineDelayedCancelError?: boolean;
};

type ScenarioOverrides = Omit<Partial<Scenario>, "permissions"> & {
  permissions?: Partial<Scenario["permissions"]>;
};

const storedReaderDocument: ReaderStoredDocument = {
  id: "reader-test-document",
  path: "/Users/test/Documents/research.pdf",
  name: "research.pdf",
  kind: "pdf",
  size_bytes: 128000,
  source_modified_ms: 1,
  word_count: 480,
  page_count: 2,
  section_count: 3,
  extraction_engine: "test-python",
  thumbnail_data_url: null,
  imported_at_ms: 1,
  updated_at_ms: 1,
};

const baseProviders = [
  {
    id: "apple_intelligence",
    label: "Apple Intelligence",
    base_url: "",
    allow_base_url_edit: false,
    models_endpoint: null,
    supports_structured_output: true,
  },
  {
    id: "openai",
    label: "OpenAI",
    base_url: "https://api.openai.com/v1",
    allow_base_url_edit: false,
    models_endpoint: "/models",
    supports_structured_output: true,
  },
  {
    id: "custom",
    label: "Custom",
    base_url: "",
    allow_base_url_edit: true,
    models_endpoint: "/models",
    supports_structured_output: true,
  },
];

const baseBindings = {
  cancel: {
    id: "cancel",
    name: "Cancel Shortcut",
    description: "Cancel the current recording.",
    default_binding: "Escape",
    current_binding: "Escape",
  },
  transcribe: {
    id: "transcribe",
    name: "Transcribe Shortcut",
    description: "Record and transcribe your voice.",
    default_binding: "Option+Space",
    current_binding: "Option+Space",
  },
  transcribe_with_post_process: {
    id: "transcribe_with_post_process",
    name: "Post-Processing Hotkey",
    description: "Always run post-processing before paste.",
    default_binding: "Option+Shift+Space",
    current_binding: "Option+Shift+Space",
  },
};

const downloadedModel = {
  accuracy_score: 0.85,
  description: "Fast and accurate",
  engine_type: "Parakeet",
  filename: "parakeet.bin",
  id: "parakeet-tdt-0.6b-v3",
  is_custom: false,
  is_directory: false,
  is_downloaded: true,
  is_downloading: false,
  is_recommended: true,
  name: "Parakeet V3",
  size_mb: 540,
  speed_score: 0.92,
  supported_languages: ["en"],
  supports_translation: false,
  url: null,
};

const availableModel = {
  ...downloadedModel,
  is_downloaded: false,
};

const largeAvailableModel = {
  ...availableModel,
  id: "large-v3",
  name: "Large V3",
  filename: "large-v3.bin",
  size_mb: 1536,
  is_recommended: false,
};

const moonshineAvailableModel = {
  ...availableModel,
  id: "moonshine-base",
  name: "Moonshine Base",
  filename: "moonshine-base.bin",
  size_mb: 280,
  is_recommended: false,
};

const baseSettings = {
  app_aware_tone_enabled: false,
  app_language: "en",
  audio_feedback: false,
  audio_feedback_volume: 0.75,
  auto_submit: false,
  auto_submit_key: "cmd_enter",
  autostart_enabled: false,
  bindings: baseBindings,
  clipboard_handling: "dont_modify",
  clamshell_microphone: "Default",
  custom_words: [],
  debug_mode: false,
  experimental_enabled: true,
  external_script_path: null,
  fallback_to_raw_on_failure: true,
  history_limit: 100,
  keyboard_implementation: "tauri",
  log_level: "info",
  max_rewrite_strength: 1,
  model_unload_timeout: "never",
  mute_while_recording: false,
  onboarding_completed: true,
  overlay_position: "bottom",
  recording_overlay_style: "compact",
  paste_delay_ms: 0,
  paste_method: "direct",
  personal_dictionary: [],
  post_process_api_keys: {
    apple_intelligence: "",
    custom: "",
    openai: "sk-test",
  },
  post_process_enabled: false,
  post_process_mode: "literal",
  post_process_models: {
    apple_intelligence: "",
    custom: "",
    openai: "gpt-4.1-mini",
  },
  post_process_prompts: [
    {
      id: "clean-up",
      name: "Clean up",
      prompt: "Improve grammar and clarity for the following text: ${output}",
    },
  ],
  post_process_providers: baseProviders,
  post_process_selected_prompt_id: "clean-up",
  post_process_provider_id: "openai",
  push_to_talk: false,
  recording_retention_period: "never",
  selected_language: "auto",
  selected_microphone: "Default",
  selected_model: downloadedModel.id,
  selected_output_device: "Default",
  show_preview_before_paste: false,
  show_tray_icon: true,
  sound_theme: "marimba",
  start_hidden: false,
  tone_definitions: [
    {
      id: "neutral",
      instruction:
        "Keep the tone neutral and close to the speaker's original wording.",
      label: "Neutral",
    },
  ],
  translate_to_english: false,
  typing_tool: "auto",
  update_checks_enabled: true,
  word_correction_threshold: 0.7,
  file_transcription_apply_dictionary: true,
};

const baseScenario: Scenario = {
  appleAvailable: true,
  hasAnyModels: true,
  historyEntries: [],
  models: [downloadedModel],
  permissions: {
    accessibility: true,
    inputMonitoring: true,
    microphone: true,
    screenRecording: true,
  },
  platform: "macos",
  settings: baseSettings,
  watchFolders: [],
};

const dictionaryCorrection = {
  id: 1,
  original: "FoxJot",
  corrected: "Vox Jot",
  frequency: 2,
  confidence: 1,
  exact_only: false,
  source_app: null,
  source_kind: "manual",
  first_seen: 1_700_000_000,
  last_seen: 1_700_000_100,
  is_active: true,
  user_approved: true,
  auto_apply: "always",
};

const makeHistoryEntry = (
  overrides: Partial<Record<string, unknown>>,
): Record<string, unknown> => ({
  id: 1,
  file_name: "entry.wav",
  timestamp: 1_774_000_000,
  saved: false,
  title: "Dictation",
  transcription_text: "",
  post_processed_text: null,
  post_process_prompt: null,
  dictionary_hits: [],
  output_text: null,
  field_snapshot_text: null,
  field_snapshot_at: null,
  field_snapshot_status: "not_requested",
  field_snapshot_error: null,
  source_language_detected: null,
  translation_target_language: null,
  translated_text: null,
  translation_route: null,
  translation_provider_id: null,
  translation_model_id: null,
  translation_origin: null,
  translation_destination: null,
  tts_requested: null,
  tts_engine: null,
  tts_voice_id: null,
  tts_locale: null,
  tts_trigger: null,
  tts_status: null,
  screen_context_metadata: null,
  duration_ms: null,
  ...overrides,
});

const clone = <T>(value: T): T => JSON.parse(JSON.stringify(value)) as T;

const mergeDeep = (
  target: Record<string, unknown>,
  source: Record<string, unknown>,
): void => {
  for (const [key, value] of Object.entries(source)) {
    if (
      value &&
      typeof value === "object" &&
      !Array.isArray(value) &&
      target[key] &&
      typeof target[key] === "object" &&
      !Array.isArray(target[key])
    ) {
      mergeDeep(
        target[key] as Record<string, unknown>,
        value as Record<string, unknown>,
      );
    } else {
      target[key] = value;
    }
  }
};

const bootApp = async (
  page: Page,
  overrides: ScenarioOverrides = {},
  entryPath = "/",
) => {
  const scenario = clone(baseScenario);
  mergeDeep(scenario, overrides);

  await page.addInitScript((activeScenario: Scenario) => {
    window.localStorage.removeItem("vox-jot-sidebar-collapsed");

    const callbacks: Record<number, (...args: unknown[]) => void> = {};
    let callbackId = 0;
    let eventListenerId = 0;
    let accessibilityChecks = 0;
    let inputMonitoringChecks = 0;
    let microphoneChecks = 0;
    let screenRecordingChecks = 0;
    let settingsRevision = 0;
    const listeners = new Map<number, { event: string; handler: number }>();
    const emit = (event: string, payload: unknown) => {
      for (const [id, listener] of listeners) {
        if (listener.event === event)
          callbacks[listener.handler]?.({ event, id, payload });
      }
    };
    window.__voxJotEmit = emit;
    let finishOcrRuntime: (() => void) | null = null;
    let ocrPending: string | null = null;
    let ocrCancelled = false;
    let ocrCancelFailures = activeScenario.ocrCancelFailures ?? 0;
    window.__voxJotFinishOcrRuntime = () => finishOcrRuntime?.();
    let finishOcrImport:
      | ((outcome: "success" | "cancelled_after_commit" | "failed") => void)
      | null = null;
    window.__voxJotFinishOcrImport = (outcome) => finishOcrImport?.(outcome);
    let finishRefineInstall:
      | ((outcome?: "success" | "cancelled_after_commit" | "failed") => void)
      | null = null;
    let refinePending: string | null = null;
    let refineCancelFailures = activeScenario.refineCancelFailures ?? 0;
    const refineCancelErrors: Array<() => void> = [];
    window.__voxJotFinishRefineCancelError = (index) =>
      refineCancelErrors[index]?.();
    window.__voxJotFinishRefineInstall = (outcome) =>
      finishRefineInstall?.(outcome);

    window.__voxJotAudioElements = [];
    window.Audio = new Proxy(window.Audio, {
      construct(target, args) {
        const audio = Reflect.construct(target, args) as HTMLAudioElement;
        window.__voxJotAudioElements.push(audio);
        return audio;
      },
    });
    window.__voxJotShutdownPhase = activeScenario.shutdownPhase ?? "running";

    let audioPolicy: AudioPolicySnapshot = {
      revision: 0,
      interruption_epoch: 0,
      recording: false,
      active_session_id: null,
      closed: false,
    };
    let audioSessionId = 0;
    let audioRequestSequence = 0;
    let activeAudioRequest = 0;
    const updateAudioPolicy = (patch: Partial<AudioPolicySnapshot>) => {
      audioPolicy = {
        ...audioPolicy,
        ...patch,
        revision: audioPolicy.revision + 1,
      };
      emit("audio-policy-changed", { ...audioPolicy });
    };
    const admitAudio = (intent: WebPlaybackIntent) => {
      if (
        intent.window_epoch === 0 &&
        intent.request_sequence === activeAudioRequest &&
        audioPolicy.active_session_id !== null &&
        !audioPolicy.closed
      )
        return {
          session_id: audioPolicy.active_session_id,
          policy: { ...audioPolicy },
        };
      if (audioPolicy.recording || audioPolicy.closed)
        throw "Stop recording before playing audio.";
      if (
        intent.window_epoch !== 0 ||
        intent.request_sequence <= audioRequestSequence ||
        intent.interruption_epoch !== audioPolicy.interruption_epoch
      )
        throw "Audio playback was cancelled or replaced.";
      audioRequestSequence = intent.request_sequence;
      activeAudioRequest = intent.request_sequence;
      const id = ++audioSessionId;
      updateAudioPolicy({ active_session_id: id });
      return { session_id: id, policy: { ...audioPolicy } };
    };
    window.__voxJotSetRecording = (recording, interrupt = true) =>
      updateAudioPolicy({
        recording,
        interruption_epoch:
          audioPolicy.interruption_epoch + (recording ? 1 : 0),
        ...(recording && interrupt ? { active_session_id: null } : {}),
      });
    let finishAudioRead: (() => void) | null = null;
    const audioReadGate = activeScenario.delayedAudioRead
      ? new Promise<void>((done) => {
          finishAudioRead = done;
        })
      : Promise.resolve();
    window.__voxJotFinishAudioRead = () => finishAudioRead?.();
    let finishReaderRender: (() => void) | null = null;
    const readerRenderGate = activeScenario.delayedReaderRender
      ? new Promise<void>((done) => {
          finishReaderRender = done;
        })
      : Promise.resolve();
    window.__voxJotFinishReaderRender = () => finishReaderRender?.();
    let finishCoach: (() => void) | null = null;
    const coachGate = activeScenario.delayedCoach
      ? new Promise<void>((done) => {
          finishCoach = done;
        })
      : Promise.resolve();
    window.__voxJotFinishCoach = () => finishCoach?.();
    let coachFailures = activeScenario.coachFailures ?? 0;
    let coachSequence = 0;
    const coachViews = new Set<string>();
    // A decodable four-second PCM WAV. This is browser media evidence, not a
    // provider benchmark, native audio device or installed-app assertion.
    const wav = new ArrayBuffer(44 + 16000 * 4 * 2);
    const wavView = new DataView(wav);
    const ascii = (at: number, value: string) => {
      for (let i = 0; i < value.length; i++)
        wavView.setUint8(at + i, value.charCodeAt(i));
    };
    ascii(0, "RIFF");
    wavView.setUint32(4, wav.byteLength - 8, true);
    ascii(8, "WAVEfmt ");
    wavView.setUint32(16, 16, true);
    wavView.setUint16(20, 1, true);
    wavView.setUint16(22, 1, true);
    wavView.setUint32(24, 16000, true);
    wavView.setUint32(28, 32000, true);
    wavView.setUint16(32, 2, true);
    wavView.setUint16(34, 16, true);
    ascii(36, "data");
    wavView.setUint32(40, wav.byteLength - 44, true);
    for (let i = 0; i < 16000 * 4; i++)
      wavView.setInt16(
        44 + i * 2,
        Math.round(2000 * Math.sin((i * Math.PI * 440) / 8000)),
        true,
      );

    const state = {
      models: activeScenario.models,
      settings: activeScenario.settings,
      watchFolders: activeScenario.watchFolders ?? [],
      readerDocuments: activeScenario.readerDocuments ?? [],
      readerRemoveFailures: activeScenario.readerRemoveFailures ?? 0,
    };

    let sttCancelFailures = activeScenario.sttCancelFailures ?? 0;

    const getModelById = (modelId: string) =>
      state.models.find((model) => model.id === modelId);

    const externalStorageStatus = () => ({
      enabled: state.settings.external_model_storage_enabled ?? false,
      auto_detect: state.settings.external_model_storage_auto_detect ?? true,
      connected: !!state.settings.external_model_storage_path,
      configured_path: state.settings.external_model_storage_path ?? null,
      resolved_path: state.settings.external_model_storage_path ?? null,
      volume_name: state.settings.external_model_storage_path ? "Models" : null,
      model_count: state.settings.external_model_storage_path ? 3 : 0,
    });

    (
      window as Window & {
        __TAURI_EVENT_PLUGIN_INTERNALS__?: {
          unregisterListener: (event: string, eventId: number) => void;
        };
        __TAURI_INTERNALS__?: Record<string, unknown>;
        __TAURI_OS_PLUGIN_INTERNALS__?: Record<string, unknown>;
        __voxJotCommandCalls?: Array<{
          args: Record<string, unknown>;
          cmd: string;
        }>;
      }
    ).__voxJotCommandCalls = [];

    (
      window as Window & {
        __TAURI_EVENT_PLUGIN_INTERNALS__?: {
          unregisterListener: (event: string, eventId: number) => void;
        };
      }
    ).__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener: () => {},
    };

    (
      window as Window & {
        __TAURI_OS_PLUGIN_INTERNALS__?: Record<string, unknown>;
      }
    ).__TAURI_OS_PLUGIN_INTERNALS__ = {
      arch: activeScenario.platform === "macos" ? "aarch64" : "x86_64",
      eol: "\\n",
      exe_extension: activeScenario.platform === "windows" ? "exe" : "",
      family: activeScenario.platform === "windows" ? "windows" : "unix",
      os_type: activeScenario.platform,
      platform: activeScenario.platform,
      version: "15.0",
    };

    (window as Window & { isTauri?: boolean }).isTauri = true;
    (
      window as Window & {
        __TAURI_INTERNALS__?: Record<string, unknown>;
      }
    ).__TAURI_INTERNALS__ = {
      callbacks,
      convertFileSrc: (filePath: string) => filePath,
      invoke: async (cmd: string, args: Record<string, unknown> = {}) => {
        (
          window as Window & {
            __voxJotCommandCalls?: Array<{
              args: Record<string, unknown>;
              cmd: string;
            }>;
          }
        ).__voxJotCommandCalls?.push({ cmd, args });

        switch (cmd) {
          case "get_audio_policy":
            return {
              policy: { ...audioPolicy },
              window_epoch: 0,
              request_sequence: audioRequestSequence,
            };
          case "begin_audio_playback":
            return admitAudio(args.intent as WebPlaybackIntent);
          case "end_audio_playback": {
            const intent = args.intent as WebPlaybackIntent;
            audioRequestSequence = Math.max(
              audioRequestSequence,
              intent.request_sequence,
            );
            if (activeAudioRequest === intent.request_sequence)
              updateAudioPolicy({ active_session_id: null });
            return null;
          }
          case "get_audio_file_path":
            return `/recordings/${args.fileName}`;
          case "plugin:fs|read_file":
            await audioReadGate;
            return wav.slice(0);
          case "read_reader_document": {
            const text =
              "First paragraph has words to read aloud.\n\nSecond paragraph continues the document.\n\nThird paragraph finishes the document.";
            return {
              ...state.readerDocuments[0],
              kind: "text",
              pages: [],
              page_count: 0,
              text,
              sections: [{ index: 0, title: "Sample", text }],
            };
          }
          case "get_reader_audio_cache_status":
            return {
              total_count: 3,
              ready_count: 0,
              missing_count: 3,
              cache_bytes: 0,
            };
          case "synthesize_reader_audio_unit": {
            const session = admitAudio(args.intent as WebPlaybackIntent);
            await readerRenderGate;
            return {
              session: {
                session_id: session.session_id,
                policy: { ...audioPolicy },
              },
              render: {
                path: `/reader/${(args.unit as { id: string }).id}.wav`,
                duration_ms: 4000,
                words: (args.unit as { text: string }).text
                  .split(/\s+/)
                  .map((word, index, words) => ({
                    text: word,
                    start_ms: (index * 4000) / words.length,
                    end_ms: ((index + 1) * 4000) / words.length,
                  })),
                cache_hit: true,
                aligned: false,
              },
            };
          }
          case "get_app_shutdown_status":
            return window.__voxJotShutdownPhase;
          case "plugin:event|listen":
            eventListenerId += 1;
            listeners.set(eventListenerId, {
              event: args.event as string,
              handler: args.handler as number,
            });
            return eventListenerId;
          case "plugin:event|unlisten":
            listeners.delete(args.eventId as number);
            return null;
          case "plugin:app|version":
            return "1.0.0";
          case "plugin:updater|check":
            return null;
          case "plugin:os|locale":
            return "en-US";
          case "plugin:macos-permissions|check_accessibility_permission": {
            accessibilityChecks += 1;
            return accessibilityChecks > 2 &&
              activeScenario.postOnboardingPermissions?.accessibility !==
                undefined
              ? activeScenario.postOnboardingPermissions.accessibility
              : activeScenario.permissions.accessibility;
          }
          case "plugin:macos-permissions|check_input_monitoring_permission": {
            inputMonitoringChecks += 1;
            return inputMonitoringChecks > 2 &&
              activeScenario.postOnboardingPermissions?.inputMonitoring !==
                undefined
              ? activeScenario.postOnboardingPermissions.inputMonitoring
              : activeScenario.permissions.inputMonitoring;
          }
          case "plugin:macos-permissions|check_microphone_permission": {
            microphoneChecks += 1;
            return microphoneChecks > 2 &&
              activeScenario.postOnboardingPermissions?.microphone !== undefined
              ? activeScenario.postOnboardingPermissions.microphone
              : activeScenario.permissions.microphone;
          }
          case "plugin:macos-permissions|check_screen_recording_permission": {
            screenRecordingChecks += 1;
            return screenRecordingChecks > 2 &&
              activeScenario.postOnboardingPermissions?.screenRecording !==
                undefined
              ? activeScenario.postOnboardingPermissions.screenRecording
              : activeScenario.permissions.screenRecording;
          }
          case "plugin:macos-permissions|request_accessibility_permission":
          case "plugin:macos-permissions|request_input_monitoring_permission":
          case "plugin:macos-permissions|request_microphone_permission":
          case "plugin:macos-permissions|request_screen_recording_permission":
          case "show_main_window_command":
          case "show_detail_view":
          case "initialize_enigo":
          case "initialize_shortcuts":
          case "start_microphone_level_preview":
          case "stop_microphone_level_preview":
            return null;
          case "get_windows_microphone_permission_status":
            return {
              app_access: "allowed",
              desktop_app_access: "allowed",
              device_access: "allowed",
              overall_access: activeScenario.permissions.microphone
                ? "allowed"
                : "denied",
              supported: true,
            };
          case "get_default_settings":
          case "get_app_settings":
            return state.settings;
          case "get_pin_state":
            return {
              available: true,
              revision: 0,
              target: null,
              bound: false,
              error: null,
            };
          case "get_unsaved_pinned_deliveries":
            return [];
          case "get_unresolved_pinned_deliveries":
            return { status: "ok", data: [] };
          case "get_settings_snapshot":
            return {
              revision: settingsRevision,
              settings: structuredClone(state.settings),
            };
          case "update_setting": {
            const { key, value } = args.update as {
              key: string;
              value: unknown;
            };
            state.settings[key] = value;
            const snapshot = {
              revision: ++settingsRevision,
              settings: structuredClone(state.settings),
            };
            emit("settings-snapshot", snapshot);
            if (key.startsWith("external_model_storage_"))
              emit("external-model-storage-changed", externalStorageStatus());
            return snapshot;
          }
          case "get_external_model_storage_status":
            return externalStorageStatus();
          case "pick_external_model_storage_dir":
            state.settings.external_model_storage_path =
              "/Volumes/Models/VoxJot";
            state.settings.external_model_storage_enabled = true;
            emit("settings-snapshot", {
              revision: ++settingsRevision,
              settings: structuredClone(state.settings),
            });
            return externalStorageStatus();
          case "check_custom_sounds":
            return { start: false, stop: false };
          case "settings_coach_open": {
            const id = `coach-${++coachSequence}`;
            coachViews.add(id);
            return id;
          }
          case "settings_coach_close":
            coachViews.delete(args.sessionId as string);
            return undefined;
          case "settings_coach_ask":
            await coachGate;
            if (!coachViews.has(args.sessionId as string))
              throw "Settings Coach request was cancelled.";
            if (coachFailures-- > 0)
              throw "The provider is offline. Retry your question.";
            return {
              answer: "Change shortcuts in the Shortcuts panel.",
              actions: [{ label: "Open Dictation", section_id: "shortcuts" }],
            };
          case "get_runtime_memory_status":
            return {
              app_rss_mb: 128,
              sidecar_rss_mb: null,
              sidecar_running: false,
            };
          case "get_available_microphones":
            return [];
          case "get_available_output_devices":
            return [];
          case "is_laptop":
            return false;
          case "get_transcription_model_status":
            return (state.settings.selected_model as string) || null;
          case "get_model_platform_overview":
            return (
              activeScenario.modelOverview ?? {
                stt: { providers: [], models: [] },
                llm: { providers: [], models: [] },
                tts: { providers: [], models: [] },
                selection: {},
              }
            );
          case "get_refine_model_catalog":
            return {
              providers: ["vox_jot_local", "ollama"].map((id) => ({
                id,
                label: id === "ollama" ? "Ollama" : "Vox Jot Local",
                available: true,
                installed: true,
                running: true,
                local_only: true,
                detail: "Ready",
              })),
              models: activeScenario.refineModels ?? [],
            };
          case "get_active_refine_installs":
            return refinePending ? [refinePending] : [];
          case "install_refine_model": {
            const id = args.modelId as string;
            refinePending = id;
            emit("refine-download-progress", {
              model_id: id,
              stage: "preparing",
              admitted: true,
            });
            emit("refine-download-progress", {
              model_id: id,
              stage: activeScenario.refineStage ?? "downloading",
              downloaded: 50,
              total: 100,
              percentage: 50,
            });
            return await new Promise((resolve, reject) => {
              finishRefineInstall = (outcome = "success") => {
                finishRefineInstall = null;
                refinePending = null;
                let model = activeScenario.refineModels?.find(
                  (m) => m.runtime_model_id === id,
                );
                if (outcome !== "failed") {
                  if (!model) {
                    // Custom native imports return a discovered path identity,
                    // distinct from the installation request's logical ID.
                    const runtimeId =
                      "gguf:gguf/fixture-generation/My Model.gguf";
                    model = {
                      id: `vox-jot-local:${runtimeId}`,
                      title: "My Model",
                      description: "Custom verified GGUF",
                      source_kind: "vox_jot_local",
                      source_label: "Vox Jot local storage",
                      runtime_provider_id: "vox_jot_local",
                      runtime_model_id: runtimeId,
                      runtime_label: "Vox Jot Local",
                      installed: false,
                      active: false,
                      runnable: false,
                      downloadable: false,
                      requires_api_key: false,
                      source_repo_id: null,
                      source_file_name: "My Model.gguf",
                      source_url: null,
                      note: null,
                    };
                    (activeScenario.refineModels ??= []).push(model);
                  }
                  model.installed = true;
                  model.runnable = true;
                  model.active = outcome === "success";
                }
                if (outcome === "success") {
                  emit("refine-download-progress", {
                    model_id: id,
                    stage: "complete",
                  });
                  resolve(null);
                } else {
                  const error =
                    outcome === "failed"
                      ? "Artifact digest does not match the publisher manifest."
                      : "Download cancelled.";
                  emit("refine-download-progress", {
                    model_id: id,
                    stage: outcome === "failed" ? "failed" : "cancelled",
                    error,
                  });
                  reject(error);
                }
              };
            });
          }
          case "cancel_refine_model_install":
            if (args.modelId !== refinePending)
              throw "No matching Refine installation.";
            if (refineCancelFailures-- > 0)
              throw "Could not request cancellation.";
            emit("refine-download-progress", {
              model_id: refinePending,
              stage: "cancelling",
            });
            if (activeScenario.refineDelayedCancelError) {
              return await new Promise((_, reject) => {
                refineCancelErrors.push(() =>
                  reject("Late cancel request failed."),
                );
              });
            }
            return null;
          case "get_detail_target_section":
            return new URLSearchParams(window.location.search).get("section");
          case "plugin:dialog|open":
            return activeScenario.ocrPickerCancelled
              ? null
              : "/chosen/ocr-folder";
          case "set_model_hub_native_dialog_active":
            return null;
          case "get_ocr_model_catalog":
            return {
              install_root: "/tmp/vox-jot-test-ocr",
              models: structuredClone(activeScenario.ocrModels ?? []),
            };
          case "get_active_ocr_downloads":
            return ocrPending ? [ocrPending] : [];
          case "import_ocr_model_from_disk": {
            const model = activeScenario.ocrModels?.find(
              (m) => m.id === args.catalogId,
            );
            if (!model) throw "Unknown OCR model fixture.";
            if (model.installed && !args.replaceExisting)
              throw "This OCR model is already installed. Confirm replacement first.";
            ocrPending = model.id;
            ocrCancelled = false;
            emit("ocr-download-progress", {
              catalog_id: model.id,
              stage: "importing",
              percentage: 30,
              operation: "import",
            });
            return await new Promise((resolve, reject) => {
              finishOcrImport = (outcome) => {
                finishOcrImport = null;
                ocrPending = null;
                const committed =
                  outcome === "cancelled_after_commit" ||
                  (outcome === "success" && !ocrCancelled);
                if (committed) {
                  model.installed = true;
                  model.runnable = true;
                  model.storage_location = "local";
                }
                const error =
                  outcome === "failed"
                    ? "The imported model is missing weight shards."
                    : ocrCancelled || outcome === "cancelled_after_commit"
                      ? "Download cancelled."
                      : null;
                emit("ocr-download-progress", {
                  catalog_id: model.id,
                  stage: error
                    ? error === "Download cancelled."
                      ? "cancelled"
                      : "failed"
                    : "complete",
                  percentage: 100,
                  error,
                  operation: "import",
                });
                if (error) reject(error);
                else resolve(structuredClone(model));
              };
            });
          }
          case "set_ocr_model_selection": {
            state.settings.screen_context_ocr_neural_model_id =
              args.neuralModelId;
            for (const model of activeScenario.ocrModels ?? [])
              model.selected = model.id === args.neuralModelId;
            emit("settings-snapshot", {
              revision: ++settingsRevision,
              settings: structuredClone(state.settings),
            });
            return null;
          }
          case "prepare_ocr_runtime": {
            const model = activeScenario.ocrModels?.find(
              (m) => m.id === args.catalogId,
            );
            if (!model) throw "Unknown OCR model fixture.";
            ocrPending = model.id;
            ocrCancelled = false;
            emit("ocr-download-progress", {
              catalog_id: model.id,
              stage: "runtime-installing",
              percentage: 50,
            });
            return await new Promise((resolve, reject) => {
              finishOcrRuntime = () => {
                finishOcrRuntime = null;
                ocrPending = null;
                if (ocrCancelled) {
                  emit("ocr-download-progress", {
                    catalog_id: model.id,
                    stage: "failed",
                    percentage: 50,
                    error: "Download cancelled.",
                  });
                  reject("Download cancelled.");
                } else {
                  model.runnable = true;
                  emit("ocr-download-progress", {
                    catalog_id: model.id,
                    stage: "complete",
                    percentage: 100,
                  });
                  resolve(model);
                }
              };
            });
          }
          case "cancel_artifact_download":
            if (args.domain !== "ocr" || args.artifactId !== ocrPending)
              throw "No matching OCR preparation.";
            if (ocrCancelFailures-- > 0)
              throw "Could not request cancellation.";
            ocrCancelled = true;
            return null;
          case "get_creative_audio_model_catalog":
            return { install_root: "/tmp/vox-jot-test-audio", models: [] };
          case "get_screen_context_diagnostics":
            return {
              status: "disabled",
              has_screen_permission: true,
              cache_size: 0,
              latest_capture_at_ms: null,
              latest_context_age_ms: null,
              latest_display_id: null,
              latest_source: null,
              latest_preview_text: null,
              last_error: null,
            };
          case "get_frontmost_app_for_exclusion":
            return {
              bundle_id: "com.tinyspeck.slackmacgap",
              localized_name: "Slack",
            };
          case "get_frontmost_url_for_write_rules":
          case "test_resolve_write_rule":
            return null;
          case "get_app_dir_path":
            return "/tmp/vox-jot-app";
          case "get_log_dir_path":
            return "/tmp/vox-jot-logs";
          case "get_http_api_status":
            return {
              enabled: false,
              port: 8978,
              token: "",
              token_available: true,
            };
          case "list_story_audio":
          case "list_story_render_jobs":
            return [];
          case "denoise_runtime_status":
            return { installed: false };
          case "get_tts_voices_for_selection":
          case "get_available_tts_voices":
          case "refresh_tts_voices":
          case "get_available_tts_packs":
          case "list_tts_voice_profiles":
            return [];
          case "list_tts_voice_presets":
            return activeScenario.ttsPresets ?? [];
          case "preview_tts_voice_preset_draft":
            return null;
          case "get_available_models":
            return structuredClone(state.models);
          case "check_ollama_status":
            return { installed: false, running: false, models: [] };
          case "get_recommended_ollama_models":
            return [];
          case "get_current_model":
            return (state.settings.selected_model as string) || "";
          case "has_any_models_available":
            return activeScenario.hasAnyModels;
          case "set_active_model":
            state.settings.selected_model = args.modelId as string;
            return null;
          case "download_model": {
            const model = getModelById(args.modelId as string);
            if (activeScenario.sttStage && model) {
              model.is_downloading = true;
              emit("artifact-download-progress", {
                domain: "stt",
                artifact_id: model.id,
                phase: activeScenario.sttStage,
                file: null,
                file_index: null,
                file_count: null,
                downloaded_bytes: 75,
                total_bytes: 100,
                percentage: 75,
                error: null,
              });
              return new Promise((resolve, reject) => {
                window.__voxJotFinishSttInstall = (outcome) => {
                  model.is_downloading = false;
                  if (outcome === "success") model.is_downloaded = true;
                  const error =
                    outcome === "failed"
                      ? "Artifact digest does not match the publisher manifest."
                      : "Download cancelled.";
                  emit("artifact-download-progress", {
                    domain: "stt",
                    artifact_id: model.id,
                    phase: outcome === "success" ? "complete" : outcome,
                    downloaded_bytes: 100,
                    total_bytes: 100,
                    percentage: 100,
                    file: null,
                    file_index: null,
                    file_count: null,
                    error: outcome === "success" ? null : error,
                  });
                  if (outcome === "success") resolve(null);
                  else reject(error);
                };
              });
            }
            if (model) model.is_downloaded = true;
            return null;
          }
          case "cancel_download":
            if (sttCancelFailures-- > 0)
              return Promise.reject("Cancellation temporarily unavailable.");
            return null;
          case "check_apple_intelligence_available":
            return activeScenario.appleAvailable;
          case "preview_post_process_text":
            return {
              active_app_context: null,
              applied_tone_id: null,
              dictionary_hits: [],
              edits: {
                added_bullets: false,
                added_paragraphs: false,
                removed_false_starts: true,
                removed_fillers: true,
              },
              final_text: "Cleaned up sample text.",
              mode: state.settings.post_process_mode,
              normalized_text: args.text,
              raw_text: args.text,
            };
          case "debug_analyze_post_process_route":
            return {
              route: "command",
              word_count: String(args.text || "")
                .trim()
                .split(/\s+/).length,
              has_correction_cue: false,
              has_list_cue: true,
              has_paragraph_cue: false,
              has_transform_cue: true,
              has_technical_tokens: false,
              looks_incomplete: false,
              score: 3,
            };
          case "copy_text_output":
            if (activeScenario.copyFailure)
              return Promise.reject("Clipboard permission denied");
            return {
              outcome: "copied",
              copied: true,
              submitted: false,
              message: null,
            };
          case "get_history_entries":
            return activeScenario.historyEntries;
          case "get_latest_history_entry":
            return activeScenario.historyEntries[0] ?? null;
          case "get_dictation_stats":
            return {
              total_words: 0,
              today_words: 0,
              streak_days: 0,
              unique_app_count: 0,
              total_sessions: activeScenario.historyEntries.length,
              top_app_name: null,
              top_app_bundle_id: null,
            };
          case "list_watch_folders":
            return state.watchFolders;
          case "add_watch_folder": {
            const folder = {
              id: `watch-${state.watchFolders.length + 1}`,
              path: args.path,
              output_format: args.outputFormat,
              delete_after: args.deleteAfter,
              enabled: true,
            };
            state.watchFolders.push(folder);
            return folder;
          }
          case "remove_watch_folder":
            state.watchFolders = state.watchFolders.filter(
              (folder) => folder.id !== args.id,
            );
            return null;
          case "update_watch_folder_format":
            state.watchFolders = state.watchFolders.map((folder) =>
              folder.id === args.id
                ? { ...folder, output_format: args.outputFormat }
                : folder,
            );
            return null;
          case "list_reader_documents":
            return state.readerDocuments;
          case "remove_reader_document": {
            if (state.readerRemoveFailures > 0) {
              state.readerRemoveFailures -= 1;
              throw new Error("The document repository is temporarily locked.");
            }
            state.readerDocuments = state.readerDocuments.filter(
              (document) => document.id !== args.id,
            );
            return null;
          }
          case "get_file_icon":
            return null;
          case "get_speech_analysis_catalog":
            return {
              models: [
                {
                  id: "fireredasr2-aed-mlx",
                  label: "FireRedASR2 AED (MLX)",
                  provider: "FireRed",
                  repo_id: null,
                  source_kind: "runtime_managed",
                  source_url: null,
                  license_label: null,
                  gated: false,
                  downloadable: false,
                  installed: true,
                  local_path: null,
                  size_hint_label: null,
                  task: "asr",
                  engine: "mlx",
                  runtime: "mlx_native",
                  description: "Local file transcription model.",
                  readiness: "ready",
                  supported_languages: ["en"],
                  output_contract: ["text"],
                  capabilities: {
                    file_transcription: true,
                    live_dictation: false,
                    speaker_labels: false,
                    timestamps: false,
                    word_timestamps: false,
                    requires_hf_token: false,
                    requires_trust_remote_code: false,
                    requires_cloud_gpu_validation: false,
                    supports_onnx: false,
                    supports_coreml: false,
                    supports_mlx: true,
                  },
                },
              ],
              selection: {
                asr_model_id: "fireredasr2-aed-mlx",
                diarization_model_id: "",
              },
            };
          case "get_corrections":
            return activeScenario.corrections ?? [];
          case "list_write_rules":
            return state.settings.write_rules ?? [];
          case "list_installed_apps":
            return [
              { name: "Slack", bundle_id: "com.tinyspeck.slackmacgap" },
              { name: "Mail", bundle_id: "com.apple.mail" },
            ];
          case "get_history_entries_page": {
            const offset = Number(args.offset ?? 0);
            const limit = Number(args.limit ?? 50);
            const entries = activeScenario.historyEntries.slice(
              offset,
              offset + limit,
            );
            return {
              entries,
              has_more: offset + limit < activeScenario.historyEntries.length,
              total: activeScenario.historyEntries.length,
            };
          }
          case "toggle_history_entry_saved": {
            const entry = activeScenario.historyEntries.find(
              (item) => item.id === args.id,
            );
            if (entry) {
              entry.saved = !entry.saved;
            }
            return null;
          }
          case "delete_history_entry":
            activeScenario.historyEntries =
              activeScenario.historyEntries.filter(
                (item) => item.id !== args.id,
              );
            return null;
          case "get_audio_file_path":
            return `/tmp/${String(args.fileName || "audio.wav")}`;
          case "open_recordings_folder":
            return null;
          case "resolve_post_process_preview":
            return window.__voxJotPreviewResolution?.(args) ?? null;
          case "fetch_post_process_models":
            return [];
          default:
            throw new Error(`Unhandled Tauri command mock: ${cmd}`);
        }
      },
      metadata: {
        currentWebview: { label: "main" },
        currentWindow: { label: "main" },
      },
      transformCallback: (callback: (...args: unknown[]) => void) => {
        callbackId += 1;
        callbacks[callbackId] = callback;
        return callbackId;
      },
      unregisterCallback: (id: number) => {
        delete callbacks[id];
      },
    };
  }, scenario);

  await page.goto(entryPath);
};

test.describe("Vox Jot app", () => {
  test("shows native quit drain and retry status without stealing keyboard focus", async ({
    page,
  }) => {
    await bootApp(page);
    const settings = page.getByRole("button", {
      name: "Settings",
      exact: true,
    });
    await expect(settings).toBeVisible();
    await settings.focus();
    const status = page.getByTestId("app-shutdown-status");
    for (const phase of ["draining", "failed", "draining", "ready"] as const) {
      await page.evaluate((phase) => {
        const bridge = window;
        bridge.__voxJotShutdownPhase = phase;
        bridge.__voxJotEmit("app-shutdown-changed", null);
      }, phase);
      if (phase === "draining") {
        await expect(status).toBeVisible();
        await expect(status).toHaveText(
          "Finishing current work before quitting…",
        );
        await expect(status).toHaveAttribute("aria-live", "polite");
        await expect(status.getByRole("button")).toHaveCount(0);
      } else {
        await expect(status).toHaveCount(0);
      }
      await expect(settings).toBeFocused();
    }
  });

  test("reads an existing native quit drain during onboarding", async ({
    page,
  }) => {
    await bootApp(page, {
      shutdownPhase: "draining",
      hasAnyModels: false,
      models: [],
      settings: {
        selected_model: "",
        selected_stt_model_id: "",
        onboarding_completed: false,
      },
    });
    await expect(page.getByTestId("app-shutdown-status")).toBeVisible();
    await expect(
      page.getByRole("button", { name: /Set up dictation/i }),
    ).toBeVisible();
  });

  test("edits a required preview and sends exactly that text after approval", async ({
    page,
  }) => {
    await bootApp(page);
    const settings = page.getByRole("button", {
      name: "Settings",
      exact: true,
    });
    await expect(settings).toBeVisible();
    await settings.focus();
    await page.evaluate(() => {
      window.__voxJotEmit("post-process-preview-request", {
        request_id: "approved-preview",
        source_text: "spoken source",
        preview_text: "Polished candidate.",
        translated_text: null,
        destination_label: null,
        origin: "post_process",
      });
    });
    const dialog = page.getByRole("dialog", { name: "Review polished text" });
    await expect(dialog).toBeVisible();
    await dialog
      .getByRole("textbox", { name: "Text to paste" })
      .fill("My edited text.");
    await dialog
      .getByRole("button", { name: "Paste text", exact: true })
      .click();
    await expect(dialog).toHaveCount(0);
    await expect(settings).toBeFocused();
    expect(
      await page.evaluate(() =>
        window.__voxJotCommandCalls.filter(
          (call) => call.cmd === "resolve_post_process_preview",
        ),
      ),
    ).toEqual([
      {
        cmd: "resolve_post_process_preview",
        args: {
          requestId: "approved-preview",
          accepted: true,
          finalText: "My edited text.",
        },
      },
    ]);
  });

  test("native cancellation and a late approval keep the next preview editable and cancellable", async ({
    page,
  }) => {
    await bootApp(page);
    await expect(
      page.getByRole("button", { name: "Settings", exact: true }),
    ).toBeVisible();
    await page.evaluate(() => {
      const bridge = window;
      bridge.__voxJotPreviewResolution = ({ requestId }) =>
        requestId === "old-preview"
          ? new Promise<null>((resolve) => {
              bridge.__voxJotFinishPreview = () => resolve(null);
            })
          : Promise.resolve(null);
      bridge.__voxJotEmit("post-process-preview-request", {
        request_id: "old-preview",
        source_text: "old source",
        preview_text: "old text",
        translated_text: null,
        destination_label: null,
        origin: "post_process",
      });
    });
    const dialog = page.getByRole("dialog", { name: "Review polished text" });
    await dialog
      .getByRole("button", { name: "Paste text", exact: true })
      .click();
    await expect(
      dialog.getByRole("textbox", { name: "Text to paste" }),
    ).toBeDisabled();
    await page.evaluate(() => {
      window.__voxJotEmit("post-process-preview-closed", "old-preview");
    });
    await expect(dialog).toHaveCount(0);
    await page.evaluate(() => {
      window.__voxJotEmit("post-process-preview-request", {
        request_id: "new-preview",
        source_text: "new source",
        preview_text: "new text",
        translated_text: null,
        destination_label: null,
        origin: "post_process",
      });
    });
    await dialog
      .getByRole("textbox", { name: "Text to paste" })
      .fill("new edited text");
    await page.evaluate(() => {
      const bridge = window;
      bridge.__voxJotFinishPreview?.();
      bridge.__voxJotEmit("post-process-preview-closed", "old-preview");
    });
    await expect(
      dialog.getByRole("textbox", { name: "Text to paste" }),
    ).toHaveValue("new edited text");
    await expect(
      dialog.getByRole("textbox", { name: "Text to paste" }),
    ).toBeEnabled();
    await dialog.getByRole("textbox", { name: "Text to paste" }).focus();
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    expect(
      await page.evaluate(() => {
        const resolutions = window.__voxJotCommandCalls.filter(
          (call) => call.cmd === "resolve_post_process_preview",
        );
        return resolutions[resolutions.length - 1]?.args;
      }),
    ).toEqual({ requestId: "new-preview", accepted: false, finalText: null });
  });

  test("Settings Coach accepts Enter, shows progress, and opens the recommended real section", async ({
    page,
  }) => {
    await bootApp(page, { delayedCoach: true });
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    await page
      .getByRole("navigation", { name: "Section navigation" })
      .getByRole("button", { name: "App & Dictation", exact: true })
      .click();
    const input = page.getByRole("textbox", { name: "Ask Settings Coach" });
    await input.fill("Where can I change shortcuts?");
    await input.press("Enter");
    await expect(input).toBeDisabled();
    await expect(
      page.getByRole("button", { name: "Asking...", exact: true }),
    ).toBeDisabled();
    await page.evaluate(() => window.__voxJotFinishCoach());
    await expect(
      page
        .getByRole("status")
        .filter({ hasText: "Change shortcuts in the Shortcuts panel." }),
    ).toBeVisible();
    await expect(input).toHaveValue("");
    await page
      .getByRole("button", { name: "Open Dictation", exact: true })
      .click();
    await expect(page.getByText("Quick keys", { exact: true })).toBeVisible();
    await expect
      .poll(() =>
        page.evaluate(
          () =>
            window.__voxJotCommandCalls.filter(
              (c) => c.cmd === "settings_coach_close",
            ).length,
        ),
      )
      .toBe(1);
    expect(
      await page.evaluate(() =>
        window.__voxJotCommandCalls
          .filter((c) => c.cmd === "settings_coach_ask")
          .map((c) => c.args),
      ),
    ).toEqual([
      { sessionId: "coach-1", question: "Where can I change shortcuts?" },
    ]);
  });

  test("Settings Coach keeps failed questions for retry and closes its scoped request on navigation", async ({
    page,
  }) => {
    await bootApp(page, { coachFailures: 1 });
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    await page
      .getByRole("navigation", { name: "Section navigation" })
      .getByRole("button", { name: "App & Dictation", exact: true })
      .click();
    const input = page.getByRole("textbox", { name: "Ask Settings Coach" });
    await input.fill("Where are shortcuts?");
    await input.press("Enter");
    await expect(
      page.getByRole("alert").filter({ hasText: "The provider is offline." }),
    ).toBeVisible();
    await expect(input).toHaveValue("Where are shortcuts?");
    await page.getByRole("button", { name: "Ask", exact: true }).click();
    await expect(
      page.getByText("Change shortcuts in the Shortcuts panel.", {
        exact: true,
      }),
    ).toBeVisible();
    await expect(input).toHaveValue("");
    await expect(page.getByRole("alert")).toHaveCount(0);
    await page
      .getByRole("navigation", { name: "Section navigation" })
      .getByRole("button", { name: "Shortcuts", exact: true })
      .click();
    await expect
      .poll(() =>
        page.evaluate(() =>
          window.__voxJotCommandCalls
            .filter((c) => c.cmd === "settings_coach_close")
            .map((c) => c.args),
        ),
      )
      .toEqual([{ sessionId: "coach-1" }]);
  });

  test("Settings Coach cancels an in-flight answer when its view closes", async ({
    page,
  }) => {
    await bootApp(page, { delayedCoach: true });
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    const nav = page.getByRole("navigation", { name: "Section navigation" });
    await nav
      .getByRole("button", { name: "App & Dictation", exact: true })
      .click();
    const input = page.getByRole("textbox", { name: "Ask Settings Coach" });
    await input.fill("Pending question");
    await input.press("Enter");
    await expect(input).toBeDisabled();
    await nav.getByRole("button", { name: "Shortcuts", exact: true }).click();
    await expect
      .poll(() =>
        page.evaluate(() =>
          window.__voxJotCommandCalls.some(
            (c) => c.cmd === "settings_coach_close",
          ),
        ),
      )
      .toBe(true);
    await page.evaluate(() => window.__voxJotFinishCoach());
    await expect(page.getByText("Quick keys", { exact: true })).toBeVisible();
    await expect(page.getByRole("alert")).toHaveCount(0);
    await nav
      .getByRole("button", { name: "App & Dictation", exact: true })
      .click();
    await expect(
      page.getByRole("textbox", { name: "Ask Settings Coach" }),
    ).toBeEnabled();
    await expect(
      page.getByText("Change shortcuts in the Shortcuts panel.", {
        exact: true,
      }),
    ).toHaveCount(0);
  });

  test("enables external storage and opens the native folder-selection command", async ({
    page,
  }) => {
    await bootApp(page, {
      settings: {
        external_model_storage_enabled: false,
        external_model_storage_auto_detect: true,
        external_model_storage_path: null,
      },
    });
    await page.getByRole("button", { name: "Settings", exact: true }).click();
    await page
      .getByRole("navigation", { name: "Section navigation" })
      .getByRole("button", { name: "Privacy & Storage", exact: true })
      .click();
    const storage = page.getByRole("switch", {
      name: "Scan external storage for models",
      exact: true,
    });
    await expect(storage).toHaveAttribute("aria-checked", "false");
    await storage.focus();
    await storage.press("Space");
    await expect(storage).toHaveAttribute("aria-checked", "true");
    await expect(
      page.getByRole("switch", {
        name: "Auto-detect Vox Jot folders on connected drives",
        exact: true,
      }),
    ).toBeVisible();
    await page.getByRole("button", { name: "Browse…", exact: true }).click();
    await expect(
      page.getByText("Connected: Models (3 models detected)", { exact: true }),
    ).toBeVisible();
    await expect(
      page.getByText("/Volumes/Models/VoxJot", { exact: true }),
    ).toBeVisible();
    await page
      .getByRole("button", { name: "Use auto-detect", exact: true })
      .click();
    await expect(
      page.getByText("External storage disconnected", { exact: true }),
    ).toBeVisible();
    await expect(page.getByRole("alert")).toHaveCount(0);
  });

  test("renders every left sidebar section and the model hub launcher", async ({
    page,
  }) => {
    await bootApp(page, {
      settings: {
        debug_mode: true,
        experimental_enabled: true,
      },
    });

    const main = page.locator("main");
    const sidebar = page.getByRole("navigation", {
      name: "Section navigation",
    });
    const modelHubCommandCount = () =>
      page.evaluate(
        () =>
          (
            (
              window as Window & {
                __voxJotCommandCalls?: Array<{
                  args: Record<string, unknown>;
                  cmd: string;
                }>;
              }
            ).__voxJotCommandCalls ?? []
          ).filter(
            (call) =>
              call.cmd === "show_detail_view" &&
              call.args.section === "model-hub",
          ).length,
      );
    const sectionGroups = [
      {
        root: "Dictate",
        rootRole: "tab" as const,
        sections: [
          { label: "Home", evidence: "Words" },
          { label: "Dictionary", evidence: "No dictionary entries yet." },
          {
            label: "File Transcription",
            evidence: "Drop audio or video to transcribe",
          },
          { label: "Reader", evidence: "No documents yet." },
          {
            label: "Enhance Audio",
            evidence: "Drop audio or video to remove background noise",
          },
        ],
      },
      {
        root: "Refine",
        rootRole: "tab" as const,
        sections: [
          { label: "Dictation Modes", evidence: "New mode" },
          { label: "Phrase Keys", evidence: "No phrase keys yet." },
          { label: "Translation", evidence: "Target Language" },
        ],
      },
      {
        root: "Listen",
        rootRole: "tab" as const,
        sections: [
          { label: "Studio", evidence: "Save a voice before building a story" },
          { label: "Voice Design", evidence: "Open Voice Models" },
          { label: "Voice Cloning", evidence: "Choose a clone-capable model" },
          { label: "Voice Changer", evidence: "Choose WAV" },
          { label: "Generated Audio", evidence: "Generated Audio" },
        ],
      },
      {
        root: "Settings",
        rootRole: "button" as const,
        sections: [
          { label: "App & Dictation", evidence: "Settings Coach" },
          { label: "Shortcuts", evidence: "Quick keys" },
          { label: "Recording & Devices", evidence: "Microphone input" },
          { label: "Output & Paste", evidence: "Dictation readiness" },
          { label: "Corrections", evidence: "Apply dictionary" },
          { label: "Models & AI", evidence: "Provider routing" },
          { label: "Testing", evidence: "Live STT" },
          { label: "Screen Context", evidence: "Capture mode" },
          { label: "Privacy & Storage", evidence: "Assistive access" },
          { label: "Legal & Model Terms", evidence: "Use terms checklist" },
          { label: "Automation & Agents", evidence: "Local API" },
          { label: "Diagnostics", evidence: "Feature health" },
          { label: "About Vox Jot", evidence: "Vox Jot vs. cloud dictation" },
        ],
      },
    ];

    for (const group of sectionGroups) {
      await page
        .getByRole(group.rootRole, { name: group.root, exact: true })
        .click();

      for (const section of group.sections) {
        const navButton = sidebar.getByRole("button", {
          name: section.label,
          exact: true,
        });
        await expect(navButton).toBeVisible();
        await navButton.click();
        await expect(navButton).toHaveAttribute("aria-current", "page");
        await expect(main).not.toContainText("could not load");
        await expect(main).toContainText(section.evidence);

        if (section.label === "Voice Design") {
          const beforeVoiceModelsClick = await modelHubCommandCount();
          await main
            .getByRole("button", { name: "Open Voice Models", exact: true })
            .click();
          await expect
            .poll(modelHubCommandCount)
            .toBeGreaterThan(beforeVoiceModelsClick);
          await expect
            .poll(() =>
              page.evaluate(() =>
                window.localStorage.getItem("vox-jot-model-hub-tab"),
              ),
            )
            .toBe("tts");
        }
      }
    }

    await page.getByRole("tab", { name: "Dictate", exact: true }).click();
    const beforeFooterModelHubClick = await modelHubCommandCount();
    await page.getByRole("button", { name: "Model Hub", exact: true }).click();

    await expect
      .poll(modelHubCommandCount)
      .toBeGreaterThan(beforeFooterModelHubClick);
    await expect
      .poll(() =>
        page.evaluate(() =>
          window.localStorage.getItem("vox-jot-model-hub-tab"),
        ),
      )
      .toBe(null);
  });

  test("shows the lean onboarding steps and transitions into model setup", async ({
    page,
  }) => {
    await bootApp(page, {
      hasAnyModels: false,
      models: [availableModel],
      settings: {
        onboarding_completed: false,
      },
    });

    await expect(
      page.getByRole("heading", {
        name: /Talk once\. Text appears where your cursor is\./i,
      }),
    ).toBeVisible();
    await expect(
      page.locator(".ob-progress-step", { hasText: "Overview" }),
    ).toBeVisible();
    await expect(
      page.locator(".ob-progress-step", { hasText: "Permissions" }),
    ).toBeVisible();
    await expect(
      page.locator(".ob-progress-step", { hasText: "Model" }),
    ).toBeVisible();
    await expect(
      page.locator(".ob-progress-step", { hasText: "Refine" }),
    ).toBeVisible();
    await expect(
      page.locator(".ob-progress-step", { hasText: "First Dictation" }),
    ).toBeVisible();

    await page.getByRole("button", { name: /Set up dictation/i }).click();
    await page.getByRole("button", { name: /^Continue$/i }).click();
    await page.getByRole("button", { name: /Continue setup/i }).click();

    await expect(
      page.getByRole("heading", {
        name: /Pick the model that turns speech into text/i,
      }),
    ).toBeVisible();
  });

  test("reveals advanced model options on demand during onboarding", async ({
    page,
  }) => {
    await bootApp(page, {
      hasAnyModels: false,
      models: [availableModel, largeAvailableModel, moonshineAvailableModel],
      settings: {
        onboarding_completed: false,
      },
    });

    await page.getByRole("button", { name: /Set up dictation/i }).click();
    await page.getByRole("button", { name: /^Continue$/i }).click();
    await page.getByRole("button", { name: /Continue setup/i }).click();

    await expect(page.getByText("Parakeet V3")).toBeVisible();
    await expect(page.getByText("Large V3")).toHaveCount(0);
    await expect(page.getByText("Moonshine Base")).toHaveCount(0);

    await page
      .getByRole("button", { name: /Show more model options/i })
      .click();

    await expect(page.getByText("Large V3")).toBeVisible();
    await expect(page.getByText("Moonshine Base")).toBeVisible();
  });

  test("skips welcome for returning users who only need permissions", async ({
    page,
  }) => {
    await bootApp(page, {
      permissions: {
        accessibility: false,
        microphone: false,
      },
    });

    await expect(
      page.getByRole("heading", {
        name: /Microphone Access/i,
      }),
    ).toBeVisible();
    await expect(
      page.getByRole("heading", {
        name: /Talk once\. Text appears where your cursor is\./i,
      }),
    ).toHaveCount(0);
  });

  test("keeps permissions onboarding within viewport without page overflow", async ({
    page,
  }) => {
    await bootApp(page, {
      permissions: {
        accessibility: false,
        microphone: false,
      },
    });

    await expect(
      page.getByRole("heading", {
        name: /Microphone Access/i,
      }),
    ).toBeVisible();

    const viewportOk = await page.evaluate(() => {
      const root = document.querySelector(".ob-root") as HTMLElement | null;
      if (!root) return false;

      const html = document.documentElement;
      const body = document.body;

      const rootBottomWithinViewport =
        root.getBoundingClientRect().bottom <= window.innerHeight + 1;
      const pageDoesNotOverflow =
        html.scrollHeight <= html.clientHeight + 1 &&
        body.scrollHeight <= body.clientHeight + 1;

      return rootBottomWithinViewport && pageDoesNotOverflow;
    });

    expect(viewportOk).toBeTruthy();
  });

  test("shows macOS permission attention in the title bar instead of the view body", async ({
    page,
  }) => {
    await bootApp(page, {
      postOnboardingPermissions: {
        accessibility: false,
        inputMonitoring: false,
      },
    });

    const titleBarNotice = page.getByRole("button", {
      name: /macOS permissions need attention/i,
    });
    const permissionDialog = page.getByRole("dialog", {
      name: /macOS permissions need attention/i,
    });

    await expect(titleBarNotice).toBeVisible();
    await expect(
      page.getByText(
        /Grant the permissions below to enable dictation, shortcuts, and Screen Context/i,
      ),
    ).toHaveCount(0);

    await titleBarNotice.click();

    await expect(
      permissionDialog.getByText(
        /Grant the permissions below to enable dictation, shortcuts, and Screen Context/i,
      ),
    ).toBeVisible();
    await expect(
      permissionDialog.getByText(/Accessibility Access/i),
    ).toBeVisible();
    await expect(permissionDialog.getByText(/Input Monitoring/i)).toBeVisible();
  });

  test("keeps Post Process visible in the sidebar even when it is off", async ({
    page,
  }) => {
    await bootApp(page, {
      settings: {
        post_process_enabled: false,
      },
    });

    await page.getByRole("button", { name: "Settings", exact: true }).click();
    await expect(
      page.getByRole("button", { name: "Models & AI" }),
    ).toBeVisible();
    await page.getByRole("button", { name: "Models & AI" }).click();

    await expect(
      page.getByRole("heading", { name: /^Models & AI$/i }).first(),
    ).toBeVisible();
    await expect(
      page.getByText(
        /Post Process is off. You can still finish provider setup now/i,
      ),
    ).toBeVisible();
  });

  test("renders the Apple-specific post-process sections when Apple is selected", async ({
    page,
  }) => {
    await bootApp(page, {
      settings: {
        post_process_enabled: true,
        post_process_provider_id: "apple_intelligence",
      },
    });

    await page.getByRole("button", { name: "Settings", exact: true }).click();
    await page.getByRole("button", { name: "Models & AI" }).click();

    await expect(page.getByText("Apple Cleanup")).toBeVisible();
    await expect(page.getByText("Apple Personalization")).toHaveCount(0);
    await expect(page.getByText("Prompting")).toHaveCount(0);
  });

  test("shows styles as a dedicated section with starter presets and app mappings", async ({
    page,
  }) => {
    await bootApp(page, {
      settings: {
        app_aware_tone_enabled: true,
        post_process_enabled: true,
        post_process_provider_id: "openai",
        write_rules: [
          {
            id: "slack-casual",
            name: "Slack casual",
            enabled: true,
            priority: 10,
            matchers: {
              bundle_ids: ["com.tinyspeck.slackmacgap"],
              url_patterns: [],
            },
            overrides: {
              tone_id: "casual",
            },
          },
          {
            id: "mail-professional",
            name: "Mail professional",
            enabled: true,
            priority: 20,
            matchers: {
              bundle_ids: ["com.apple.mail"],
              url_patterns: [],
            },
            overrides: {
              tone_id: "professional",
            },
          },
        ],
        tone_definitions: [
          {
            id: "neutral",
            instruction:
              "Keep the tone neutral and close to the speaker's original wording.",
            label: "Neutral",
          },
          {
            id: "casual",
            instruction:
              "Use a casual, conversational tone suitable for quick chat messages while preserving meaning.",
            label: "Casual",
          },
          {
            id: "professional",
            instruction:
              "Use a polished, professional tone suitable for email or documents while preserving meaning.",
            label: "Professional",
          },
        ],
      },
    });

    await page.getByRole("tab", { name: "Refine" }).click();
    await expect(page.getByText("Dictation Modes").first()).toBeVisible();
    await page.getByText("Dictation Modes").first().click();

    await expect(page.getByRole("button", { name: "New mode" })).toBeVisible();
    await expect(
      page.getByRole("heading", { name: "Slack casual" }),
    ).toBeVisible();
    await expect(
      page.getByRole("heading", { name: "Mail professional" }),
    ).toBeVisible();
    await expect(
      page.getByText("Casual, conversational wording for quick chat messages."),
    ).toBeVisible();
    await expect(
      page.getByText("Polished professional wording for email and documents."),
    ).toBeVisible();
  });

  test("renders prompting for non-Apple providers", async ({ page }) => {
    await bootApp(page, {
      settings: {
        post_process_enabled: true,
        post_process_provider_id: "openai",
      },
    });

    await page.getByRole("button", { name: "Settings", exact: true }).click();
    await page.getByRole("button", { name: "Models & AI" }).click();

    await expect(page.getByText("Prompting")).toBeVisible();
    await expect(page.getByText("Apple Cleanup")).toHaveCount(0);
  });

  test("renders the testing comparison matrix", async ({ page }) => {
    await bootApp(page);

    await page.getByRole("button", { name: "Settings", exact: true }).click();
    await page.getByRole("button", { name: "Testing", exact: true }).click();

    await expect(page.getByRole("tab", { name: "Live STT" })).toHaveAttribute(
      "aria-selected",
      "true",
    );
    await expect(
      page.getByRole("button", { name: "Manage in Model Hub" }),
    ).toBeVisible();
    await expect(
      page.getByText(
        "Benchmark results are read-only. Install and select models in Model Hub.",
      ),
    ).toBeVisible();
    await page.getByRole("button", { name: "Manage in Model Hub" }).click();
    await expect
      .poll(() =>
        page.evaluate(() => localStorage.getItem("vox-jot-model-hub-tab")),
      )
      .toBe("stt");
    await expect(page.getByText("multi-domain real speech clips")).toHaveCount(
      0,
    );
    await page.getByRole("tab", { name: "Live STT" }).hover();
    await expect(
      page.getByText("multi-domain real speech clips"),
    ).toBeVisible();

    await expect(page.getByText("Match: higher is better.")).toHaveCount(0);
    await page.getByRole("button", { name: /Match/i }).first().hover();
    await expect(page.getByText("Match: higher is better.")).toBeVisible();

    await page.getByRole("tab", { name: "Screen OCR" }).click();
    await expect
      .poll(async () =>
        page
          .locator("[data-testing-table-viewport]")
          .first()
          .evaluate((node) => node.scrollWidth <= node.clientWidth + 1),
      )
      .toBeTruthy();

    await expect(page.getByRole("tab", { name: "File ASR" })).toBeVisible();
    await page.getByRole("tab", { name: "File ASR" }).click();

    await expect(page.getByRole("button", { name: "Cards" })).toHaveCount(0);
    await expect(page.locator("table")).toHaveCount(2);
    await expect(
      page.locator("[data-testing-model-icon]").first(),
    ).toBeVisible();
    await expect
      .poll(async () =>
        page
          .locator("[data-testing-table-viewport]")
          .first()
          .evaluate((node) => node.scrollWidth <= node.clientWidth + 1),
      )
      .toBeTruthy();
    await expect(
      page.getByRole("button", { name: /WER/i }).first(),
    ).toBeVisible();
    await expect(
      page.getByText("1.89× (RTF 0.53)", { exact: true }),
    ).toBeVisible();

    await page
      .getByRole("button", { name: /FireRedASR2 AED \(MLX\)/i })
      .click();
    await expect(
      page.getByText(/Best full five-format local File ASR suite result/i),
    ).toBeVisible();
  });

  test("frames the watched-folder empty state like Reader", async ({
    page,
  }) => {
    await bootApp(page, {
      watchFolders: [],
    });

    await page
      .getByRole("button", { name: "File Transcription", exact: true })
      .click();
    await page.getByRole("button", { name: "Folders", exact: true }).click();

    const panel = page.getByTestId("watch-folders-panel");
    const emptySurface = page.getByTestId("watch-folders-empty-surface");

    await expect(panel).toBeVisible();
    await expect(emptySurface).toBeVisible();
    await expect(panel.getByText("Ready")).toBeVisible();
    await expect(
      panel.getByText("No watched folders", { exact: true }),
    ).toBeVisible();
    await expect(panel.getByText("FireRedASR2 AED (MLX)")).toBeVisible();
    await expect(panel.getByText("No watched folders yet.")).toBeVisible();
    await expect(
      panel.getByText(
        "For example, watch an Interviews folder and save each new recording as text, SRT, or VTT.",
      ),
    ).toBeVisible();
    await expect(
      panel.getByRole("button", { name: "Add folder" }),
    ).toBeVisible();

    await expect(emptySurface).toHaveCSS("border-style", "dashed");
  });

  test("uses inline confirmation before removing a Reader document", async ({
    page,
  }) => {
    await bootApp(page, {
      readerDocuments: [storedReaderDocument],
    });

    await page.getByRole("button", { name: "Reader", exact: true }).click();

    await expect(
      page.getByRole("button", { name: /research\.pdf/ }),
    ).toBeVisible();
    expect(
      await page.evaluate(() =>
        window.__voxJotCommandCalls.filter(
          ({ cmd }) => cmd === "remove_reader_document",
        ),
      ),
    ).toEqual([]);
    const removeButton = page.getByRole("button", {
      name: "Remove document",
      exact: true,
    });
    await removeButton.click();

    await expect(
      page.getByRole("button", { name: /research\.pdf/ }),
    ).toBeVisible();
    await expect(
      page.getByRole("button", {
        name: "Confirm remove document",
        exact: true,
      }),
    ).toBeVisible();
    await page
      .getByRole("button", { name: "Cancel remove document", exact: true })
      .click();
    await expect(
      page.getByRole("button", { name: /research\.pdf/ }),
    ).toBeVisible();

    await removeButton.click();
    await page
      .getByRole("button", { name: "Confirm remove document", exact: true })
      .click();
    await expect(page.getByText("No documents yet.")).toBeVisible();
    expect(
      await page.evaluate(() =>
        window.__voxJotCommandCalls
          .filter(({ cmd }) => cmd === "remove_reader_document")
          .map(({ args }) => args.id),
      ),
    ).toEqual([storedReaderDocument.id]);
  });

  test("keeps a Reader document after failed native removal and permits keyboard retry", async ({
    page,
  }) => {
    await bootApp(page, {
      readerDocuments: [storedReaderDocument],
      readerRemoveFailures: 1,
    });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await expect(
      page.getByRole("button", { name: /research\.pdf/ }),
    ).toBeVisible();
    await page
      .getByRole("button", { name: "Remove document", exact: true })
      .click();
    const confirm = page.getByRole("button", {
      name: "Confirm remove document",
      exact: true,
    });
    await confirm.press("Enter");
    await expect(page.getByRole("alert")).toContainText(
      "The document repository is temporarily locked.",
    );
    await expect(
      page.getByRole("button", { name: /research\.pdf/ }),
    ).toBeVisible();
    await expect(confirm).toBeVisible();
    await expect(
      page.getByRole("button", { name: "Cancel remove document", exact: true }),
    ).toBeVisible();
    await confirm.press("Enter");
    await expect(page.getByText("No documents yet.")).toBeVisible();
    await expect(page.getByRole("alert")).toHaveCount(0);
    expect(
      await page.evaluate(() =>
        window.__voxJotCommandCalls
          .filter(({ cmd }) => cmd === "remove_reader_document")
          .map(({ args }) => args.id),
      ),
    ).toEqual([storedReaderDocument.id, storedReaderDocument.id]);
  });

  test("converges an obsolete Reader browser cache to an empty native repository", async ({
    page,
  }) => {
    await page.addInitScript(() => {
      window.localStorage.setItem(
        "voxjot:reader-document-library:v2",
        JSON.stringify([
          {
            id: "old-reader-document",
            path: "/old.pdf",
            name: "old.pdf",
            kind: "pdf",
            sizeBytes: 1,
            sourceModifiedMs: null,
            wordCount: 1,
            pageCount: 1,
            sectionCount: 1,
            extractionEngine: "old-cache",
            openedAt: 1,
          },
        ]),
      );
    });
    await bootApp(page);
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await expect(page.getByText("No documents yet.")).toBeVisible();
    await expect(page.getByRole("button", { name: /old\.pdf/ })).toHaveCount(0);
    await expect
      .poll(() =>
        page.evaluate(() =>
          JSON.parse(
            window.localStorage.getItem("voxjot:reader-document-library:v2") ??
              "null",
          ),
        ),
      )
      .toEqual([]);
  });

  test("uses inline confirmation before removing a watched folder from the trash icon", async ({
    page,
  }) => {
    await bootApp(page, {
      watchFolders: [
        {
          id: "watch-interviews",
          path: "/Users/test/Interviews",
          output_format: "text",
          delete_after: false,
          enabled: true,
        },
      ],
    });

    await page
      .getByRole("button", { name: "File Transcription", exact: true })
      .click();
    await page.getByRole("button", { name: "Folders", exact: true }).click();

    const folderRow = page.locator("li", { hasText: "Interviews" });
    await expect(folderRow).toBeVisible();
    await folderRow.hover();

    const removeButton = folderRow.getByRole("button", {
      name: "Remove folder",
      exact: true,
    });
    await expect(removeButton).toBeVisible();

    await removeButton.click();
    await expect(folderRow).toBeVisible();
    await expect(
      folderRow.getByRole("button", {
        name: "Confirm remove folder",
        exact: true,
      }),
    ).toBeVisible();
    await expect(
      folderRow.getByRole("button", {
        name: "Cancel remove folder",
        exact: true,
      }),
    ).toBeVisible();
    await expect
      .poll(() =>
        page.evaluate(
          () =>
            (
              (
                window as Window & {
                  __voxJotCommandCalls?: Array<{ cmd: string }>;
                }
              ).__voxJotCommandCalls ?? []
            ).filter((call) => call.cmd === "remove_watch_folder").length,
        ),
      )
      .toBe(0);

    await folderRow
      .getByRole("button", {
        name: "Cancel remove folder",
        exact: true,
      })
      .click();
    await expect(
      folderRow.getByRole("button", {
        name: "Confirm remove folder",
        exact: true,
      }),
    ).toHaveCount(0);
    await expect(folderRow).toBeVisible();
    await expect
      .poll(() =>
        page.evaluate(
          () =>
            (
              (
                window as Window & {
                  __voxJotCommandCalls?: Array<{ cmd: string }>;
                }
              ).__voxJotCommandCalls ?? []
            ).filter((call) => call.cmd === "remove_watch_folder").length,
        ),
      )
      .toBe(0);

    await folderRow.hover();
    await folderRow
      .getByRole("button", {
        name: "Remove folder",
        exact: true,
      })
      .click();
    await folderRow
      .getByRole("button", {
        name: "Confirm remove folder",
        exact: true,
      })
      .click();

    await expect
      .poll(() =>
        page.evaluate(
          () =>
            (
              (
                window as Window & {
                  __voxJotCommandCalls?: Array<{ cmd: string }>;
                }
              ).__voxJotCommandCalls ?? []
            ).filter((call) => call.cmd === "remove_watch_folder").length,
        ),
      )
      .toBe(1);
    await expect(folderRow).toHaveCount(0);
  });

  test("keeps the learned corrections manager out of settings", async ({
    page,
  }) => {
    await bootApp(page, {
      corrections: [dictionaryCorrection],
    });

    await page.getByRole("button", { name: "Settings", exact: true }).click();
    await page.getByRole("button", { name: "Corrections" }).click();

    await expect(
      page.getByRole("heading", { name: /^Learned Corrections$/i }),
    ).toHaveCount(0);
    await expect(page.getByPlaceholder("Search dictionary")).toHaveCount(0);
    await expect(
      page.getByText("Apply dictionary & learned corrections"),
    ).toBeVisible();

    await page.getByRole("button", { name: /Open dictionary/i }).click();

    await page
      .getByRole("button", { name: "Search dictionary", exact: true })
      .click();
    await expect(page.getByPlaceholder("Search dictionary")).toBeVisible();
    await expect(page.getByRole("textbox", { name: "Corrected" })).toHaveValue(
      "Vox Jot",
    );
  });

  test("shows unified history preferring post-processed text", async ({
    page,
  }) => {
    await bootApp(page, {
      historyEntries: [
        makeHistoryEntry({
          id: 1,
          timestamp: 1_774_000_000,
          title: "Groceries",
          transcription_text: "buy bread and apples",
          file_name: "entry-1.wav",
        }),
        makeHistoryEntry({
          id: 2,
          timestamp: 1_774_000_300,
          title: "Team update",
          transcription_text: "draft status update",
          post_processed_text: "Draft a clear status update for the team",
          post_process_prompt: "Improve structure",
          file_name: "entry-2.wav",
          saved: true,
        }),
      ],
    });

    await expect(page.getByTestId("history-entries")).toBeVisible();
    await expect(page.getByText("buy bread and apples")).toBeVisible();
    await expect(
      page.getByText("Draft a clear status update for the team"),
    ).toBeVisible();
  });

  for (const copyFailure of [false, true]) {
    test(`uses the native copy owner and reports ${copyFailure ? "failure" : "success"} honestly`, async ({
      page,
    }) => {
      await bootApp(page, {
        copyFailure,
        historyEntries: [
          makeHistoryEntry({
            id: 7,
            timestamp: 1_774_000_000,
            title: "Output test",
            transcription_text: "Keep this text",
            file_name: "output.wav",
            output_report: {
              outcome: "uncertain",
              copied: false,
              submitted: false,
              message: "Check the destination.",
            },
          }),
        ],
      });
      await expect(
        page.getByText("Check the destination before inserting again"),
      ).toBeVisible();
      const button = page.getByRole("button", {
        name: "Copy transcription to clipboard",
        exact: true,
      });
      await button.click();
      await expect
        .poll(() =>
          page.evaluate(
            () =>
              window.__voxJotCommandCalls.filter(
                (call) => call.cmd === "copy_text_output",
              ).length,
          ),
        )
        .toBe(1);
      if (copyFailure) {
        await expect(
          page.getByText("Could not copy the text. Please try again."),
        ).toBeVisible();
        await expect(button.locator("svg.lucide-check")).toHaveCount(0);
      } else {
        await expect(button.locator("svg.lucide-check")).toHaveCount(1);
      }
    });
  }

  test("keeps debug section visible and route debugger interactive", async ({
    page,
  }) => {
    await bootApp(page, {
      settings: {
        debug_mode: true,
      },
    });

    await page.getByRole("button", { name: "Settings", exact: true }).click();
    await expect(
      page.getByRole("button", { name: "Diagnostics" }),
    ).toBeVisible();
    await page.getByRole("button", { name: "Diagnostics" }).click();

    await page
      .getByPlaceholder(
        "Paste some dictated text to inspect the cleanup route.",
      )
      .fill("rewrite this as bullet points one ship two test");
    await page.getByRole("button", { name: "Analyze Route" }).click();
    await expect(page.getByText(/"route": "command"/)).toBeVisible();
  });

  test("shows the Apple unavailable state when the selected provider cannot run", async ({
    page,
  }) => {
    await bootApp(page, {
      appleAvailable: false,
      settings: {
        post_process_enabled: true,
        post_process_provider_id: "apple_intelligence",
      },
    });

    await page.getByRole("button", { name: "Settings", exact: true }).click();
    await page.getByRole("button", { name: "Models & AI" }).click();

    await expect(
      page.getByText(/Apple Intelligence is blocked on this device/i).first(),
    ).toBeVisible();
  });
});

test.describe("shared playback policy with real browser WAV decoding and mocked native admission", () => {
  for (const [surface, entryPath] of [
    ["main", "/"],
    ["detail", "/src/detail/index.html?section=history"],
  ]) {
    test(`${surface} keyboard history playback pauses on recording, resumes explicitly and remains decodable`, async ({
      page,
    }) => {
      await bootApp(
        page,
        {
          historyEntries: [
            makeHistoryEntry({
              transcription_text: "Audio policy example",
              duration_ms: 4000,
            }),
          ],
        },
        entryPath,
      );
      const history = page.getByTestId("history-entries");
      const play = history.getByRole("button", { name: "Play", exact: true });
      await play.focus();
      await page.keyboard.press("Enter");
      const audio = history.locator("audio");
      await expect
        .poll(() => audio.evaluate((a: HTMLAudioElement) => a.currentTime))
        .toBeGreaterThan(0.05);
      expect(
        await audio.evaluate((a: HTMLAudioElement) => ({
          duration: a.duration,
          error: a.error?.code ?? null,
        })),
      ).toEqual({ duration: 4, error: null });
      await page.evaluate(() => window.__voxJotSetRecording(true));
      await expect
        .poll(() => audio.evaluate((a: HTMLAudioElement) => a.paused))
        .toBe(true);
      const pausedAt = await audio.evaluate(
        (a: HTMLAudioElement) => a.currentTime,
      );
      await page.evaluate(() => window.__voxJotSetRecording(false));
      expect(await audio.evaluate((a: HTMLAudioElement) => a.paused)).toBe(
        true,
      );
      expect(
        await page.evaluate(
          () =>
            window.__voxJotCommandCalls.filter(
              (call) => call.cmd === "begin_audio_playback",
            ).length,
        ),
      ).toBe(1);
      await play.focus();
      await page.keyboard.press("Enter");
      await expect
        .poll(() => audio.evaluate((a: HTMLAudioElement) => a.currentTime))
        .toBeGreaterThan(pausedAt);
      expect(
        await page.evaluate(
          () =>
            window.__voxJotCommandCalls.filter(
              (call) => call.cmd === "begin_audio_playback",
            ).length,
        ),
      ).toBe(2);
    });
  }

  test("a late history file load cannot play after recording and blocked play shows an inline retryable error", async ({
    page,
  }) => {
    await bootApp(page, {
      delayedAudioRead: true,
      historyEntries: [
        makeHistoryEntry({
          transcription_text: "Delayed audio",
          duration_ms: 4000,
        }),
      ],
    });
    const history = page.getByTestId("history-entries");
    await history.getByRole("button", { name: "Play", exact: true }).click();
    await expect
      .poll(() =>
        page.evaluate(
          () =>
            window.__voxJotCommandCalls.filter(
              (call) => call.cmd === "plugin:fs|read_file",
            ).length,
        ),
      )
      .toBe(1);
    await page.evaluate(() => {
      window.__voxJotSetRecording(true);
      window.__voxJotFinishAudioRead();
    });
    await expect(
      history.getByRole("button", { name: "Play", exact: true }),
    ).toBeEnabled();
    expect(await history.locator("audio").getAttribute("src")).toBeNull();
    await history.getByRole("button", { name: "Play", exact: true }).click();
    await expect(history.getByRole("alert")).toContainText(
      "Stop recording before playing audio",
    );
    await page.evaluate(() => window.__voxJotSetRecording(false));
    await history.getByRole("button", { name: "Play", exact: true }).click();
    await expect
      .poll(() =>
        history
          .locator("audio")
          .evaluate((a: HTMLAudioElement) => a.currentTime),
      )
      .toBeGreaterThan(0.05);
    await expect(history.getByRole("alert")).toHaveCount(0);
  });

  test("normal Reader playback and prefetch share one session and resume only after an explicit action", async ({
    page,
  }) => {
    await bootApp(page, { readerDocuments: [storedReaderDocument] });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await page.getByRole("button", { name: /research\.pdf/ }).click();
    const bar = page.locator(".reader-docked-player");
    await bar.getByRole("button", { name: "Play", exact: true }).click();
    await expect
      .poll(() =>
        page.evaluate(() => window.__voxJotAudioElements[0]?.currentTime ?? 0),
      )
      .toBeGreaterThan(0.05);
    expect(
      await page.evaluate(() => window.__voxJotAudioElements[0].duration),
    ).toBe(4);
    const renders = await page.evaluate(() =>
      window.__voxJotCommandCalls.filter(
        (call) => call.cmd === "synthesize_reader_audio_unit",
      ),
    );
    expect(renders).toHaveLength(3);
    expect(renders.map((call) => call.args.intent)).toEqual(
      Array(3).fill({
        window_epoch: 0,
        request_sequence: 1,
        interruption_epoch: 0,
      }),
    );
    expect(
      await page.evaluate(
        () =>
          window.__voxJotCommandCalls.filter(
            (call) => call.cmd === "begin_audio_playback",
          ).length,
      ),
    ).toBe(0);
    await page.evaluate(() => window.__voxJotSetRecording(true));
    await expect(
      bar.getByRole("button", { name: "Resume", exact: true }),
    ).toBeVisible();
    const pausedAt = await page.evaluate(
      () => window.__voxJotAudioElements[0].currentTime,
    );
    await page.evaluate(() => window.__voxJotSetRecording(false));
    expect(
      await page.evaluate(() => window.__voxJotAudioElements[0].paused),
    ).toBe(true);
    await bar.getByRole("button", { name: "Resume", exact: true }).focus();
    await page.keyboard.press("Enter");
    await expect
      .poll(() =>
        page.evaluate(() => window.__voxJotAudioElements[0].currentTime),
      )
      .toBeGreaterThan(pausedAt);
    expect(
      await page.evaluate(
        () =>
          window.__voxJotCommandCalls.filter(
            (call) => call.cmd === "begin_audio_playback",
          ).length,
      ),
    ).toBe(1);
    // Completed blobs remain available across pause/resume; no new synthesis.
    expect(
      await page.evaluate(
        () =>
          window.__voxJotCommandCalls.filter(
            (call) => call.cmd === "synthesize_reader_audio_unit",
          ).length,
      ),
    ).toBe(3);
  });

  test("Reader recording cancellation fences late current and prefetched native results", async ({
    page,
  }) => {
    await bootApp(page, {
      readerDocuments: [storedReaderDocument],
      delayedReaderRender: true,
    });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await page.getByRole("button", { name: /research\.pdf/ }).click();
    const bar = page.locator(".reader-docked-player");
    await bar.getByRole("button", { name: "Play", exact: true }).click();
    await expect
      .poll(() =>
        page.evaluate(
          () =>
            window.__voxJotCommandCalls.filter(
              (call) => call.cmd === "synthesize_reader_audio_unit",
            ).length,
        ),
      )
      .toBe(3);
    await page.evaluate(() => {
      window.__voxJotSetRecording(true);
      window.__voxJotFinishReaderRender();
    });
    await expect(
      bar.getByRole("button", { name: "Resume", exact: true }),
    ).toBeVisible();
    expect(
      await page.evaluate(() => ({
        src: window.__voxJotAudioElements[0].getAttribute("src"),
        paused: window.__voxJotAudioElements[0].paused,
      })),
    ).toEqual({ src: null, paused: true });
    await page.evaluate(() => window.__voxJotSetRecording(false));
    await bar.getByRole("button", { name: "Resume", exact: true }).click();
    await expect
      .poll(() =>
        page.evaluate(() => window.__voxJotAudioElements[0].currentTime),
      )
      .toBeGreaterThan(0.05);
    expect(
      await page.evaluate(
        () =>
          window.__voxJotCommandCalls.filter(
            (call) => call.cmd === "synthesize_reader_audio_unit",
          ).length,
      ),
    ).toBe(6);
  });
});

test("noninterrupting recording preserves current history audio when a replacement is rejected", async ({
  page,
}) => {
  await bootApp(page, {
    historyEntries: [
      makeHistoryEntry({
        id: 1,
        transcription_text: "First audio",
        duration_ms: 4000,
      }),
      makeHistoryEntry({
        id: 2,
        file_name: "second.wav",
        transcription_text: "Second audio",
        duration_ms: 4000,
      }),
    ],
  });
  const history = page.getByTestId("history-entries");
  await history
    .getByRole("button", { name: "Play", exact: true })
    .first()
    .click();
  const first = history.locator("audio").first();
  await expect
    .poll(() => first.evaluate((a: HTMLAudioElement) => a.currentTime))
    .toBeGreaterThan(0.05);
  await page.evaluate(() => window.__voxJotSetRecording(true, false));
  await history.getByRole("button", { name: "Play", exact: true }).click();
  await expect(history.getByRole("alert")).toContainText("Stop recording");
  expect(await first.evaluate((a: HTMLAudioElement) => a.paused)).toBe(false);
  expect(
    await page.evaluate(
      () =>
        window.__voxJotCommandCalls.filter(
          (call) => call.cmd === "begin_audio_playback",
        ).length,
    ),
  ).toBe(1);
  await page.evaluate(() => window.__voxJotSetRecording(false));
  await history.getByRole("button", { name: "Play", exact: true }).click();
  await expect
    .poll(() =>
      history
        .locator("audio")
        .nth(1)
        .evaluate((a: HTMLAudioElement) => a.currentTime),
    )
    .toBeGreaterThan(0.05);
  expect(await first.evaluate((a: HTMLAudioElement) => a.paused)).toBe(true);
});

test("the transcript dock plays a decodable recording without a source reload and preserves position on interruption", async ({
  page,
}) => {
  await bootApp(page, {
    historyEntries: [
      makeHistoryEntry({
        transcription_text: "Docked playback sample",
        duration_ms: 4000,
      }),
    ],
  });
  await page
    .getByTestId("history-entries")
    .getByText("Docked playback sample")
    .click();
  const dock = page.locator(".history-transcript-docked-player");
  await expect(dock).toBeVisible();
  await dock.getByRole("button", { name: "Play", exact: true }).click();
  const audio = dock.locator("audio");
  await expect
    .poll(() => audio.evaluate((a: HTMLAudioElement) => a.currentTime))
    .toBeGreaterThan(0.05);
  expect(await audio.evaluate((a: HTMLAudioElement) => a.duration)).toBe(4);
  await page.evaluate(() => window.__voxJotSetRecording(true));
  await expect
    .poll(() => audio.evaluate((a: HTMLAudioElement) => a.paused))
    .toBe(true);
  const position = await audio.evaluate((a: HTMLAudioElement) => a.currentTime);
  await page.evaluate(() => window.__voxJotSetRecording(false));
  await dock.getByRole("button", { name: "Play", exact: true }).click();
  await expect
    .poll(() => audio.evaluate((a: HTMLAudioElement) => a.currentTime))
    .toBeGreaterThan(position);
});

const ocrRuntimeFixture: OcrModelDescriptor = {
  id: "qwen2.5-vl-3b",
  title: "Qwen2.5 VL 3B",
  vendor: "Qwen",
  description: "OCR model",
  source_kind: "hugging_face",
  backend: "transformers_vl",
  size_hint_label: "6 GB",
  languages_label: "Multilingual",
  installed: true,
  storage_location: "local",
  install_path: "/managed/ocr/qwen",
  selected: false,
  runnable: false,
  hf_repo_id: "Qwen/Qwen2.5-VL-3B-Instruct",
  license_label: "Qwen Research License",
  upstream_url: "https://huggingface.co/Qwen/Qwen2.5-VL-3B-Instruct",
  hf_repo_url: "https://huggingface.co/Qwen/Qwen2.5-VL-3B-Instruct",
};

async function openOcrRuntimeSetup(page: Page, cancelFailures = 0) {
  await bootApp(page, {
    ocrModels: [ocrRuntimeFixture],
    ocrCancelFailures: cancelFailures,
  });
  await page.getByRole("button", { name: "Model Hub", exact: true }).click();
  // The launcher opens the normal separate native detail webview. Load that
  // same entrypoint here; this harness mocks native window creation.
  await page.goto("/src/detail/index.html?section=model-hub");
  await page.getByRole("tab", { name: "Screen OCR", exact: true }).click();
  await page
    .getByRole("button", {
      name: "Set up OCR runtime for Qwen2.5 VL 3B",
      exact: true,
    })
    .click();
  await expect(
    page.getByRole("progressbar", { name: "Installing OCR runtime..." }),
  ).toBeVisible();
}

test("OCR runtime setup supports keyboard cancellation and waits for actual native drain before retry", async ({
  page,
}) => {
  await openOcrRuntimeSetup(page);
  const cancel = page.getByRole("button", {
    name: "Cancel download",
    exact: true,
  });
  await cancel.focus();
  await expect(cancel).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(
    page.getByText("Cancel download?", { exact: true }),
  ).toBeVisible();
  await page
    .getByRole("button", { name: "Cancel download", exact: true })
    .click();
  await expect(
    page.getByText("Cancelling download...", { exact: true }),
  ).toBeVisible();
  await expect(
    page.getByRole("button", { name: "Cancel download", exact: true }),
  ).toBeDisabled();
  await page.waitForTimeout(100);
  await expect(
    page.getByText("Cancelling download...", { exact: true }),
  ).toBeVisible();
  await page.evaluate(() => window.__voxJotFinishOcrRuntime());
  await expect(
    page.getByText("Download cancelled", { exact: true }),
  ).toBeVisible();
  await page.getByRole("button", { name: "Resume", exact: true }).click();
  await expect(
    page.getByRole("progressbar", { name: "Installing OCR runtime..." }),
  ).toBeVisible();
  await page.evaluate(() => window.__voxJotFinishOcrRuntime());
  await expect(page.getByRole("progressbar")).toHaveCount(0);
  await expect(page.getByText("Runtime needed", { exact: true })).toHaveCount(
    0,
  );
});

test("failed OCR runtime cancel remains retryable while the native installation continues", async ({
  page,
}) => {
  await openOcrRuntimeSetup(page, 1);
  await page
    .getByRole("button", { name: "Cancel download", exact: true })
    .click();
  await page
    .getByRole("button", { name: "Cancel download", exact: true })
    .click();
  await expect(
    page.getByText("Could not request cancellation.", { exact: true }),
  ).toBeVisible();
  await expect(
    page.getByRole("button", { name: "Cancel download", exact: true }),
  ).toBeEnabled();
  await expect(
    page.getByRole("progressbar", { name: "Installing OCR runtime..." }),
  ).toBeVisible();
  await page.evaluate(() => window.__voxJotFinishOcrRuntime());
  await expect(page.getByRole("progressbar")).toHaveCount(0);
});

const refineFixture: RefineModelDescriptor = {
  id: "fixture-refine",
  title: "Tiny Refine",
  description: "Verified GGUF fixture",
  source_kind: "hugging_face",
  source_label: "Hugging Face",
  runtime_provider_id: "vox_jot_local",
  runtime_model_id: "fixture-refine",
  runtime_label: "Vox Jot Local",
  installed: false,
  active: false,
  runnable: false,
  downloadable: true,
  requires_api_key: false,
  source_repo_id: "owner/model",
  source_file_name: "nested/My Model.gguf",
  source_url: null,
  note: null,
};

async function openRefineInstallation(
  page: Page,
  overrides: ScenarioOverrides = {},
) {
  await bootApp(page, { refineModels: [refineFixture], ...overrides });
  // Normal Refine detail entrypoint. Native window creation is mocked.
  await page.goto("/src/detail/index.html?section=llm-models");
  await expect(
    page.getByRole("region", { name: "Custom Import", exact: true }),
  ).toBeVisible();
}

test("Refine runtime cancellation keeps keyboard access and reconciles a model committed before cancellation", async ({
  page,
}) => {
  await openRefineInstallation(page, { refineStage: "installing_runtime" });
  await page
    .getByRole("button", { name: "Download & Use", exact: true })
    .focus();
  await page.keyboard.press("Enter");
  const cancel = page.getByRole("button", {
    name: "Cancel Tiny Refine download",
    exact: true,
  });
  await expect(cancel).toBeVisible();
  await cancel.focus();
  await page.keyboard.press("Enter");
  await page
    .getByRole("button", { name: "Cancel download", exact: true })
    .click();
  await expect(
    page.getByRole("progressbar", { name: "Cancelling download..." }),
  ).toBeVisible();
  expect(
    await page.evaluate(
      () =>
        window.__voxJotCommandCalls.find(
          (c) => c.cmd === "install_refine_model",
        )?.args,
    ),
  ).toMatchObject({
    sourceRepoId: "owner/model",
    sourceFileName: "nested/My Model.gguf",
  });
  await page.evaluate(() =>
    window.__voxJotFinishRefineInstall("cancelled_after_commit"),
  );
  await expect(page.getByRole("progressbar")).toHaveCount(0);
  await expect(page.getByText("Tiny Refine", { exact: true })).toBeVisible();
  await expect(
    page.getByRole("button", { name: "Download & Use", exact: true }),
  ).toHaveCount(0);
  expect(
    await page.evaluate(
      () =>
        window.__voxJotCommandCalls.filter(
          (c) => c.cmd === "get_refine_model_catalog",
        ).length,
    ),
  ).toBeGreaterThan(1);
});

test("Refine publisher verification failure remains visible and allows retry", async ({
  page,
}) => {
  await openRefineInstallation(page);
  await page
    .getByRole("button", { name: "Download & Use", exact: true })
    .click();
  await page.evaluate(() => window.__voxJotFinishRefineInstall("failed"));
  await expect(
    page.getByText("Artifact digest does not match the publisher manifest.", {
      exact: true,
    }),
  ).toBeVisible();
  await expect(
    page.getByRole("button", { name: "Download & Use", exact: true }),
  ).toBeEnabled();
});

test("Ollama transfer success stays busy until the owning import and selection finish", async ({
  page,
}) => {
  const model = {
    ...refineFixture,
    source_kind: "ollama" as const,
    runtime_provider_id: "ollama",
    runtime_label: "Ollama",
    source_repo_id: null,
    source_file_name: null,
  };
  await openRefineInstallation(page, { refineModels: [model] });
  await page
    .getByRole("button", { name: "Download & Use", exact: true })
    .click();
  await page.evaluate(() =>
    window.__voxJotEmit("ollama-pull-progress", {
      model: "fixture-refine",
      status: "success",
      percent: 100,
      selection_pending: true,
    }),
  );
  await expect(
    page.getByRole("progressbar", { name: "Installing into Ollama..." }),
  ).toBeVisible();
  await expect(
    page.getByRole("button", {
      name: "Cancel Tiny Refine download",
      exact: true,
    }),
  ).toBeVisible();
  await page.evaluate(() => window.__voxJotFinishRefineInstall());
  await expect(page.getByRole("progressbar")).toHaveCount(0);
});

test("custom GGUF import exposes progress and a retryable cancellation request", async ({
  page,
}) => {
  await openRefineInstallation(page, {
    refineModels: [],
    refineCancelFailures: 1,
  });
  await page
    .getByLabel("Hugging Face repo", { exact: true })
    .fill("owner/custom-model-GGUF");
  await page
    .getByLabel("Local model name", { exact: true })
    .fill("custom-refine");
  await page
    .getByLabel("GGUF file", { exact: true })
    .fill("nested/My Model.gguf");
  await page.getByRole("button", { name: "Import & Use", exact: true }).click();
  const cancel = page.getByRole("button", {
    name: "Cancel owner/custom-model-GGUF download",
    exact: true,
  });
  await cancel.click();
  await page
    .getByRole("button", { name: "Cancel download", exact: true })
    .click();
  await expect(
    page.getByText("Could not request cancellation.", { exact: true }),
  ).toBeVisible();
  await expect(cancel).toBeEnabled();
  await cancel.click();
  await page
    .getByRole("button", { name: "Cancel download", exact: true })
    .click();
  await expect(
    page.getByRole("progressbar", { name: "Cancelling download..." }),
  ).toBeVisible();
  await page.evaluate(() =>
    window.__voxJotFinishRefineInstall("cancelled_after_commit"),
  );
  await expect(
    page.getByRole("button", { name: "Import & Use", exact: true }),
  ).toBeEnabled();
  await expect(page.getByText("My Model", { exact: true })).toBeVisible();
  expect(
    await page.getByLabel("Hugging Face repo", { exact: true }).inputValue(),
  ).toBe("owner/custom-model-GGUF");
});

test("late Refine cancellation acknowledgments cannot overwrite a newer operation", async ({
  page,
}) => {
  await openRefineInstallation(page, { refineDelayedCancelError: true });
  const download = page.getByRole("button", {
    name: "Download & Use",
    exact: true,
  });
  const cancel = page.getByRole("button", {
    name: "Cancel Tiny Refine download",
    exact: true,
  });
  for (let attempt = 0; attempt < 2; attempt++) {
    await download.click();
    await cancel.click();
    await page
      .getByRole("button", { name: "Cancel download", exact: true })
      .click();
    await expect(
      page.getByRole("progressbar", { name: "Cancelling download..." }),
    ).toBeVisible();
    if (attempt === 0) {
      await page.evaluate(() => window.__voxJotFinishRefineInstall("failed"));
      await expect(download).toBeEnabled();
    }
  }
  await page.evaluate(() => window.__voxJotFinishRefineCancelError(0));
  await expect(
    page.getByRole("progressbar", { name: "Cancelling download..." }),
  ).toBeVisible();
  await expect(
    page.getByText("Late cancel request failed.", { exact: true }),
  ).toHaveCount(0);
  await page.evaluate(() => window.__voxJotFinishRefineInstall());
  await expect(page.getByRole("progressbar")).toHaveCount(0);
  await page.evaluate(() => window.__voxJotFinishRefineCancelError(1));
  await expect(
    page.getByText("Late cancel request failed.", { exact: true }),
  ).toHaveCount(0);
});

test("standalone Ollama pull completion does not wait for Refine selection", async ({
  page,
}) => {
  await openRefineInstallation(page);
  await page.evaluate(() =>
    window.__voxJotEmit("ollama-pull-progress", {
      model: "fixture-refine",
      status: "pulling manifest",
      percent: 50,
      total: 100,
      completed: 50,
      selection_pending: false,
    }),
  );
  await expect(page.getByRole("progressbar")).toBeVisible();
  await page.evaluate(() =>
    window.__voxJotEmit("ollama-pull-progress", {
      model: "fixture-refine",
      status: "success",
      percent: 100,
      selection_pending: false,
    }),
  );
  await expect(page.getByRole("progressbar")).toHaveCount(0);
});

test("STT installation cancellation stays visible during native drain and allows a fresh retry", async ({
  page,
}) => {
  await bootApp(page, { models: [availableModel], sttStage: "installing" });
  await page.getByRole("button", { name: "Model Hub", exact: true }).click();
  // Native detail-window creation is mocked; inspect the same production section.
  await page.goto("/src/detail/index.html?section=stt-models");
  await page.getByRole("button", { name: /Download Parakeet V3/ }).click();
  const cancel = page.getByRole("button", {
    name: /^Cancel download$/i,
    exact: true,
  });
  await expect(cancel).toBeVisible();
  await cancel.focus();
  await page.keyboard.press("Enter");
  await page
    .getByRole("button", { name: "Cancel download", exact: true })
    .click();
  await expect(
    page.getByRole("progressbar", { name: "Cancelling download..." }),
  ).toBeVisible();
  expect(
    await page.evaluate(
      () =>
        window.__voxJotCommandCalls.filter((c) => c.cmd === "download_model")
          .length,
    ),
  ).toBe(1);
  await expect(cancel).toBeDisabled();
  await page.evaluate(() => window.__voxJotFinishSttInstall("cancelled"));
  await expect(page.getByRole("progressbar")).toHaveCount(0);
  const retry = page.getByRole("button", { name: /Download Parakeet V3/ });
  await expect(retry).toBeEnabled();
  await retry.click();
  await page.evaluate(() => window.__voxJotFinishSttInstall("success"));
  await expect(page.getByRole("progressbar")).toHaveCount(0);
  await expect(
    page.getByRole("heading", { name: "Parakeet V3", exact: true }),
  ).toBeVisible();
  await expect(retry).toHaveCount(0);
});

test("STT publisher and cancellation errors stay visible and retryable in Model Hub", async ({
  page,
}) => {
  await bootApp(page, {
    models: [availableModel],
    sttStage: "downloading",
    sttCancelFailures: 1,
  });
  await page.getByRole("button", { name: "Model Hub", exact: true }).click();
  // Native detail-window creation is mocked; inspect the same production section.
  await page.goto("/src/detail/index.html?section=stt-models");
  await page.getByRole("button", { name: /Download Parakeet V3/ }).click();
  const cancel = page.getByRole("button", {
    name: /^Cancel download$/i,
    exact: true,
  });
  await cancel.click();
  await page
    .getByRole("button", { name: "Cancel download", exact: true })
    .click();
  await expect(page.getByRole("alert")).toContainText(
    "Cancellation temporarily unavailable",
  );
  await expect(cancel).toBeEnabled();
  await page.evaluate(() => window.__voxJotFinishSttInstall("failed"));
  await expect(page.getByRole("alert")).toContainText(
    "Artifact digest does not match",
  );
  await expect(
    page.getByRole("button", { name: /Download Parakeet V3/ }),
  ).toBeEnabled();
});

test("onboarding never selects a cancelled STT install and advances only after successful retry", async ({
  page,
}) => {
  await bootApp(page, {
    models: [availableModel],
    hasAnyModels: false,
    sttStage: "installing",
    settings: { onboarding_completed: false },
  });
  await page.getByRole("button", { name: /Set up dictation/i }).click();
  await page.getByRole("button", { name: /^Continue$/i }).click();
  await page.getByRole("button", { name: /Continue setup/i }).click();
  await page.getByRole("button", { name: /Download Parakeet V3/ }).click();
  await page
    .getByRole("button", { name: /^Cancel download$/i, exact: true })
    .click();
  await page
    .getByRole("button", { name: "Cancel download", exact: true })
    .click();
  await expect(
    page.getByRole("progressbar", { name: "Cancelling download..." }),
  ).toBeVisible();
  await page.evaluate(() => window.__voxJotFinishSttInstall("cancelled"));
  await expect(
    page.getByRole("button", { name: /Download Parakeet V3/ }),
  ).toBeEnabled();
  expect(
    await page.evaluate(
      () =>
        window.__voxJotCommandCalls.filter((c) => c.cmd === "set_active_model")
          .length,
    ),
  ).toBe(0);
  await page.getByRole("button", { name: /Download Parakeet V3/ }).click();
  await page.evaluate(() => window.__voxJotFinishSttInstall("success"));
  await expect
    .poll(() =>
      page.evaluate(
        () =>
          window.__voxJotCommandCalls.filter(
            (c) => c.cmd === "set_active_model",
          ).length,
      ),
    )
    .toBe(1);
  await expect(
    page.getByRole("heading", { name: /Refine/i }).first(),
  ).toBeVisible();
});

test("onboarding cancellation never auto-selects a model that committed before the cancellation reached native code", async ({
  page,
}) => {
  await bootApp(page, {
    models: [availableModel],
    hasAnyModels: false,
    sttStage: "installing",
    settings: { onboarding_completed: false },
  });
  await page.getByRole("button", { name: /Set up dictation/i }).click();
  await page.getByRole("button", { name: /^Continue$/i }).click();
  await page.getByRole("button", { name: /Continue setup/i }).click();
  await page.getByRole("button", { name: /Download Parakeet V3/ }).click();
  await page
    .getByRole("button", { name: /^Cancel download$/i, exact: true })
    .click();
  await page
    .getByRole("button", { name: "Cancel download", exact: true })
    .click();
  await page.evaluate(() => window.__voxJotFinishSttInstall("success"));
  await expect(page.getByRole("progressbar")).toHaveCount(0);
  await expect(
    page.getByRole("heading", {
      name: /Pick the model that turns speech into text/i,
    }),
  ).toBeVisible();
  expect(
    await page.evaluate(
      () =>
        window.__voxJotCommandCalls.filter((c) => c.cmd === "set_active_model")
          .length,
    ),
  ).toBe(0);
  await expect(page.getByRole("button", { name: /^Continue$/i })).toBeEnabled();
  await page.getByRole("button", { name: /^Continue$/i }).click();
  await expect
    .poll(() =>
      page.evaluate(
        () =>
          window.__voxJotCommandCalls.filter(
            (c) => c.cmd === "set_active_model",
          ).length,
      ),
    )
    .toBe(1);
  await expect(
    page.getByRole("heading", { name: /Refine/i }).first(),
  ).toBeVisible();
});

async function openOcrImport(page: Page, installed = false) {
  await bootApp(page, {
    ocrModels: [{ ...ocrRuntimeFixture, installed, runnable: installed }],
  });
  await page.getByRole("button", { name: "Model Hub", exact: true }).click();
  await page.goto("/src/detail/index.html?section=model-hub");
  await page.getByRole("tab", { name: "Screen OCR", exact: true }).click();
}
test("OCR folder import cancels through native drain and retries the chosen snapshot without a network download", async ({
  page,
}) => {
  await openOcrImport(page);
  const pick = page.getByRole("button", {
    name: "Import from folder",
    exact: true,
  });
  await pick.focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("progressbar")).toBeVisible();
  await page
    .getByRole("button", { name: "Cancel download", exact: true })
    .click();
  await page
    .getByRole("button", { name: "Cancel download", exact: true })
    .click();
  await page.evaluate(() =>
    window.__voxJotEmit("ocr-download-progress", {
      catalog_id: "qwen2.5-vl-3b",
      stage: "complete",
      percentage: 100,
      operation: "import",
    }),
  );
  await expect(
    page.getByRole("progressbar", { name: "Cancelling download..." }),
  ).toBeVisible();
  await page.evaluate(() => window.__voxJotFinishOcrImport("success"));
  await expect(
    page.getByRole("button", { name: "Resume", exact: true }),
  ).toBeEnabled();
  await page.getByRole("button", { name: "Resume", exact: true }).click();
  expect(
    await page.evaluate(
      () =>
        window.__voxJotCommandCalls.filter(
          (c) => c.cmd === "plugin:dialog|open",
        ).length,
    ),
  ).toBe(1);
  expect(
    await page.evaluate(() =>
      window.__voxJotCommandCalls
        .filter((c) => c.cmd === "import_ocr_model_from_disk")
        .map((c) => c.args),
    ),
  ).toEqual([
    {
      catalogId: "qwen2.5-vl-3b",
      sourceDir: "/chosen/ocr-folder",
      replaceExisting: false,
    },
    {
      catalogId: "qwen2.5-vl-3b",
      sourceDir: "/chosen/ocr-folder",
      replaceExisting: false,
    },
  ]);
  expect(
    await page.evaluate(
      () =>
        window.__voxJotCommandCalls.filter(
          (c) => c.cmd === "download_ocr_model",
        ).length,
    ),
  ).toBe(0);
  await page.evaluate(() => window.__voxJotFinishOcrImport("success"));
  await expect(page.getByRole("progressbar")).toHaveCount(0);
  expect(
    await page.evaluate(
      () =>
        window.__voxJotCommandCalls.filter(
          (c) => c.cmd === "set_ocr_model_selection",
        ).length,
    ),
  ).toBe(0);
  await expect(
    page.getByRole("button", { name: "Replace from folder", exact: true }),
  ).toBeVisible();
});
test("OCR folder replacement confirms without deleting the current model and preserves a retryable validation failure", async ({
  page,
}) => {
  await openOcrImport(page, true);
  await page
    .getByRole("button", { name: "Replace from folder", exact: true })
    .click();
  await expect(
    page.getByText(
      /current model stays available until verification succeeds/i,
    ),
  ).toBeVisible();
  expect(
    await page.evaluate(
      () =>
        window.__voxJotCommandCalls.filter(
          (c) => c.cmd === "import_ocr_model_from_disk",
        ).length,
    ),
  ).toBe(0);
  await page.getByRole("button", { name: "Cancel", exact: true }).click();
  await page
    .getByRole("button", { name: "Replace from folder", exact: true })
    .click();
  await page.getByRole("button", { name: "Replace", exact: true }).click();
  expect(
    await page.evaluate(() =>
      window.__voxJotCommandCalls
        .filter((c) => c.cmd === "import_ocr_model_from_disk")
        .map((c) => c.args.replaceExisting),
    ),
  ).toEqual([true]);
  expect(
    await page.evaluate(
      () =>
        window.__voxJotCommandCalls.filter((c) => c.cmd === "delete_ocr_model")
          .length,
    ),
  ).toBe(0);
  await page.evaluate(() => window.__voxJotFinishOcrImport("failed"));
  await expect(
    page.getByText("The imported model is missing weight shards.").first(),
  ).toBeVisible();
  await page.getByRole("button", { name: "Try again", exact: true }).click();
  await expect(page.getByRole("progressbar")).toBeVisible();
  await page.evaluate(() => window.__voxJotFinishOcrImport("success"));
  await expect(page.getByRole("progressbar")).toHaveCount(0);
});
test("OCR cancellation after durable import retains the model and requires an explicit selection", async ({
  page,
}) => {
  await openOcrImport(page);
  await page
    .getByRole("button", { name: "Import from folder", exact: true })
    .click();
  await page
    .getByRole("button", { name: "Cancel download", exact: true })
    .click();
  await page
    .getByRole("button", { name: "Cancel download", exact: true })
    .click();
  await page.evaluate(() =>
    window.__voxJotFinishOcrImport("cancelled_after_commit"),
  );
  await expect(page.getByRole("progressbar")).toHaveCount(0);
  expect(
    await page.evaluate(
      () =>
        window.__voxJotCommandCalls.filter(
          (c) => c.cmd === "set_ocr_model_selection",
        ).length,
    ),
  ).toBe(0);
  await page
    .getByRole("group", { name: "Download cancelled", exact: true })
    .getByRole("button", { name: "Dismiss", exact: true })
    .click();
  await expect(
    page.getByRole("button", { name: "Replace from folder", exact: true }),
  ).toBeVisible();
  const use = page.getByRole("button", {
    name: "Use Qwen2.5 VL 3B",
    exact: true,
  });
  await use.focus();
  await page.keyboard.press("Enter");
  await expect
    .poll(() =>
      page.evaluate(() =>
        window.__voxJotCommandCalls
          .filter((c) => c.cmd === "set_ocr_model_selection")
          .map((c) => c.args.neuralModelId),
      ),
    )
    .toEqual(["qwen2.5-vl-3b"]);
});

function voiceControlScenario(empty: boolean): ScenarioOverrides {
  const declared = ttsControlContract.models.find(
    (model) =>
      model.provider_id === "mlx_chatterbox" && model.id === "chatterbox",
  )!;
  const runtime = {
    id: "owned-mlx",
    label: "MLX speech",
    engine_family: "mlx_audio",
    auto_routed: true,
  };
  const capabilities = {
    downloadable: true,
    loadable: true,
    local_only: true,
    supports_translation: false,
    supports_streaming: false,
    supports_voice_cloning: false,
    supports_instruction_prompt: true,
    supports_inline_tags: false,
  };
  const model: ModelPlatformOverview["tts"]["models"][number] = {
    ...declared,
    domain: "tts",
    source_kind: "runtime",
    label: "Kokoro XTTS Supertonic Chatterbox",
    description: "Model names do not grant controls.",
    installed: true,
    selected: true,
    active: true,
    runnable: true,
    downloadable: true,
    source_label: "Native contract",
    source_url: null,
    runtime,
    license_label: null,
    locale: "en",
    supported_languages: ["en"],
    readiness_status: "ready",
    readiness_issues: [],
    capabilities,
    delivery_support: empty
      ? { expressiveness_mode: "unsupported", advanced_controls: [] }
      : (declared.delivery_support as ModelPlatformOverview["tts"]["models"][number]["delivery_support"]),
  };
  const preset: TtsVoicePreset = {
    id: "control-test-preset",
    label: "Control test voice",
    provider_id: model.provider_id,
    model_id: model.id,
    voice_id: null,
    voice_profile_id: null,
    voice_label_snapshot: "Control test voice",
    locale_snapshot: "en",
    tuning: {
      tempo_rate: 1,
      expressiveness: 0.5,
      exaggeration: 0.5,
      randomness: 0.7,
      guidance: 0.5,
      stability: 0.5,
      repetition_penalty: 1.2,
      style_instructions: null,
      advanced_overrides: {},
    },
  };
  return {
    settings: {
      tts_enabled: true,
      tts_active_preset_id: preset.id,
      selected_tts_provider_id: model.provider_id,
      selected_tts_model_id: model.id,
    },
    ttsPresets: [preset],
    modelOverview: {
      stt: { providers: [], models: [] },
      llm: { providers: [], models: [] },
      tts: {
        providers: [
          {
            id: model.provider_id,
            domain: "tts",
            source_kind: "runtime",
            label: "Native control test",
            description: "Native fixture",
            source_label: "Native contract",
            source_url: null,
            runtime,
            available: true,
            local_only: true,
            license_label: null,
            capabilities,
          },
        ],
        models: [model],
      },
      selection: {
        selected_stt_provider_id: null,
        selected_stt_model_id: null,
        selected_llm_provider_id: null,
        selected_llm_model_id: null,
        selected_tts_provider_id: model.provider_id,
        selected_tts_model_id: model.id,
        selected_tts_voice_id: null,
        selected_tts_profile_id: null,
        active_tts_provider_id: model.provider_id,
        active_tts_model_id: model.id,
      },
    },
  };
}

async function openVoiceTuning(page: Page) {
  await page.getByRole("tab", { name: "Listen", exact: true }).click();
  await page.getByRole("button", { name: "Voice Design", exact: true }).click();
  const tuning = page
    .getByRole("group", { name: "Voice Design tools" })
    .getByRole("button", { name: "Tuning", exact: true });
  await tuning.focus();
  await page.keyboard.press("Enter");
  await expect(tuning).toHaveAttribute("aria-pressed", "true");
}

test("native tuning controls preserve keyboard changes through the preview request", async ({
  page,
}) => {
  await bootApp(page, voiceControlScenario(false));
  await openVoiceTuning(page);
  const exaggeration = page.getByRole("slider", {
    name: "Exaggeration",
    exact: true,
  });
  await expect(exaggeration).toHaveAttribute("min", "0.25");
  await expect(exaggeration).toHaveAttribute("max", "2");
  await exaggeration.focus();
  await page.keyboard.press("ArrowRight");
  await expect(exaggeration).toHaveValue("0.55");
  await expect(exaggeration).toBeFocused();
  expect(
    await exaggeration.evaluate((element) => {
      const style = getComputedStyle(element);
      return style.outlineStyle !== "none" || style.boxShadow !== "none";
    }),
  ).toBe(true);
  await page
    .getByRole("button", { name: "Preview current tuning", exact: true })
    .click();
  await expect
    .poll(() =>
      page.evaluate(
        () =>
          window.__voxJotCommandCalls.filter(
            (call) => call.cmd === "preview_tts_voice_preset_draft",
          ).length,
      ),
    )
    .toBe(1);
  const input = await page.evaluate(
    () =>
      window.__voxJotCommandCalls.find(
        (call) => call.cmd === "preview_tts_voice_preset_draft",
      )?.args.input,
  );
  expect(input).toMatchObject({
    provider_id: "mlx_chatterbox",
    model_id: "chatterbox",
    tuning: { exaggeration: 0.55 },
  });
  await expect
    .poll(() =>
      page.evaluate(
        () =>
          window.__voxJotCommandCalls.filter(
            (call) => call.cmd === "get_model_platform_overview_json",
          ).length,
      ),
    )
    .toBe(0);
});

test("native absence prevents label-inferred tuning and instructions from reappearing", async ({
  page,
}) => {
  await bootApp(page, voiceControlScenario(true));
  await openVoiceTuning(page);
  await expect(page.getByRole("slider")).toHaveCount(0);
  await expect(page.locator("main textarea")).toHaveCount(0);
  await expect(
    page.getByRole("button", { name: "Preview current tuning", exact: true }),
  ).toBeVisible();
});
