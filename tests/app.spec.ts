import { expect, test, type Page } from "@playwright/test";
import type {
  AudioPolicySnapshot,
  OllamaStatus,
  RefineModelDescriptor,
  OcrModelDescriptor,
  WebPlaybackIntent,
  ReaderStoredDocument,
  ReaderWorkIntent,
  ReaderWorkKind,
  ModelPlatformOverview,
  ModelReadinessState,
  TtsVoicePreset,
  TtsVoicePresetInput,
  PostProcessConfigurationInput,
  PostProcessProviderConfiguration,
} from "../src/bindings";

import ttsControlContract from "../test-data/contracts/tts-controls.json" with { type: "json" };
import vibeVoiceResources from "../src-tauri/resources/python/vox_jot_speech/vibevoice-resources.json" with { type: "json" };
import ttsInstallations from "../src/lib/ttsInstallations.generated.json" with { type: "json" };

const callCount = (page: Page, cmd: string) =>
  page.evaluate(
    (command) =>
      window.__voxJotCommandCalls.filter((call) => call.cmd === command).length,
    cmd,
  );
const pageErrors = new WeakMap<Page, string[]>();
const consoleErrors = new WeakMap<Page, string[]>();
const consoleWarnings = new WeakMap<Page, string[]>();

type ReaderOperation =
  | "reserve"
  | "picker"
  | "page"
  | "transform"
  | "listen"
  | "status"
  | "prepare"
  | "save"
  | "export"
  | "copy";

type VoxJotTestBridge = {
  __voxJotAudioElements: HTMLAudioElement[];
  __voxJotEmit: (event: string, payload: unknown) => void;
  __voxJotSetSttReadiness: (
    state: ModelReadinessState | "refresh_failed",
    refresh?: boolean,
  ) => void;
  __voxJotSetRefineReadiness: (
    state: ModelReadinessState | "refresh_failed",
    refresh?: boolean,
  ) => void;
  __voxJotFinishRefineSelection: (
    outcome?: "success" | "failed" | "cancelled",
  ) => void;
  __voxJotFinishRefineCatalog: (outcome?: "success" | "failed") => void;
  __voxJotDelayNextRefineCatalog: () => void;
  __voxJotPreviewResolution?: (args: Record<string, unknown>) => Promise<null>;
  __voxJotFinishPreview?: () => void;
  __voxJotCommandCalls: Array<{ cmd: string; args: Record<string, unknown> }>;
  __voxJotSetRecording: (recording: boolean, interrupt?: boolean) => void;
  __voxJotFinishAudioRead: () => void;
  __voxJotFinishReaderRender: () => void;
  __voxJotFinishVoiceInventory: (label?: string) => void;
  __voxJotFinishTtsMaterialization: () => void;
  __voxJotFinishReaderOpen: () => void;
  __voxJotFinishReaderRemove: () => void;
  __voxJotDelayReaderOperation: (operation: ReaderOperation) => void;
  __voxJotFinishReaderOperation: (
    operation: ReaderOperation,
    index?: number,
    outcome?: "success" | "failed" | "cancelled",
  ) => void;
  __voxJotFinishCoach: () => void;
  __voxJotFinishOcrRuntime: () => void;
  __voxJotFinishSttInstall: (
    outcome: "success" | "cancelled" | "failed",
  ) => void;
  __voxJotFinishSttSelection: () => void;
  __voxJotFinishTtsSelection: (
    outcome?: "success" | "failed" | "cancelled",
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
  providerConfigurations?: PostProcessProviderConfiguration[];
  providerConfigurationFailures?: number;
  providerModelList?: string[];
  modelOverview?: ModelPlatformOverview;
  platformOverviewFailure?: boolean;
  delayedPlatformOverview?: boolean;
  ttsPresets?: TtsVoicePreset[];
  ttsVoiceFailures?: number;
  ttsCatalogFailures?: number;
  ttsProfileFailures?: number;
  delayedTtsVoices?: boolean;
  delayedTtsMaterialization?: boolean;
  ttsMaterializationFailures?: number;
  ttsActivationFailures?: number;
  catalogMaterializationResult?: TtsVoicePreset;
  ttsVoices?: Array<{
    id: string;
    label: string;
    locale: string | null;
    engine: "sidecar";
    installed: boolean;
    available: boolean;
  }>;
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
  readerListFailures?: number;
  readerDelayedOperations?: ReaderOperation[];
  readerPdf?: boolean;
  readerReadyAfterStatus?: number;
  readerAlignmentFailures?: number;
  delayedReaderOpen?: boolean;
  delayedReaderRemove?: boolean;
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
  delayedSttSelection?: boolean;
  delayedTtsSelection?: boolean;
  refineModels?: RefineModelDescriptor[];
  ollamaStatus?: OllamaStatus;
  refineLocalRuntimeInstalled?: boolean;
  refineOllamaStatus?: {
    installed: boolean;
    running: boolean;
    can_install: boolean;
    can_start: boolean;
    detail: string;
  };
  delayedRefineSelection?: boolean;
  refineStage?:
    | "downloading"
    | "downloading_runtime"
    | "installing_runtime"
    | "starting_runtime";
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

const configuredVoiceSelection = (
  providerId = "system_builtin",
  modelId = "system-default",
  voiceId: string | null = null,
) => ({
  kind: "configured" as const,
  voice: {
    id: "tts-preset-configured-default",
    label: "Default voice",
    provider_id: providerId,
    model_id: modelId,
    voice_id: voiceId,
    voice_profile_id: null,
    voice_label_snapshot: null,
    locale_snapshot: null,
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
  },
});

const baseSettings = {
  tts_voice_selection: configuredVoiceSelection(),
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
      !Array.isArray(target[key]) &&
      !(
        "kind" in value &&
        "kind" in (target[key] as object) &&
        value.kind !== (target[key] as Record<string, unknown>).kind
      )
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
    let finishSttSelection: (() => void) | null = null;
    window.__voxJotFinishSttSelection = () => finishSttSelection?.();
    let finishTtsSelection:
      ((outcome?: "success" | "failed" | "cancelled") => void) | null = null;
    let pendingTtsSelection: { artifact: string; cancelled: boolean } | null =
      null;
    window.__voxJotFinishTtsSelection = (outcome) =>
      finishTtsSelection?.(outcome);
    let sttCatalogFailure = false;
    window.__voxJotSetSttReadiness = (state, refresh = true) => {
      sttCatalogFailure = state === "refresh_failed";
      if (!sttCatalogFailure) {
        const model = activeScenario.modelOverview?.stt.models[0];
        if (model) {
          model.readiness_status = state as ModelReadinessState;
          model.active = state === "ready";
          model.runnable = state === "ready";
          model.readiness_issues =
            state === "failed"
              ? ["Owned worker ended. Select the model to retry."]
              : [];
        }
      }
      if (refresh) emit("model-state-changed", {});
    };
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
    let refineReadinessFailure = false;
    let delayNextRefineCatalog = false;
    window.__voxJotDelayNextRefineCatalog = () => {
      delayNextRefineCatalog = true;
    };
    let finishRefineCatalog: ((outcome?: "success" | "failed") => void) | null =
      null;
    let refineSelectionPending: { providerId: string; modelId: string } | null =
      null;
    let finishRefineSelection:
      ((outcome?: "success" | "failed" | "cancelled") => void) | null = null;
    window.__voxJotFinishRefineSelection = (outcome) =>
      finishRefineSelection?.(outcome);
    window.__voxJotFinishRefineCatalog = (outcome) =>
      finishRefineCatalog?.(outcome);
    window.__voxJotSetRefineReadiness = (state, refresh = true) => {
      refineReadinessFailure = state === "refresh_failed";
      if (state !== "refresh_failed") {
        for (const model of activeScenario.refineModels ?? []) {
          model.readiness_status = state;
          model.readiness_issues =
            state === "failed" ? ["Local model preparation failed."] : [];
        }
      }
      if (refresh) emit("local-llm-state-changed", {});
    };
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
    const readerDelays = new Set(activeScenario.readerDelayedOperations ?? []);
    const readerOperations: Partial<
      Record<ReaderOperation, Array<(outcome: string) => void>>
    > = {};
    window.__voxJotDelayReaderOperation = (operation) => {
      readerDelays.add(operation);
    };
    window.__voxJotFinishReaderOperation = (
      operation,
      index = 0,
      outcome = "success",
    ) => readerOperations[operation]?.[index]?.(outcome);
    const readerOperation = <T>(
      operation: ReaderOperation,
      value: T,
    ): Promise<T> => {
      if (!readerDelays.delete(operation)) return Promise.resolve(value);
      return new Promise((resolve, reject) => {
        const pending = (readerOperations[operation] ??= []);
        pending.push((outcome) =>
          outcome === "failed"
            ? reject(`Old Reader ${operation} failed.`)
            : resolve(outcome === "cancelled" ? (null as T) : value),
        );
      });
    };
    let readerPageSequence = 0;
    let readerStatusSequence = 0;
    let readerAudioReady = false;
    let finishReaderRender: (() => void) | null = null;
    const readerRenderGate = activeScenario.delayedReaderRender
      ? new Promise<void>((done) => {
          finishReaderRender = done;
        })
      : Promise.resolve();
    window.__voxJotFinishReaderRender = () => finishReaderRender?.();
    let finishReaderOpen: (() => void) | null = null;
    const readerOpenGate = activeScenario.delayedReaderOpen
      ? new Promise<void>((done) => {
          finishReaderOpen = done;
        })
      : Promise.resolve();
    window.__voxJotFinishReaderOpen = () => finishReaderOpen?.();
    let finishReaderRemove: (() => void) | null = null;
    const readerRemoveGate = activeScenario.delayedReaderRemove
      ? new Promise<void>((done) => {
          finishReaderRemove = done;
        })
      : Promise.resolve();
    window.__voxJotFinishReaderRemove = () => finishReaderRemove?.();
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
      ttsPresets: structuredClone(activeScenario.ttsPresets ?? []),
      readerDocuments: activeScenario.readerDocuments ?? [],
      readerRemoveFailures: activeScenario.readerRemoveFailures ?? 0,
      readerListFailures: activeScenario.readerListFailures ?? 0,
    };

    state.settings.tts_voice_presets = structuredClone(state.ttsPresets);
    const voiceSnapshot = () => {
      const selection = state.settings.tts_voice_selection as {
        kind: string;
        voice?: TtsVoicePreset;
        preset_id?: string;
      };
      const voice =
        selection.voice ??
        state.ttsPresets.find((preset) => preset.id === selection.preset_id);
      if (!voice) throw "Unknown selected voice in the native fixture";
      return structuredClone({ selection, voice });
    };
    const selectNativeModel = (model: { provider_id: string; id: string }) => {
      const current = voiceSnapshot();
      const voice = {
        ...current.voice,
        provider_id: model.provider_id,
        model_id: model.id,
        voice_id: null,
        voice_profile_id: null,
      };
      if (current.selection.kind === "preset") {
        const index = state.ttsPresets.findIndex(
          (p) => p.id === current.selection.preset_id,
        );
        state.ttsPresets[index] = voice;
        state.settings.tts_voice_presets = structuredClone(state.ttsPresets);
      } else state.settings.tts_voice_selection = { kind: "configured", voice };
      emit("settings-snapshot", {
        revision: ++settingsRevision,
        settings: structuredClone(state.settings),
      });
      return voiceSnapshot();
    };

    let materializationFailures =
      activeScenario.ttsMaterializationFailures ?? 0;
    let activationFailures = activeScenario.ttsActivationFailures ?? 0;
    const pendingMaterializations: Array<() => void> = [];
    window.__voxJotFinishTtsMaterialization = () => {
      const finish = pendingMaterializations.shift();
      if (!finish) throw new Error("No catalog materialization is pending");
      finish();
    };

    let voiceFailures = activeScenario.ttsVoiceFailures ?? 0;
    let ttsCatalogFailures = activeScenario.ttsCatalogFailures ?? 0;
    let ttsProfileFailures = activeScenario.ttsProfileFailures ?? 0;
    const voiceWaiters: Array<
      (voices: NonNullable<Scenario["ttsVoices"]>) => void
    > = [];
    window.__voxJotFinishVoiceInventory = (label) => {
      const complete = voiceWaiters.shift();
      if (!complete) throw new Error("No voice inventory request is pending");
      complete(
        label
          ? [
              {
                id: label.toLowerCase(),
                label,
                locale: "en",
                engine: "sidecar",
                installed: true,
                available: true,
              },
            ]
          : (activeScenario.ttsVoices ?? []),
      );
    };

    let readerVisitSequence = 0;
    const readerVisits = new Map<
      string,
      {
        document: unknown;
        revision: number;
        lanes: Map<string, number>;
      }
    >();
    const readerWorkLane = (kind: ReaderWorkKind) =>
      typeof kind === "string" ? kind : `page:${kind.page}`;
    const requireReaderWork = (
      work: unknown,
      document: unknown,
      kind: ReaderWorkKind,
    ) => {
      const request = work as ReaderWorkIntent;
      const visit = readerVisits.get(request?.visit);
      const lane = readerWorkLane(kind);
      const audio =
        kind === "prepare" || kind === "export" || kind === "listen";
      if (
        !visit ||
        visit.document !== document ||
        readerWorkLane(request.kind) !== lane ||
        (audio && request.audio_revision < visit.revision) ||
        request.revision <= (visit.lanes.get(lane) ?? 0)
      )
        throw "Reader work was cancelled or replaced.";
      if (audio) visit.revision = request.audio_revision;
      visit.lanes.set(lane, request.revision);
    };

    const readerHandles = new Map(
      state.readerDocuments.map((document, index) => [
        document.id,
        `00000000-0000-4000-8000-${String(index + 1).padStart(12, "0")}`,
      ]),
    );
    const requireReaderHandle = (handle: unknown) => {
      if (
        typeof handle !== "string" ||
        !state.readerDocuments.some(
          (document) => readerHandles.get(document.id) === handle,
        )
      )
        throw "Reader generation is stale. Open the document again.";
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
          case "reserve_reader_visit": {
            const visit = `reader-visit-${++readerVisitSequence}`;
            readerVisits.set(visit, {
              document: null,
              revision: 0,
              lanes: new Map(),
            });
            return readerOperation("reserve", visit);
          }
          case "read_reader_document": {
            const visit = args.visit as string;
            const reservation = readerVisits.get(visit);
            if (!reservation || reservation.document !== null)
              throw "Reader opening was cancelled or replaced.";
            reservation.document = "opening";
            const document =
              state.readerDocuments.find(
                (row) => row.path === args.sourcePath,
              ) ?? state.readerDocuments[0];
            if (document?.id === state.readerDocuments[0]?.id)
              await readerOpenGate;
            const prefix =
              document?.id === "reader-test-document"
                ? ""
                : `Document ${document?.name}\n\n`;
            const text =
              prefix +
              "First paragraph has words to read aloud.\n\nSecond paragraph continues the document.\n\nThird paragraph finishes the document.";
            if (readerVisits.get(visit) !== reservation)
              throw "Reader opening was cancelled or replaced.";
            reservation.document = readerHandles.get(document.id);
            return {
              ...document,
              visit,
              handle: readerHandles.get(document.id),
              kind: activeScenario.readerPdf ? "pdf" : "text",
              pages: [],
              page_count: activeScenario.readerPdf ? 2 : 0,
              text,
              sections: [{ index: 0, title: "Sample", text }],
            };
          }
          case "close_reader_visit":
            readerVisits.delete(args.visit as string);
            return null;
          case "advance_reader_audio_context": {
            const visit = readerVisits.get(args.visit as string);
            if (visit)
              visit.revision = Math.max(
                visit.revision,
                args.revision as number,
              );
            return null;
          }
          case "cancel_reader_work": {
            const work = args.work as ReaderWorkIntent;
            const visit = readerVisits.get(work.visit);
            const lane = readerWorkLane(work.kind);
            if (visit)
              visit.lanes.set(
                lane,
                Math.max(visit.lanes.get(lane) ?? 0, work.revision),
              );
            return null;
          }
          case "get_reader_audio_cache_status": {
            requireReaderHandle(args.document);
            const ready =
              readerAudioReady ||
              (activeScenario.readerReadyAfterStatus !== undefined &&
                ++readerStatusSequence > activeScenario.readerReadyAfterStatus);
            return readerOperation("status", {
              total_count: 3,
              ready_count: ready ? 3 : 0,
              missing_count: ready ? 0 : 3,
              cache_bytes: ready ? 100 : 0,
            });
          }
          case "prepare_reader_audio_cache": {
            requireReaderHandle(args.document);
            requireReaderWork(args.work, args.document, "prepare");
            const failures = activeScenario.readerAlignmentFailures ?? 0;
            activeScenario.readerAlignmentFailures = Math.max(0, failures - 1);
            const result = await readerOperation("prepare", {
              alignment:
                failures > 0
                  ? {
                      status: "fallback",
                      aligned_count: 0,
                      pending_count: 3,
                      reason:
                        "The word-timing model download failed. Retry preparation.",
                    }
                  : { status: "succeeded", aligned_count: 3 },
              total_count: 3,
              reused_count: 0,
              generated_count: 3,
              cache_bytes: 100,
            });
            readerAudioReady = true;
            return result;
          }
          case "render_reader_page": {
            requireReaderHandle(args.document);
            requireReaderWork(args.work, args.document, {
              page: args.pageIndex as number,
            });
            const revision = ++readerPageSequence;
            return readerOperation("page", {
              index: args.pageIndex,
              width: 200,
              height: 300,
              scale: 2,
              image_data_url: `data:image/svg+xml,${encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" width="200" height="300"><text x="5" y="20">revision-${revision}</text></svg>`)}`,
              words: [],
            });
          }
          case "reader_transform_text": {
            requireReaderHandle(args.document);
            requireReaderWork(args.work, args.document, "transform");
            return readerOperation("transform", "Controlled Reader summary");
          }
          case "tts_speak_reader_document": {
            requireReaderHandle(args.document);
            requireReaderWork(args.work, args.document, "listen");
            return readerOperation("listen", null);
          }
          case "plugin:dialog|save":
            return readerOperation("save", "/chosen/book.m4b");
          case "export_reader_audiobook": {
            const request = args.request as Record<string, unknown>;
            requireReaderHandle(request.document);
            requireReaderWork(request.work, request.document, "export");
            return readerOperation("export", {
              output_path: request.outputPath,
              chapter_count: 1,
              unit_count: 3,
              duration_ms: 12000,
              format: request.format,
            });
          }
          case "synthesize_reader_audio_unit": {
            requireReaderHandle(args.document);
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
            return [];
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
            if (key === "tts_voice_presets") {
              state.ttsPresets = structuredClone(value as TtsVoicePreset[]);
              const selection = state.settings.tts_voice_selection as {
                kind: string;
                preset_id?: string;
              };
              if (
                selection.kind === "preset" &&
                !state.ttsPresets.some(
                  (preset) => preset.id === selection.preset_id,
                )
              ) {
                state.settings.tts_voice_selection = state.ttsPresets.length
                  ? { kind: "preset", preset_id: state.ttsPresets[0].id }
                  : configuredVoiceSelection();
              }
            }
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
            if (activeScenario.platformOverviewFailure)
              throw "Unrelated TTS provider is unavailable";
            if (activeScenario.delayedPlatformOverview)
              await new Promise(() => {});
            return (
              activeScenario.modelOverview ?? {
                stt: { providers: [], models: [] },
                llm: { providers: [], models: [] },
                tts: { providers: [], models: [] },
                selection: {},
              }
            );
          case "get_model_catalog": {
            const domain = args.domain as "stt" | "tts" | "llm";
            if (domain === "tts" && ttsCatalogFailures > 0) {
              ttsCatalogFailures -= 1;
              throw "Model catalog unavailable.";
            }
            if (domain === "stt" && sttCatalogFailure)
              throw "Readiness snapshot unavailable";
            return (
              activeScenario.modelOverview?.[domain] ?? {
                providers: [],
                models: [],
              }
            );
          }
          case "get_refine_model_catalog": {
            const result = {
              providers: ["vox_jot_local", "ollama"].map((id) => ({
                id,
                label: id === "ollama" ? "Ollama" : "Vox Jot Local",
                available: true,
                installed:
                  id !== "vox_jot_local" ||
                  activeScenario.refineLocalRuntimeInstalled !== false,
                running:
                  id !== "vox_jot_local" ||
                  activeScenario.refineLocalRuntimeInstalled !== false,
                local_only: true,
                can_install: false,
                can_start: false,
                detail: "Installed",
                ...(id === "ollama" ? activeScenario.refineOllamaStatus : {}),
              })),
              models: structuredClone(activeScenario.refineModels ?? []),
            };
            if (delayNextRefineCatalog) {
              delayNextRefineCatalog = false;
              return await new Promise((resolve, reject) => {
                finishRefineCatalog = (outcome = "success") => {
                  finishRefineCatalog = null;
                  if (outcome === "failed")
                    reject("Superseded Refine snapshot unavailable");
                  else resolve(result);
                };
              });
            }
            return result;
          }
          case "get_refine_model_readiness": {
            if (refineReadinessFailure)
              throw "Refine readiness snapshot unavailable";
            const selected = activeScenario.refineModels?.find(
              (model) => model.selected,
            );
            return {
              selected_provider_id: selected?.runtime_provider_id ?? "",
              selected_model_id: selected?.runtime_model_id ?? "",
              models: Object.fromEntries(
                (
                  args.queries as {
                    id: string;
                    provider_id: string;
                    model_id: string;
                    listed: boolean;
                  }[]
                ).map(({ id, provider_id, model_id }) => {
                  const model = activeScenario.refineModels?.find(
                    (row) =>
                      row.runtime_model_id === model_id &&
                      row.runtime_provider_id === provider_id,
                  );
                  return [
                    id,
                    {
                      readiness: {
                        state: model?.readiness_status ?? "missing",
                        issues: model?.readiness_issues ?? [],
                        active: false,
                      },
                      selected: model?.selected ?? false,
                    },
                  ];
                }),
              ),
            };
          }
          case "set_refine_model_selection": {
            const model = activeScenario.refineModels?.find(
              (m) =>
                m.runtime_model_id === args.modelId &&
                m.runtime_provider_id === args.providerId,
            );
            if (!model) throw "Refine model missing";
            const finish = (outcome = "success") => {
              model.readiness_status =
                outcome === "success"
                  ? model.source_kind === "managed_provider"
                    ? model.readiness_status
                    : model.runtime_provider_id === "vox_jot_local"
                      ? "ready"
                      : "installed"
                  : outcome === "cancelled"
                    ? "installed"
                    : "failed";
              model.readiness_issues =
                outcome === "success"
                  ? []
                  : outcome === "cancelled"
                    ? ["Model preparation cancelled. Saved choice retained."]
                    : ["Local model preparation failed."];
              if (outcome === "success") {
                for (const row of activeScenario.refineModels ?? [])
                  row.selected = row === model;
              }
              emit(
                model.runtime_provider_id === "vox_jot_local"
                  ? "local-llm-state-changed"
                  : "external-model-preparation-changed",
                {},
              );
              if (model.runtime_provider_id !== "vox_jot_local")
                emit("refine-download-progress", {
                  model_id: model.runtime_model_id,
                  stage: outcome === "success" ? "complete" : outcome,
                });
            };
            if (!activeScenario.delayedRefineSelection) {
              finish();
              return null;
            }
            model.readiness_status = "preparing";
            model.readiness_issues = [];
            refineSelectionPending = {
              providerId: args.providerId as string,
              modelId: args.modelId as string,
            };
            emit(
              model.runtime_provider_id === "vox_jot_local"
                ? "local-llm-state-changed"
                : "external-model-preparation-changed",
              {},
            );
            if (model.runtime_provider_id !== "vox_jot_local")
              emit("refine-download-progress", {
                model_id: model.runtime_model_id,
                provider_id: model.runtime_provider_id,
                stage: "preparing",
                admitted: true,
                preparation: true,
              });
            return await new Promise((resolve, reject) => {
              finishRefineSelection = (outcome = "success") => {
                finishRefineSelection = null;
                refineSelectionPending = null;
                finish(outcome);
                if (outcome === "cancelled")
                  reject("Model preparation cancelled.");
                else if (outcome === "failed")
                  reject("Local model preparation failed.");
                else resolve(null);
              };
            });
          }
          case "get_active_refine_installs":
            return refinePending ? [refinePending] : [];
          case "install_refine_model": {
            if (
              args.providerId === "ollama" &&
              activeScenario.refineOllamaStatus?.running === false
            ) {
              throw activeScenario.refineOllamaStatus.detail;
            }
            const id = args.modelId as string;
            if (args.providerId === "ollama")
              emit("ollama-pull-progress", {
                model: id,
                status: "pulling manifest",
                percent: 50,
                total: 100,
                completed: 50,
                selection_pending: true,
              });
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
                      selected: false,
                      can_select: false,
                      can_prepare: true,
                      readiness_status: "missing",
                      readiness_issues: [],
                      downloadable: false,
                      requires_api_key: false,
                      source_repo_id: null,
                      source_file_name: "My Model.gguf",
                      source_url: null,
                      note: null,
                    };
                    (activeScenario.refineModels ??= []).push(model);
                  }
                  if (
                    args.providerId === "ollama" &&
                    activeScenario.ollamaStatus
                  )
                    activeScenario.ollamaStatus = {
                      ...activeScenario.ollamaStatus,
                      installed: true,
                      running: true,
                      models: [id],
                    };
                  model.installed = true;
                  model.can_select = true;
                  if (model.runtime_provider_id === "vox_jot_local")
                    activeScenario.refineLocalRuntimeInstalled = true;
                  model.selected = outcome === "success";
                  model.readiness_status =
                    outcome === "success" && args.providerId === "vox_jot_local"
                      ? "ready"
                      : "installed";
                }
                if (outcome === "success") {
                  emit("refine-download-progress", {
                    model_id: id,
                    stage: "complete",
                  });
                  resolve("succeeded");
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
                  if (outcome === "failed") reject(error);
                  else resolve("cancelled");
                }
              };
            });
          }
          case "cancel_refine_model_install":
            if (
              refineSelectionPending?.modelId === args.modelId &&
              refineSelectionPending?.providerId === args.providerId
            ) {
              emit("refine-download-progress", {
                model_id: args.modelId,
                stage: "cancelling",
                preparation: true,
              });
              return null;
            }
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
            return readerOperation(
              "picker",
              activeScenario.ocrPickerCancelled ? null : "/chosen/ocr-folder",
            );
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
            if (args.domain === "tts") {
              if (pendingTtsSelection?.artifact === args.artifactId) {
                pendingTtsSelection.cancelled = true;
                emit("artifact-download-progress", {
                  domain: "tts",
                  artifact_id: args.artifactId,
                  phase: "cancelling",
                  percentage: 0,
                  downloaded_bytes: 0,
                  total_bytes: null,
                });
              }
              return null;
            }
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
            if (voiceFailures > 0) {
              voiceFailures -= 1;
              throw "Voice listing unavailable.";
            }
            if (activeScenario.delayedTtsVoices)
              return new Promise((resolve) => voiceWaiters.push(resolve));
            return activeScenario.ttsVoices ?? [];
          case "get_available_tts_voices":
            return activeScenario.ttsVoices ?? [];
          case "get_available_tts_packs":
            return [];
          case "list_tts_voice_profiles":
            if (ttsProfileFailures > 0) {
              ttsProfileFailures -= 1;
              throw "Voice profiles unavailable.";
            }
            return [];
          case "list_tts_voice_presets":
            return structuredClone(state.ttsPresets);
          case "materialize_tts_catalog_voice": {
            if (materializationFailures > 0) {
              materializationFailures -= 1;
              throw "Could not save that catalog voice.";
            }
            const selection = args.selection as Record<string, unknown>;
            const fixture = activeScenario.catalogMaterializationResult;
            if (
              !fixture ||
              selection.provider_id !== fixture.provider_id ||
              selection.model_id !== fixture.model_id ||
              (selection.voice_id ?? null) !== (fixture.voice_id ?? null)
            )
              throw "No native materialization result was configured for that catalog selection.";
            if (activeScenario.delayedTtsMaterialization)
              await new Promise<void>((resolve) =>
                pendingMaterializations.push(resolve),
              );
            const existing = state.ttsPresets.find(
              (preset) => preset.id === fixture.id,
            );
            if (existing) return structuredClone(existing);
            state.ttsPresets.push(structuredClone(fixture));
            state.settings.tts_voice_presets = structuredClone(
              state.ttsPresets,
            );
            emit("settings-snapshot", {
              revision: ++settingsRevision,
              settings: structuredClone(state.settings),
            });
            return structuredClone(fixture);
          }
          case "update_default_tts_voice": {
            const current = voiceSnapshot();
            if (JSON.stringify(current) !== JSON.stringify(args.expected))
              throw "The default voice changed while voices were loading. Try again.";
            const voice = {
              id: current.voice.id,
              ...(args.input as TtsVoicePresetInput),
            } as TtsVoicePreset;
            if (current.selection.kind === "preset") {
              const index = state.ttsPresets.findIndex(
                (p) => p.id === current.selection.preset_id,
              );
              state.ttsPresets[index] = voice;
              state.settings.tts_voice_presets = structuredClone(
                state.ttsPresets,
              );
            } else
              state.settings.tts_voice_selection = {
                kind: "configured",
                voice,
              };
            emit("settings-snapshot", {
              revision: ++settingsRevision,
              settings: structuredClone(state.settings),
            });
            return voiceSnapshot();
          }
          case "set_active_tts_voice_preset": {
            if (activationFailures > 0) {
              activationFailures -= 1;
              throw "Could not select that saved voice. Try again.";
            }
            const preset = state.ttsPresets.find(
              (preset) => preset.id === args.presetId,
            );
            if (!preset) throw "Unknown voice preset";
            state.settings.tts_voice_selection = {
              kind: "preset",
              preset_id: preset.id,
            };
            emit("settings-snapshot", {
              revision: ++settingsRevision,
              settings: structuredClone(state.settings),
            });
            return structuredClone(preset);
          }
          case "set_tts_platform_selection": {
            const model = activeScenario.modelOverview?.tts.models.find(
              (model) =>
                model.provider_id === args.providerId &&
                model.id === args.modelId,
            );
            if (!model) throw "Unknown canonical TTS model";
            if (!activeScenario.delayedTtsSelection)
              return selectNativeModel(model);
            const artifact = `${model.provider_id}:${model.id}`;
            pendingTtsSelection = { artifact, cancelled: false };
            model.readiness_status = "preparing";
            emit("artifact-download-progress", {
              domain: "tts",
              artifact_id: artifact,
              phase: "preparing",
              percentage: 0,
              downloaded_bytes: 0,
              total_bytes: null,
            });
            return await new Promise<null>((resolve, reject) => {
              finishTtsSelection = (outcome = "success") => {
                finishTtsSelection = null;
                const cancelled =
                  pendingTtsSelection?.cancelled || outcome === "cancelled";
                pendingTtsSelection = null;
                if (cancelled || outcome === "failed") {
                  model.readiness_status = cancelled ? "installed" : "failed";
                  model.runnable = false;
                  const error = cancelled
                    ? "Speech model preparation was cancelled after native drain."
                    : "The speech worker failed to load. Your saved selection was kept.";
                  emit("artifact-download-progress", {
                    domain: "tts",
                    artifact_id: artifact,
                    phase: cancelled ? "cancelled" : "failed",
                    error,
                    percentage: 0,
                    downloaded_bytes: 0,
                    total_bytes: null,
                  });
                  reject(error);
                } else {
                  for (const entry of activeScenario.modelOverview?.tts
                    .models ?? []) {
                    entry.selected = entry === model;
                  }
                  model.readiness_status = "ready";
                  model.runnable = true;
                  model.active = false;
                  const result = selectNativeModel(model);
                  emit("artifact-download-progress", {
                    domain: "tts",
                    artifact_id: artifact,
                    phase: "complete",
                    percentage: 100,
                    downloaded_bytes: 0,
                    total_bytes: null,
                  });
                  resolve(result);
                }
              };
            });
          }
          case "install_tts_model":
          case "remove_tts_model":
          case "preview_tts_voice_preset_draft":
            return null;
          case "get_available_models":
            return structuredClone(state.models);
          case "check_ollama_status":
            return structuredClone(
              activeScenario.ollamaStatus ?? {
                installed: false,
                setup_download_bytes: 174796615,
                running: false,
                models: [],
                can_install: true,
                can_start: false,
                local_only: true,
                issue: "The configured Ollama server is not reachable.",
              },
            );
          case "get_recommended_ollama_models":
            return [];
          case "get_current_model":
            return (state.settings.selected_model as string) || "";
          case "has_any_models_available":
            return activeScenario.hasAnyModels;
          case "set_active_model":
            if (activeScenario.delayedSttSelection) {
              await new Promise<void>((resolve) => {
                finishSttSelection = resolve;
              });
            }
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
          case "get_post_process_configuration": {
            if ((activeScenario.providerConfigurationFailures ?? 0) > 0) {
              activeScenario.providerConfigurationFailures!--;
              throw "Native configuration status unavailable";
            }
            const input = args.input as PostProcessConfigurationInput;
            return input.providers.map(
              (provider): PostProcessProviderConfiguration => {
                const fixture = activeScenario.providerConfigurations?.find(
                  (row) => row.provider_id === provider.id,
                );
                if (fixture) return structuredClone(fixture);
                const system = provider.id === "apple_intelligence";
                const model =
                  input.models[provider.id] ??
                  (system ? "Apple Intelligence" : "");
                const issues =
                  system && !activeScenario.appleAvailable
                    ? [
                        "Requires a supported Mac with Apple Intelligence enabled and available.",
                      ]
                    : [];
                return {
                  provider_id: provider.id,
                  model_id: model,
                  default_model_id: system ? "Apple Intelligence" : "",
                  builtin_system: system,
                  local_only: system,
                  requires_api_key: provider.id === "openai",
                  missing_api_key: false,
                  can_list_models: issues.length === 0,
                  listing_issues: issues,
                  can_select: !!model && issues.length === 0,
                  readiness: {
                    state: !model
                      ? "missing"
                      : issues.length
                        ? "blocked"
                        : system
                          ? "ready"
                          : "installed",
                    issues: !model
                      ? [
                          "Select a model for this provider in Settings → Models & AI.",
                        ]
                      : issues,
                    active: false,
                  },
                };
              },
            );
          }
          case "set_post_process_model": {
            (state.settings.post_process_models as Record<string, string>)[
              args.providerId as string
            ] = args.model as string;
            emit("settings-snapshot", {
              revision: ++settingsRevision,
              settings: structuredClone(state.settings),
            });
            return null;
          }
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
            return readerOperation("copy", {
              outcome: "copied",
              copied: true,
              submitted: false,
              message: null,
            });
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
            if (state.readerListFailures > 0) {
              state.readerListFailures -= 1;
              throw new Error("Reader archive is temporarily unavailable.");
            }
            return state.readerDocuments.map((row) => ({ ...row }));
          case "remove_reader_document": {
            await readerRemoveGate;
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
            return activeScenario.providerModelList ?? [];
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
    await expect(confirm).toBeEnabled();
    await expect(
      page.getByRole("button", { name: "Cancel remove document", exact: true }),
    ).toBeEnabled();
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
          window.localStorage.getItem("voxjot:reader-document-library:v2"),
        ),
      )
      .toBeNull();
  });

  test("Reader retains all native documents after opening beyond the old browser limit", async ({
    page,
  }) => {
    const documents = Array.from({ length: 80 }, (_, i) => ({
      ...storedReaderDocument,
      id: `reader-${i}`,
      name: `book-${i}.txt`,
      path: `/books/book-${i}.txt`,
    }));
    await bootApp(page, { readerDocuments: documents });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await expect(
      page.getByRole("button", { name: /book-\d+\.txt/ }),
    ).toHaveCount(80);
    await page.getByRole("button", { name: /book-70\.txt/ }).click();
    await expect(page.getByTestId("reader-document-view")).toHaveAttribute(
      "data-document-id",
      "reader-70",
    );
    await page.getByRole("button", { name: "Document", exact: true }).click();
    await expect(
      page.getByRole("button", { name: /book-\d+\.txt/ }),
    ).toHaveCount(80);
    expect(
      await page.evaluate(() =>
        window.localStorage.getItem("voxjot:reader-document-library:v2"),
      ),
    ).toBeNull();
  });

  test("Reader library failures stay visible and permit keyboard retry", async ({
    page,
  }) => {
    await bootApp(page, {
      readerDocuments: [storedReaderDocument],
      readerListFailures: 2,
    });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await expect(page.getByRole("alert")).toContainText(
      "Reader archive is temporarily unavailable.",
    );
    await page
      .getByRole("button", { name: "Retry library", exact: true })
      .press("Enter");
    await expect(
      page.getByRole("button", { name: /research\.pdf/ }),
    ).toBeVisible();
    await expect(page.getByRole("alert")).toHaveCount(0);
  });

  test("Reader late opens cannot replace a newer document", async ({
    page,
  }) => {
    const newer = {
      ...storedReaderDocument,
      id: "newer",
      name: "newer.txt",
      path: "/books/newer.txt",
    };
    await bootApp(page, {
      readerDocuments: [storedReaderDocument, newer],
      delayedReaderOpen: true,
    });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await page.getByRole("button", { name: /research\.pdf/ }).click();
    await page.getByRole("button", { name: "Document", exact: true }).click();
    await page.getByRole("button", { name: /newer\.txt/ }).click();
    const viewer = page.getByTestId("reader-document-view");
    await expect(viewer).toHaveAttribute("data-document-id", "newer");
    await expect(viewer).toContainText("newer.txt");
    await expect
      .poll(async () =>
        page.evaluate(() =>
          window.__voxJotCommandCalls.some(
            (call) =>
              call.cmd === "close_reader_visit" &&
              call.args.visit === "reader-visit-1",
          ),
        ),
      )
      .toBe(true);
    await page.evaluate(() => window.__voxJotFinishReaderOpen());
    await expect(viewer).toHaveAttribute("data-document-id", "newer");
    await expect(viewer).toContainText("newer.txt");
  });

  for (const leave of ["replace", "unmount"] as const) {
    test(`Reader closes a late opening reservation after ${leave} without starting extraction`, async ({
      page,
    }) => {
      const newer = {
        ...storedReaderDocument,
        id: "newer",
        name: "newer.txt",
        path: "/books/newer.txt",
      };
      await bootApp(page, {
        readerDocuments: [storedReaderDocument, newer],
        readerDelayedOperations: ["reserve"],
      });
      await page.getByRole("button", { name: "Reader", exact: true }).click();
      await page.getByRole("button", { name: /research\.pdf/ }).click();
      await expect.poll(() => callCount(page, "reserve_reader_visit")).toBe(1);
      expect(await callCount(page, "read_reader_document")).toBe(0);
      if (leave === "replace") {
        await page
          .getByRole("button", { name: "Document", exact: true })
          .click();
        await page.getByRole("button", { name: /newer\.txt/ }).click();
        await expect(page.getByTestId("reader-document-view")).toHaveAttribute(
          "data-document-id",
          "newer",
        );
      } else
        await page.getByRole("button", { name: "Home", exact: true }).click();
      await page.evaluate(() =>
        window.__voxJotFinishReaderOperation("reserve"),
      );
      await expect
        .poll(async () =>
          page.evaluate(() =>
            window.__voxJotCommandCalls.some(
              (call) =>
                call.cmd === "close_reader_visit" &&
                call.args.visit === "reader-visit-1",
            ),
          ),
        )
        .toBe(true);
      expect(await callCount(page, "read_reader_document")).toBe(
        leave === "replace" ? 1 : 0,
      );
      if (leave === "replace") {
        await expect(page.getByTestId("reader-document-view")).toHaveAttribute(
          "data-document-id",
          "newer",
        );
        await expect(page.getByRole("alert")).toHaveCount(0);
      } else
        await expect(page.getByTestId("reader-document-view")).toHaveCount(0);
    });
  }

  test("Reader unmount cancels an already admitted opening before its result arrives", async ({
    page,
  }) => {
    await bootApp(page, {
      readerDocuments: [storedReaderDocument],
      delayedReaderOpen: true,
    });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await page.getByRole("button", { name: /research\.pdf/ }).click();
    await expect.poll(() => callCount(page, "read_reader_document")).toBe(1);
    await page.getByRole("button", { name: "Home", exact: true }).click();
    await expect
      .poll(async () =>
        page.evaluate(() =>
          window.__voxJotCommandCalls.some(
            (call) =>
              call.cmd === "close_reader_visit" &&
              call.args.visit === "reader-visit-1",
          ),
        ),
      )
      .toBe(true);
    await page.evaluate(() => window.__voxJotFinishReaderOpen());
    await expect(page.getByTestId("reader-document-view")).toHaveCount(0);
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await page.getByRole("button", { name: /research\.pdf/ }).click();
    await expect(page.getByTestId("reader-document-view")).toHaveAttribute(
      "data-document-id",
      storedReaderDocument.id,
    );
    await expect(page.getByRole("alert")).toHaveCount(0);
  });

  test("Reader removal completion preserves a newer open and its viewer", async ({
    page,
  }) => {
    const newer = {
      ...storedReaderDocument,
      id: "newer",
      name: "newer.txt",
      path: "/books/newer.txt",
    };
    await bootApp(page, {
      readerDocuments: [storedReaderDocument, newer],
      delayedReaderRemove: true,
    });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await page.getByRole("button", { name: /research\.pdf/ }).click();
    await expect(page.getByTestId("reader-document-view")).toHaveAttribute(
      "data-document-id",
      storedReaderDocument.id,
    );
    await page.getByRole("button", { name: "Document", exact: true }).click();
    const card = page
      .getByRole("button", { name: /research\.pdf/ })
      .locator("..");
    await card
      .getByRole("button", { name: "Remove document", exact: true })
      .click();
    const confirm = card.getByRole("button", {
      name: "Confirm remove document",
      exact: true,
    });
    await confirm.click();
    await expect(confirm).toBeDisabled();
    await expect(confirm).toHaveAttribute("aria-busy", "true");
    await expect(
      card.getByRole("button", { name: "Cancel remove document", exact: true }),
    ).toBeDisabled();
    await page.getByRole("button", { name: /newer\.txt/ }).click();
    await expect(page.getByTestId("reader-document-view")).toHaveAttribute(
      "data-document-id",
      "newer",
    );
    await page.evaluate(() => window.__voxJotFinishReaderRemove());
    await expect(page.getByTestId("reader-document-view")).toHaveAttribute(
      "data-document-id",
      "newer",
    );
    await expect(page.getByTestId("reader-document-view")).toContainText(
      "newer.txt",
    );
    await page.getByRole("button", { name: "Document", exact: true }).click();
    await expect(
      page.getByRole("button", { name: /research\.pdf/ }),
    ).toHaveCount(0);
    await expect(
      page.getByRole("button", { name: /newer\.txt/ }),
    ).toBeVisible();
  });

  test("Reader deletion fences a pending open of that same document", async ({
    page,
  }) => {
    await bootApp(page, {
      readerDocuments: [storedReaderDocument],
      delayedReaderOpen: true,
    });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await page.getByRole("button", { name: /research\.pdf/ }).click();
    await page.getByRole("button", { name: "Document", exact: true }).click();
    await page
      .getByRole("button", { name: "Remove document", exact: true })
      .click();
    await page
      .getByRole("button", { name: "Confirm remove document", exact: true })
      .click();
    await expect(page.getByText("No documents yet.")).toBeVisible();
    await page.evaluate(() => window.__voxJotFinishReaderOpen());
    await page.getByRole("button", { name: "Viewer", exact: true }).click();
    await expect(page.getByTestId("reader-document-view")).not.toHaveAttribute(
      "data-document-id",
      storedReaderDocument.id,
    );
    await expect(page.locator(".reader-docked-player")).toHaveCount(0);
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
      page
        .getByText(/Requires a supported Mac with Apple Intelligence enabled/i)
        .first(),
    ).toBeVisible({ timeout: 15_000 });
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
  selected: false,
  can_select: false,
  can_prepare: true,
  readiness_status: "missing",
  readiness_issues: [],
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

test("a selected Refine provider still exposes its missing-credential flow with keyboard access", async ({
  page,
}) => {
  await openRefineInstallation(page, {
    refineModels: [
      {
        ...refineFixture,
        title: "Configured Cloud Model",
        source_kind: "managed_provider",
        can_prepare: false,
        runtime_provider_id: "openai",
        runtime_model_id: "configured-cloud-model",
        runtime_label: "OpenAI runtime",
        selected: true,
        requires_api_key: true,
        installed: true,
        downloadable: false,
        readiness_status: "blocked",
        readiness_issues: [
          "Add an API key for OpenAI before using this model.",
        ],
      },
    ],
  });
  const api = page.getByRole("button", { name: /API key required/ });
  await expect(api).toBeVisible();
  await api.focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("dialog")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await expect(api).toBeFocused();
  await expect(page.getByText("Selected", { exact: true })).toBeVisible();
  await expect(page.getByText("Blocked", { exact: true })).toBeVisible();
  await expect(
    page.getByText("Add an API key for OpenAI before using this model.", {
      exact: true,
    }),
  ).toBeVisible();
});

test("a configured Refine provider can be selected by keyboard without claiming runtime readiness", async ({
  page,
}) => {
  await openRefineInstallation(page, {
    refineModels: [
      {
        ...refineFixture,
        title: "Configured Cloud Model",
        source_kind: "managed_provider",
        can_prepare: false,
        runtime_provider_id: "openai",
        runtime_model_id: "configured-cloud-model",
        runtime_label: "OpenAI runtime",
        installed: true,
        can_select: true,
        downloadable: false,
        readiness_status: "installed",
      },
    ],
  });
  const choice = page.getByRole("button", {
    name: /^Configured Cloud Model Configured/,
  });
  await expect(page.getByText("Configured", { exact: true })).toBeVisible();
  await choice.focus();
  await page.keyboard.press("Enter");
  await expect(page.getByText("Selected", { exact: true })).toBeVisible();
  await expect(page.getByText("Configured", { exact: true })).toBeVisible();
  await expect(page.getByText("Ready", { exact: true })).toHaveCount(0);
  const calls = await page.evaluate(() => window.__voxJotCommandCalls);
  expect(
    calls.filter((call) => call.cmd === "set_refine_model_selection"),
  ).toHaveLength(1);
  expect(
    calls.filter((call) => call.cmd === "install_refine_model"),
  ).toHaveLength(0);
});

test("a blocked Refine provider keeps the selected model and visible recovery reason", async ({
  page,
}) => {
  await openRefineInstallation(page, {
    refineModels: [
      {
        ...refineFixture,
        title: "Blocked Cloud Model",
        source_kind: "managed_provider",
        can_prepare: false,
        runtime_provider_id: "custom",
        runtime_model_id: "configured-cloud-model",
        installed: true,
        selected: true,
        can_select: false,
        downloadable: false,
        readiness_status: "blocked",
        readiness_issues: [
          "Local privacy mode requires a local post-processing provider.",
        ],
      },
    ],
  });
  await expect(page.getByText("Selected", { exact: true })).toBeVisible();
  await expect(page.getByText("Blocked", { exact: true })).toBeVisible();
  await expect(
    page.getByText(
      "Local privacy mode requires a local post-processing provider.",
      { exact: true },
    ),
  ).toBeVisible();
  await expect(
    page.getByRole("button", { name: /^Blocked Cloud Model/ }),
  ).toHaveCount(0);
  await expect(page.getByText("Ready", { exact: true })).toHaveCount(0);
});

test("a selected local model with a missing runtime retains its managed setup action", async ({
  page,
}) => {
  await openRefineInstallation(page, {
    refineLocalRuntimeInstalled: false,
    refineStage: "installing_runtime",
    refineModels: [
      {
        ...refineFixture,
        installed: true,
        selected: true,
        can_select: false,
        downloadable: true,
        readiness_status: "installed",
      },
    ],
  });
  const setup = page.getByRole("button", { name: "Set Up & Use", exact: true });
  await expect(setup).toBeVisible();
  await setup.focus();
  await page.keyboard.press("Enter");
  await expect(
    page.getByRole("button", {
      name: "Cancel Tiny Refine download",
      exact: true,
    }),
  ).toBeVisible();
  await page.evaluate(() => window.__voxJotFinishRefineInstall());
  await expect(
    page.getByRole("button", { name: "Select Tiny Refine", exact: true }),
  ).toHaveAttribute("aria-disabled", "true");
  await expect(
    page.getByRole("button", { name: "Set Up & Use", exact: true }),
  ).toHaveCount(0);
});

test("Refine selection stays separate from actual preparation, failure and retry", async ({
  page,
}) => {
  await openRefineInstallation(page, {
    delayedRefineSelection: true,
    refineModels: [
      {
        ...refineFixture,
        installed: true,
        selected: true,
        can_select: true,
        downloadable: false,
        readiness_status: "installed",
      },
    ],
  });
  const select = page.getByRole("button", {
    name: "Select Tiny Refine",
    exact: true,
  });
  const metadataCalls = await page.evaluate(
    () =>
      window.__voxJotCommandCalls.filter(
        (c) => c.cmd === "get_refine_model_catalog",
      ).length,
  );
  const card = select.locator(
    "xpath=ancestor::div[contains(@class,'rounded-xl')][1]",
  );
  await expect(select).toBeVisible();
  expect((await select.boundingBox())!.height).toBeGreaterThanOrEqual(44);
  await expect(card.getByText("Ready", { exact: true })).toHaveCount(0);
  await select.focus();
  await page.keyboard.press("Enter");
  await expect(select).toBeFocused();
  await expect(select).toHaveAttribute("aria-disabled", "true");
  await page.keyboard.press("Enter");
  expect(
    await page.evaluate(
      () =>
        window.__voxJotCommandCalls.filter(
          (c) => c.cmd === "set_refine_model_selection",
        ).length,
    ),
  ).toBe(1);
  await page.evaluate(() => window.__voxJotFinishRefineSelection("failed"));
  await expect(
    page.getByText("Local model preparation failed.", { exact: true }).first(),
  ).toBeVisible();
  await expect(select).toBeFocused();
  await expect(select).toHaveAttribute("aria-disabled", "false");
  await page.keyboard.press("Enter");
  await page.evaluate(() => window.__voxJotFinishRefineSelection());
  await expect(card.getByText("Ready", { exact: true })).toBeVisible();
  await expect(select).toBeFocused();
  await expect(select).toHaveAttribute("aria-disabled", "true");
  await page.evaluate(() => window.__voxJotSetRefineReadiness("installed"));
  await expect(card.getByText("Ready", { exact: true })).toHaveCount(0);
  await expect(select).toHaveAttribute("aria-disabled", "false");
  await page.evaluate(() =>
    window.__voxJotSetRefineReadiness("refresh_failed"),
  );
  await expect(page.getByRole("alert")).toContainText(
    "Refine readiness snapshot unavailable",
  );
  await expect(card.getByText("Ready", { exact: true })).toHaveCount(0);
  await page.evaluate(() => window.__voxJotSetRefineReadiness("ready", false));
  const retry = page.getByRole("button", {
    name: "Retry model status",
    exact: true,
  });
  await retry.focus();
  await page.keyboard.press("Enter");
  await expect(card.getByText("Ready", { exact: true })).toBeVisible();
  expect(
    await page.evaluate(
      () =>
        window.__voxJotCommandCalls.filter(
          (c) => c.cmd === "get_refine_model_catalog",
        ).length,
    ),
  ).toBe(metadataCalls);
});

for (const outcome of ["success", "failed"] as const) {
  test(`Refine ignores superseded catalog ${outcome} after a newer native readiness snapshot`, async ({
    page,
  }) => {
    await openRefineInstallation(page, {
      refineModels: [
        {
          ...refineFixture,
          installed: true,
          can_select: true,
          downloadable: false,
          readiness_status: "installed",
        },
      ],
    });
    await expect(
      page.getByRole("button", { name: "Select Tiny Refine", exact: true }),
    ).toBeVisible();
    const before = await page.evaluate(
      () =>
        window.__voxJotCommandCalls.filter(
          (c) => c.cmd === "get_refine_model_catalog",
        ).length,
    );
    await page.evaluate(() => {
      window.__voxJotDelayNextRefineCatalog();
      window.__voxJotEmit("external-model-storage-changed", {});
    });
    await expect
      .poll(() =>
        page.evaluate(
          () =>
            window.__voxJotCommandCalls.filter(
              (c) => c.cmd === "get_refine_model_catalog",
            ).length,
        ),
      )
      .toBeGreaterThan(before);
    const card = page
      .getByRole("button", { name: "Select Tiny Refine", exact: true })
      .locator("xpath=ancestor::div[contains(@class,'rounded-xl')][1]");
    await page.evaluate(() => {
      window.__voxJotSetRefineReadiness("ready", false);
      window.__voxJotEmit("external-model-storage-changed", {});
    });
    await expect(card.getByText("Ready", { exact: true })).toBeVisible();
    await page.evaluate(
      (value) => window.__voxJotFinishRefineCatalog(value),
      outcome,
    );
    await expect(card.getByText("Ready", { exact: true })).toBeVisible();
    await expect(
      page.getByText("Superseded Refine snapshot unavailable", { exact: true }),
    ).toHaveCount(0);
  });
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

function sttCatalogFixture(
  state: ModelReadinessState = "installed",
): ModelPlatformOverview {
  const fixture = voiceControlScenario(true).modelOverview!;
  const template = fixture.tts.models[0];
  fixture.stt = {
    providers: [
      {
        ...fixture.tts.providers[0],
        id: "stt_parakeet",
        domain: "stt",
        label: "Parakeet",
      },
    ],
    models: [
      {
        ...template,
        id: downloadedModel.id,
        label: downloadedModel.name,
        provider_id: "stt_parakeet",
        domain: "stt",
        selected: true,
        active: state === "ready",
        runnable: state === "ready",
        readiness_status: state,
        readiness_issues: [],
      },
    ],
  };
  fixture.tts = { providers: [], models: [] };
  fixture.selection.selected_stt_model_id = downloadedModel.id;
  fixture.selection.selected_stt_provider_id = "stt_parakeet";
  return fixture;
}

for (const unrelated of ["pending", "failed"] as const) {
  test(`STT catalog remains ready while the aggregate TTS query is ${unrelated}`, async ({
    page,
  }) => {
    await bootApp(page, {
      modelOverview: sttCatalogFixture("ready"),
      delayedPlatformOverview: unrelated === "pending",
      platformOverviewFailure: unrelated === "failed",
    });
    await page.getByRole("button", { name: "Model Hub", exact: true }).click();
    await page.goto("/src/detail/index.html?section=stt-models");
    await expect(page.getByText("Ready", { exact: true })).toBeVisible();
    const select = page.getByRole("button", {
      name: "Select Parakeet V3",
      exact: true,
    });
    await select.focus();
    await page.keyboard.press("Enter");
    await expect(select).toBeFocused();
    const queries = await page.evaluate(() =>
      window.__voxJotCommandCalls.filter(
        (call) =>
          call.cmd === "get_model_catalog" ||
          call.cmd === "get_model_platform_overview",
      ),
    );
    expect(queries.length).toBeGreaterThan(0);
    expect(
      queries.every(
        (call) =>
          call.cmd === "get_model_catalog" && call.args.domain === "stt",
      ),
    ).toBe(true);
    await expect(page.getByRole("alert")).toHaveCount(0);
  });
}

test("STT readiness follows native preparation and failure with keyboard selection and retry", async ({
  page,
}) => {
  const fixture = sttCatalogFixture();
  await bootApp(page, {
    modelOverview: fixture,
    delayedSttSelection: true,
    platformOverviewFailure: true,
  });
  await page.getByRole("button", { name: "Model Hub", exact: true }).click();
  await page.goto("/src/detail/index.html?section=stt-models");
  const select = page.getByRole("button", {
    name: "Select Parakeet V3",
    exact: true,
  });
  await expect(select).toBeVisible();
  await expect(page.getByText("Downloaded", { exact: true })).toBeVisible();
  await expect(page.getByText("Selected", { exact: true })).toHaveCount(2);
  await expect(page.getByText("Ready", { exact: true })).toHaveCount(0);
  await page.evaluate(() => window.__voxJotSetSttReadiness("preparing"));
  await expect(page.getByText("Preparing", { exact: true })).toBeVisible();
  await page.evaluate(() => window.__voxJotSetSttReadiness("ready"));
  await expect(page.getByText("Ready", { exact: true })).toBeVisible();
  await expect(page.getByText("Active", { exact: true })).toBeVisible();
  await page.evaluate(() => window.__voxJotSetSttReadiness("failed"));
  await expect(page.getByRole("alert")).toContainText("Owned worker ended");
  await expect(page.getByText("Ready", { exact: true })).toHaveCount(0);
  await select.focus();
  await expect(select).toBeFocused();
  expect(
    await select.evaluate((element) => {
      const style = getComputedStyle(element);
      return (
        element.getBoundingClientRect().height >= 44 &&
        (style.outlineStyle !== "none" || style.boxShadow !== "none")
      );
    }),
  ).toBe(true);
  const before = await page.evaluate(
    () =>
      window.__voxJotCommandCalls.filter((c) => c.cmd === "set_active_model")
        .length,
  );
  await page.keyboard.press("Enter");
  await expect
    .poll(() =>
      page.evaluate(
        () =>
          window.__voxJotCommandCalls.filter(
            (c) => c.cmd === "set_active_model",
          ).length,
      ),
    )
    .toBe(before + 1);
  await expect(select).toHaveAttribute("aria-disabled", "true");
  await expect(select).toBeFocused();
  await page.keyboard.press("Enter");
  expect(
    await page.evaluate(
      () =>
        window.__voxJotCommandCalls.filter((c) => c.cmd === "set_active_model")
          .length,
    ),
  ).toBe(before + 1);
  await page.evaluate(() => window.__voxJotFinishSttSelection());
  await expect(select).not.toHaveAttribute("aria-disabled", "true");
  await expect(select).toBeFocused();
  await page.evaluate(() => window.__voxJotSetSttReadiness("refresh_failed"));
  await expect(page.getByRole("alert")).toContainText(
    "Readiness snapshot unavailable",
  );
  await expect(select).toBeEnabled();
  await page.evaluate(() => window.__voxJotSetSttReadiness("installed", false));
  // Explicit retry can recover a failed snapshot without changing selection.
  const retry = page.getByRole("button", { name: "Retry", exact: true });
  await expect(retry).toBeVisible();
  await retry.focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("alert")).toHaveCount(0);
  await expect(page.getByText("Downloaded", { exact: true })).toBeVisible();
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
      tts_voice_selection: { kind: "preset", preset_id: preset.id },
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
  await bootApp(page, {
    ...voiceControlScenario(false),
    platformOverviewFailure: true,
  });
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
  await bootApp(page, {
    ...voiceControlScenario(true),
    delayedPlatformOverview: true,
  });
  await openVoiceTuning(page);
  await expect(page.getByRole("slider")).toHaveCount(0);
  await expect(page.locator("main textarea")).toHaveCount(0);
  await expect(
    page.getByRole("button", { name: "Preview current tuning", exact: true }),
  ).toBeVisible();
  const queries = await page.evaluate(() =>
    window.__voxJotCommandCalls.filter(
      (call) =>
        call.cmd === "get_model_catalog" ||
        call.cmd === "get_model_platform_overview",
    ),
  );
  expect(queries.length).toBeGreaterThan(0);
  expect(
    queries.every(
      (call) => call.cmd === "get_model_catalog" && call.args.domain === "tts",
    ),
  ).toBe(true);
});

for (const readiness of ["installed", "failed"] as const) {
  test(`MLX TTS ${readiness} stays selectable without inventing readiness or activity`, async ({
    page,
  }) => {
    const scenario = voiceControlScenario(false);
    const model = scenario.modelOverview!.tts.models[0];
    model.active = false;
    model.runnable = false;
    model.readiness_status = readiness;
    model.readiness_issues =
      readiness === "failed"
        ? ["The owned speech model failed to prepare. Retry selection."]
        : [];
    scenario.modelOverview!.selection.active_tts_provider_id = null;
    scenario.modelOverview!.selection.active_tts_model_id = null;
    await bootApp(page, scenario);
    await page.getByRole("button", { name: "Model Hub", exact: true }).click();
    await page.goto("/src/detail/index.html?section=model-hub");
    await page.getByRole("tab", { name: "Voices (TTS)", exact: true }).click();
    const card = page.locator(".tts-model-card").filter({
      has: page.getByRole("heading", { name: model.label, exact: true }),
    });
    await expect(card).toBeVisible();
    await expect(card.getByText("Selected", { exact: true })).toBeVisible();
    await expect(
      card.getByText(
        readiness === "installed" ? "Installed" : "Preparation failed",
        { exact: true },
      ),
    ).toBeVisible();
    await expect(card.getByText("Ready", { exact: true })).toHaveCount(0);
    await expect(card.getByText("Active", { exact: true })).toHaveCount(0);
    if (readiness === "failed")
      await expect(
        card.getByText(model.readiness_issues[0], { exact: true }),
      ).toBeVisible();
    const select = card.getByRole("button", {
      name: `${readiness === "failed" ? "Retry" : "Select"} ${model.label}`,
      exact: true,
    });
    await select.focus();
    await expect(select).toBeFocused();
    await expect(select).toHaveCSS("min-height", "44px");
    await page.keyboard.press("Enter");
    await expect
      .poll(() =>
        page.evaluate(
          () =>
            window.__voxJotCommandCalls.filter(
              (call) => call.cmd === "set_tts_platform_selection",
            ).length,
        ),
      )
      .toBe(1);
    const selection = await page.evaluate(
      () =>
        window.__voxJotCommandCalls.find(
          (call) => call.cmd === "set_tts_platform_selection",
        )?.args,
    );
    expect(selection).toMatchObject({
      providerId: model.provider_id,
      modelId: model.id,
    });
  });
}

test("installed MLX speech remains available for canonical preset tuning and preview", async ({
  page,
}) => {
  const scenario = voiceControlScenario(false);
  const model = scenario.modelOverview!.tts.models[0];
  model.active = false;
  model.runnable = false;
  model.readiness_status = "installed";
  await bootApp(page, scenario);
  await openVoiceTuning(page);
  await expect(
    page.getByRole("slider", { name: "Exaggeration", exact: true }),
  ).toBeVisible();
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
    provider_id: model.provider_id,
    model_id: model.id,
  });
  expect(
    await page.evaluate(
      () =>
        window.__voxJotCommandCalls.filter(
          (call) => call.cmd === "prepare_sidecar_engine",
        ).length,
    ),
  ).toBe(0);
});

for (const readiness of ["preparing", "ready"] as const) {
  test(`MLX TTS ${readiness} keeps status visible and suppresses duplicate selection`, async ({
    page,
  }) => {
    const scenario = voiceControlScenario(false);
    const model = scenario.modelOverview!.tts.models[0];
    model.readiness_status = readiness;
    model.runnable = readiness === "ready";
    model.active = readiness === "ready";
    await bootApp(page, scenario);
    await page.getByRole("button", { name: "Model Hub", exact: true }).click();
    await page.goto("/src/detail/index.html?section=model-hub");
    await page.getByRole("tab", { name: "Voices (TTS)", exact: true }).click();
    const card = page.locator(".tts-model-card").filter({
      has: page.getByRole("heading", { name: model.label, exact: true }),
    });
    await expect(card.getByText("Selected", { exact: true })).toBeVisible();
    await expect(
      card.getByText(readiness === "ready" ? "Ready" : "Preparing", {
        exact: true,
      }),
    ).toBeVisible();
    if (readiness === "ready")
      await expect(card.getByText("Active", { exact: true })).toBeVisible();
    const select = card.getByRole("button", {
      name: `Select ${model.label}`,
      exact: true,
    });
    await select.focus();
    await expect(select).toBeFocused();
    await expect(select).toHaveAttribute("aria-disabled", "true");
    await page.keyboard.press("Enter");
    expect(
      await page.evaluate(
        () =>
          window.__voxJotCommandCalls.filter(
            (call) => call.cmd === "set_tts_platform_selection",
          ).length,
      ),
    ).toBe(0);
  });
}

test("provider setup lists models before selection and preserves anonymous custom configuration", async ({
  page,
}) => {
  await bootApp(page, {
    providerModelList: ["new-custom-model"],
    settings: {
      post_process_enabled: true,
      post_process_provider_id: "custom",
      post_process_providers: baseProviders.map((provider) =>
        provider.id === "custom"
          ? { ...provider, base_url: "https://example.invalid/v1" }
          : provider,
      ),
    },
  });
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("button", { name: "Models & AI", exact: true }).click();
  await expect(page.getByText("Not required", { exact: true })).toBeVisible();
  await expect(
    page.getByText(/Select a model for this provider/).first(),
  ).toBeVisible();
  const refresh = page.getByRole("button", {
    name: "Refresh models",
    exact: true,
  });
  await expect(refresh).toBeEnabled();
  await refresh.focus();
  await page.keyboard.press("Enter");
  const model = page
    .getByRole("combobox")
    .filter({ hasNot: page.getByRole("option") })
    .last();
  // Native-backed creatable select: open the normal model chooser and use the
  // fetched option rather than wiring a selection directly through the bridge.
  await model.click();
  await page.getByText("new-custom-model", { exact: true }).click();
  await expect(
    page.getByText(
      "Configured. Provider availability is checked when a request runs.",
    ),
  ).toBeVisible();
  const calls = await page.evaluate(() => window.__voxJotCommandCalls);
  expect(
    calls.some(
      (call) =>
        call.cmd === "set_post_process_model" &&
        call.args.model === "new-custom-model",
    ),
  ).toBe(true);
  expect(
    calls.filter((call) => call.cmd === "fetch_post_process_models"),
  ).toHaveLength(1);
});

test("provider status failure keeps setup editable and supports keyboard retry", async ({
  page,
}) => {
  await bootApp(page, {
    providerConfigurationFailures: 1,
    settings: { post_process_enabled: true },
  });
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("button", { name: "Models & AI", exact: true }).click();
  await expect(
    page.getByText("Native configuration status unavailable").first(),
  ).toBeVisible();
  const retry = page.getByRole("button", {
    name: "Retry provider status",
    exact: true,
  });
  await retry.focus();
  await page.keyboard.press("Enter");
  await expect(retry).toHaveCount(0);
  await expect(
    page.getByText(
      "Configured. Provider availability is checked when a request runs.",
    ),
  ).toBeVisible();
  const calls = await page.evaluate(() => window.__voxJotCommandCalls);
  expect(
    calls.filter((call) => call.cmd === "get_post_process_configuration"),
  ).toHaveLength(2);
  expect(
    calls.filter((call) => call.cmd === "fetch_post_process_models"),
  ).toHaveLength(0);
});

test("built-in model recovery uses the native default and shares status without recording probes", async ({
  page,
}) => {
  await bootApp(page, {
    settings: {
      post_process_enabled: true,
      post_process_provider_id: "apple_intelligence",
    },
  });
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("button", { name: "Models & AI", exact: true }).click();
  const recover = page.getByRole("button", {
    name: "Use built-in system model",
    exact: true,
  });
  await expect(recover).toBeVisible();
  await recover.focus();
  await page.keyboard.press("Enter");
  await expect(recover).toHaveCount(0);
  const before = await page.evaluate(
    () =>
      window.__voxJotCommandCalls.filter(
        (call) => call.cmd === "get_post_process_configuration",
      ).length,
  );
  await page.evaluate(() => window.__voxJotSetRecording(true));
  await expect(
    page.getByRole("button", {
      name: "Use built-in system model",
      exact: true,
    }),
  ).toHaveCount(0);
  const calls = await page.evaluate(() => window.__voxJotCommandCalls);
  expect(
    calls.filter((call) => call.cmd === "get_post_process_configuration"),
  ).toHaveLength(before);
  expect(
    calls.some((call) => call.cmd === "check_apple_intelligence_available"),
  ).toBe(false);
  expect(
    calls.some(
      (call) =>
        call.cmd === "set_post_process_model" &&
        call.args.model === "Apple Intelligence",
    ),
  ).toBe(true);
});

test("Output readiness exposes a native provider status error and keyboard retry", async ({
  page,
}) => {
  await bootApp(page, {
    providerConfigurationFailures: 1,
    settings: { post_process_enabled: true },
  });
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page
    .getByRole("button", { name: "Output & Paste", exact: true })
    .click();
  await expect(
    page.getByText("Native configuration status unavailable", { exact: true }),
  ).toBeVisible();
  const retry = page.getByRole("button", {
    name: "Retry provider status",
    exact: true,
  });
  await retry.focus();
  await page.keyboard.press("Enter");
  await expect(
    page.getByText(
      "Configured. Provider availability is checked when a request runs.",
      { exact: true },
    ),
  ).toBeVisible();
  await expect(retry).toHaveCount(0);
  const calls = await page.evaluate(() => window.__voxJotCommandCalls);
  expect(
    calls.filter((call) => call.cmd === "get_post_process_configuration"),
  ).toHaveLength(2);
  expect(
    calls.filter((call) => call.cmd === "fetch_post_process_models"),
  ).toHaveLength(0);
});

test("an empty discovered Ollama list cannot erase the saved model selection", async ({
  page,
}) => {
  await bootApp(page, {
    providerModelList: [],
    settings: {
      post_process_enabled: true,
      post_process_provider_id: "ollama",
      post_process_providers: [
        ...baseProviders,
        {
          id: "ollama",
          label: "Ollama",
          base_url: "http://127.0.0.1:11434/v1",
          allow_base_url_edit: false,
          models_endpoint: "/models",
          supports_structured_output: true,
        },
      ],
      post_process_models: { ollama: "saved-ollama-model" },
    },
  });
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("button", { name: "Models & AI", exact: true }).click();
  await expect
    .poll(() =>
      page.evaluate(
        () =>
          window.__voxJotCommandCalls.filter(
            (call) => call.cmd === "fetch_post_process_models",
          ).length,
      ),
    )
    .toBe(1);
  await expect(
    page.getByText("saved-ollama-model", { exact: true }),
  ).toBeVisible();
  const calls = await page.evaluate(() => window.__voxJotCommandCalls);
  expect(
    calls.filter((call) => call.cmd === "set_post_process_model"),
  ).toHaveLength(0);
});

test("a retained unavailable Ollama choice exposes keyboard retry without claiming runtime readiness", async ({
  page,
}) => {
  await openRefineInstallation(page, {
    delayedRefineSelection: true,
    refineModels: [
      {
        ...refineFixture,
        id: "saved:ollama:missing",
        title: "Saved Ollama choice",
        source_kind: "ollama",
        runtime_provider_id: "ollama",
        runtime_model_id: "missing",
        installed: false,
        selected: true,
        can_select: true,
        can_prepare: true,
        downloadable: false,
        readiness_status: "failed",
        readiness_issues: [
          "Ollama did not confirm loading this model. Your saved choice is retained.",
        ],
      },
    ],
  });
  const retry = page.getByRole("button", {
    name: "Select Saved Ollama choice",
    exact: true,
  });
  await expect(retry).toBeVisible();
  await expect(
    page.getByText("Your saved choice is retained.", { exact: false }).first(),
  ).toBeVisible();
  await retry.focus();
  await page.keyboard.press("Enter");
  await expect(
    page.getByRole("button", {
      name: "Cancel Saved Ollama choice preparation",
    }),
  ).toBeVisible();
  await page.evaluate(() => window.__voxJotFinishRefineSelection("failed"));
  await expect(retry).toHaveAttribute("aria-disabled", "false");
  await expect(retry).toBeFocused();
  await page.keyboard.press("Enter");
  await page.evaluate(() => window.__voxJotFinishRefineSelection());
  await expect(retry).toHaveAttribute("aria-disabled", "false");
  await expect(page.getByText("Ready", { exact: true })).toHaveCount(0);
  const calls = await page.evaluate(() => window.__voxJotCommandCalls);
  expect(
    calls.filter((row) => row.cmd === "set_refine_model_selection"),
  ).toHaveLength(2);
  expect(calls.some((row) => row.cmd === "set_post_process_model")).toBe(false);
});

test("LM Studio preparation cancellation waits for its result and retains the saved choice", async ({
  page,
}) => {
  await openRefineInstallation(page, {
    delayedRefineSelection: true,
    refineModels: [
      {
        ...refineFixture,
        id: "lmstudio:configured",
        title: "LM Studio choice",
        source_kind: "lm_studio",
        runtime_provider_id: "lmstudio",
        runtime_model_id: "configured",
        installed: true,
        selected: true,
        can_select: true,
        can_prepare: true,
        downloadable: false,
        readiness_status: "installed",
      },
    ],
  });
  const retry = page.getByRole("button", {
    name: "Select LM Studio choice",
    exact: true,
  });
  await retry.focus();
  await page.keyboard.press("Enter");
  const cancel = page.getByRole("button", {
    name: "Cancel LM Studio choice preparation",
    exact: true,
  });
  await expect(cancel).toBeVisible();
  await cancel.focus();
  await page.keyboard.press("Enter");
  await expect(
    page.getByRole("group", { name: "Cancel preparation?", exact: true }),
  ).toBeVisible();
  const confirm = page.getByRole("button", {
    name: "Cancel preparation",
    exact: true,
  });
  await confirm.focus();
  await page.keyboard.press("Enter");
  await expect(
    page.getByText("Cancelling preparation...", { exact: true }),
  ).toBeVisible();
  await expect(retry).toHaveAttribute("aria-disabled", "true");
  const calls = await page.evaluate(() => window.__voxJotCommandCalls);
  expect(
    calls.find((row) => row.cmd === "cancel_refine_model_install")?.args,
  ).toMatchObject({ providerId: "lmstudio", modelId: "configured" });
  await page.evaluate(() => window.__voxJotFinishRefineSelection("cancelled"));
  await expect(retry).toHaveAttribute("aria-disabled", "false");
  await expect(
    page
      .getByText("Model preparation cancelled. Saved choice retained.", {
        exact: true,
      })
      .first(),
  ).toBeVisible();
  await expect(page.getByText("Ready", { exact: true })).toHaveCount(0);
});

test("custom Ollama setup failures stay retryable without launching a local server", async ({
  page,
}) => {
  const issue =
    "Configured Ollama server rejected the credential (HTTP 401). Check credentials and retry.";
  await openRefineInstallation(page, {
    refineOllamaStatus: {
      installed: false,
      running: false,
      can_install: false,
      can_start: false,
      detail: issue,
    },
    refineModels: [
      {
        ...refineFixture,
        id: "ollama:custom:demo",
        title: "Custom Ollama Model",
        runtime_provider_id: "ollama",
        runtime_model_id: "demo",
        source_kind: "ollama",
        source_repo_id: null,
        source_file_name: null,
        runtime_label: "Configured Ollama",
        can_select: false,
      },
    ],
  });
  const retry = page.getByRole("button", {
    name: "Download & Use",
    exact: true,
  });
  await retry.focus();
  await page.keyboard.press("Enter");
  await expect(page.getByText(issue, { exact: true }).first()).toBeVisible();
  await expect(retry).toBeEnabled();
  await retry.focus();
  await page.keyboard.press("Enter");
  await expect(retry).toBeEnabled();
  const calls = await page.evaluate(() => window.__voxJotCommandCalls);
  expect(calls.filter((c) => c.cmd === "install_refine_model")).toHaveLength(2);
  expect(
    calls.filter(
      (c) => c.cmd === "install_ollama" || c.cmd === "start_ollama_serve",
    ),
  ).toHaveLength(0);
});

for (const needsRuntime of [false, true]) {
  test(`onboarding ${needsRuntime ? "installs its missing runtime and" : "uses its running runtime and"} selects Ollama through one guarded native intent`, async ({
    page,
  }) => {
    await bootApp(page, {
      models: [availableModel],
      hasAnyModels: false,
      sttStage: "installing",
      settings: { onboarding_completed: false },
      refineStage: needsRuntime ? "installing_runtime" : "downloading",
      ollamaStatus: {
        setup_download_bytes: needsRuntime ? 174796615 : 0,
        installed: !needsRuntime,
        running: !needsRuntime,
        models: [],
        can_install: needsRuntime,
        can_start: false,
        local_only: true,
        issue: null,
      },
      refineModels: [
        {
          ...refineFixture,
          id: "ollama:smollm2:135m",
          runtime_model_id: "smollm2:135m",
          title: "Small Refine",
          source_kind: "ollama",
          runtime_provider_id: "ollama",
          source_repo_id: null,
          source_file_name: null,
        },
      ],
    });
    await page.getByRole("button", { name: /Set up dictation/i }).click();
    await page.getByRole("button", { name: /^Continue$/i }).click();
    await page.getByRole("button", { name: /Continue setup/i }).click();
    await page.getByRole("button", { name: /Download Parakeet V3/ }).click();
    await page.evaluate(() => window.__voxJotFinishSttInstall("success"));
    await expect(
      page.getByRole("heading", { name: /Refine/i }).first(),
    ).toBeVisible();
    const setup = page.getByRole("button", {
      name: needsRuntime
        ? "Install local Refine engine"
        : "Set up Refine model",
      exact: true,
    });
    if (needsRuntime)
      await expect(
        page.getByText(
          "Local runtime download: 167 MiB. The model downloads separately.",
          { exact: true },
        ),
      ).toBeVisible();
    await setup.focus();
    await page.keyboard.press("Enter");
    if (needsRuntime)
      await expect(
        page
          .getByText("Preparing the app-managed local runtime…", {
            exact: true,
          })
          .first(),
      ).toBeVisible();
    await expect(
      page.getByRole("progressbar", {
        name: "Refine model download progress",
        exact: true,
      }),
    ).toHaveAttribute("aria-valuenow", "50");
    if (needsRuntime) {
      await page.evaluate(() => window.__voxJotFinishRefineInstall("failed"));
      await expect(page.getByRole("alert")).toBeVisible();
      expect(consoleErrors.get(page)).toEqual([
        "Failed to pull Ollama model: {modelName: smollm2:135m, error: Artifact digest does not match the publisher manifest.}",
      ]);
      // Account for the injected failure explicitly; the global gate still
      // rejects any further or unexpected console error during the retry.
      consoleErrors.set(page, []);
      await expect(setup).toBeFocused();
      await page.keyboard.press("Enter");
      await expect(
        page
          .getByText("Preparing the app-managed local runtime…", {
            exact: true,
          })
          .first(),
      ).toBeVisible();
    }
    await page.evaluate(() => window.__voxJotFinishRefineInstall());
    await expect(
      page.getByRole("progressbar", {
        name: "Refine model download progress",
        exact: true,
      }),
    ).toHaveCount(0);
    const calls = await page.evaluate(() => window.__voxJotCommandCalls);
    expect(calls.filter((c) => c.cmd === "install_refine_model")).toHaveLength(
      needsRuntime ? 2 : 1,
    );
    expect(
      calls.find((c) => c.cmd === "install_refine_model")?.args,
    ).toMatchObject({ providerId: "ollama", modelId: "smollm2:135m" });
    expect(
      calls.filter((c) =>
        [
          "pull_ollama_model",
          "set_refine_model_selection",
          "set_post_process_model",
          "install_ollama",
          "start_ollama_serve",
        ].includes(c.cmd),
      ),
    ).toHaveLength(0);
  });
}

for (const needsRuntime of [false, true]) {
  test(`onboarding confirms Refine ${needsRuntime ? "runtime" : "model"} cancellation and waits for the native result before retry`, async ({
    page,
  }) => {
    await bootApp(page, {
      models: [availableModel],
      hasAnyModels: false,
      sttStage: "installing",
      settings: { onboarding_completed: false },
      refineCancelFailures: 1,
      refineStage: needsRuntime ? "installing_runtime" : "downloading",
      ollamaStatus: {
        setup_download_bytes: needsRuntime ? 174796615 : 0,
        installed: !needsRuntime,
        running: !needsRuntime,
        models: [],
        can_install: needsRuntime,
        can_start: false,
        local_only: true,
        issue: null,
      },
      refineModels: [
        {
          ...refineFixture,
          id: "ollama:smollm2:135m",
          runtime_model_id: "smollm2:135m",
          title: "Small Refine",
          source_kind: "ollama",
          runtime_provider_id: "ollama",
          source_repo_id: null,
          source_file_name: null,
        },
      ],
    });
    await page.getByRole("button", { name: /Set up dictation/i }).click();
    await page.getByRole("button", { name: /^Continue$/i }).click();
    await page.getByRole("button", { name: /Continue setup/i }).click();
    await page.getByRole("button", { name: /Download Parakeet V3/ }).click();
    await page.evaluate(() => window.__voxJotFinishSttInstall("success"));
    const setup = page.getByRole("button", {
      name: /Install local Refine engine|Set up Refine model/,
      exact: true,
    });
    await setup.click();
    const cancel = page.getByRole("button", {
      name: "Cancel Refine setup",
      exact: true,
    });
    await cancel.focus();
    await page.keyboard.press("Enter");
    const confirmation = page.getByRole("group", {
      name: "Cancel Refine setup?",
      exact: true,
    });
    await expect(
      confirmation.getByRole("button", {
        name: "Keep downloading",
        exact: true,
      }),
    ).toBeFocused();
    await page.keyboard.press("Escape");
    await expect(cancel).toBeFocused();
    await page.keyboard.press("Enter");
    await confirmation
      .getByRole("button", { name: "Confirm cancel", exact: true })
      .click();
    await expect(page.getByRole("alert")).toContainText(
      "Could not request cancellation",
    );
    await expect(cancel).toBeEnabled();
    await cancel.click();
    await confirmation
      .getByRole("button", { name: "Confirm cancel", exact: true })
      .click();
    await expect(
      page.getByRole("button", { name: "Cancelling…", exact: true }),
    ).toBeDisabled();
    await expect(setup).toHaveCount(0);
    await expect(
      page.getByRole("progressbar", {
        name: "Refine model download progress",
        exact: true,
      }),
    ).toHaveAttribute("aria-valuenow", "50");
    let calls = await page.evaluate(() => window.__voxJotCommandCalls);
    expect(
      calls.filter((call) => call.cmd === "cancel_refine_model_install"),
    ).toHaveLength(2);
    expect(
      calls.filter((call) =>
        ["set_post_process_model", "set_refine_model_selection"].includes(
          call.cmd,
        ),
      ),
    ).toHaveLength(0);
    await page.evaluate(() =>
      window.__voxJotFinishRefineInstall("cancelled_after_commit"),
    );
    await expect(page.getByRole("alert")).toContainText(
      "Refine setup cancelled",
    );
    await expect(setup).toBeFocused();
    await expect(
      page.getByRole("button", { name: "Skip for now", exact: true }),
    ).toBeVisible();
    calls = await page.evaluate(() => window.__voxJotCommandCalls);
    expect(
      calls.filter((call) =>
        ["set_post_process_model", "set_refine_model_selection"].includes(
          call.cmd,
        ),
      ),
    ).toHaveLength(0);
    await page.keyboard.press("Enter");
    await expect(setup).toHaveCount(0);
    calls = await page.evaluate(() => window.__voxJotCommandCalls);
    expect(
      calls.filter((call) => call.cmd === "set_refine_model_selection"),
    ).toHaveLength(1);
  });
}

function sameNamedTtsModels(installed: boolean): ScenarioOverrides {
  const scenario = voiceControlScenario(false);
  const catalog = scenario.modelOverview!.tts;
  const mlx = catalog.models[0];
  Object.assign(mlx, {
    label: "MLX Chatterbox",
    installed,
    active: false,
    selected: false,
    runnable: false,
    readiness_status: installed ? "installed" : "missing",
    source_url: "https://huggingface.co/ResembleAI/chatterbox",
  });
  catalog.models.push({
    ...mlx,
    provider_id: "chatterbox",
    label: "Managed Chatterbox",
  });
  catalog.providers.push({
    ...catalog.providers[0],
    id: "chatterbox",
    label: "Managed speech",
  });
  scenario.ttsPresets = [];
  scenario.settings = {
    ...scenario.settings,
    tts_voice_selection: configuredVoiceSelection(),
  };
  return scenario;
}

async function openTtsModelHub(page: Page) {
  await page.getByRole("button", { name: "Model Hub", exact: true }).click();
  await page.goto("/src/detail/index.html?section=model-hub");
  await page.getByRole("tab", { name: "Voices (TTS)", exact: true }).click();
}

for (const outcome of ["cancelled", "failed"] as const) {
  test(`installed TTS preparation ${outcome} retains the saved choice through drain and retries`, async ({
    page,
  }) => {
    const scenario = sameNamedTtsModels(true);
    scenario.delayedTtsSelection = true;
    scenario.settings = { ...scenario.settings, tts_enabled: false };
    await bootApp(page, scenario);
    await openTtsModelHub(page);
    const managed = page.locator(".tts-model-card").filter({
      has: page.getByRole("heading", {
        name: "Managed Chatterbox",
        exact: true,
      }),
    });
    const mlx = page.locator(".tts-model-card").filter({
      has: page.getByRole("heading", { name: "MLX Chatterbox", exact: true }),
    });
    const select = managed.getByRole("button", {
      name: "Select Managed Chatterbox",
      exact: true,
    });
    await select.focus();
    await page.keyboard.press("Enter");
    await expect(
      managed.getByText("Preparing model...", { exact: true }),
    ).toBeVisible();
    await expect(managed.getByText("Ready", { exact: true })).toHaveCount(0);
    await expect(
      mlx.getByRole("button", { name: "Cancel preparation", exact: true }),
    ).toHaveCount(0);
    if (outcome === "cancelled") {
      const cancel = managed.getByRole("button", {
        name: "Cancel preparation",
        exact: true,
      });
      const target = await cancel.boundingBox();
      expect(target?.height ?? 0).toBeGreaterThanOrEqual(32);
      expect(target?.width ?? 0).toBeGreaterThanOrEqual(32);
      await cancel.focus();
      await page.keyboard.press("Enter");
      await expect(
        managed.getByRole("button", { name: "Keep preparing", exact: true }),
      ).toBeVisible();
      await expect(
        managed.getByText(
          "Your saved voice selection will be kept. Cancellation finishes after setup has stopped.",
          { exact: true },
        ),
      ).toBeVisible();
      await cancel.focus();
      await page.keyboard.press("Enter");
      await expect
        .poll(() =>
          page.evaluate(() =>
            window.__voxJotCommandCalls
              .filter((call) => call.cmd === "cancel_artifact_download")
              .map((call) => call.args),
          ),
        )
        .toEqual([{ domain: "tts", artifactId: "chatterbox:chatterbox" }]);
      await expect(
        managed.getByRole("button", { name: "Retry preparation", exact: true }),
      ).toHaveCount(0);
    }
    await page.evaluate(
      (outcome) => window.__voxJotFinishTtsSelection(outcome),
      outcome,
    );
    const retry = managed.getByRole("button", {
      name: outcome === "cancelled" ? "Retry preparation" : "Try again",
      exact: true,
    });
    await expect(retry).toBeVisible();
    const settings = (await page.evaluate(() =>
      window.__TAURI_INTERNALS__!.invoke("get_app_settings"),
    )) as Record<string, unknown>;
    expect(settings.tts_voice_selection).toEqual(configuredVoiceSelection());
    expect(settings.tts_enabled).toBe(false);
    await retry.focus();
    await page.keyboard.press("Enter");
    await expect(
      managed.getByText("Preparing model...", { exact: true }),
    ).toBeVisible();
    await page.evaluate(() => window.__voxJotFinishTtsSelection("success"));
    await expect(managed.getByText("Selected", { exact: true })).toBeVisible();
    await expect(managed.getByText("Ready", { exact: true })).toBeVisible();
    await expect(managed.getByText("Active", { exact: true })).toHaveCount(0);
    const calls = await page.evaluate(() =>
      window.__voxJotCommandCalls
        .filter((call) => call.cmd === "set_tts_platform_selection")
        .map((call) => call.args),
    );
    expect(calls).toEqual([
      { providerId: "chatterbox", modelId: "chatterbox" },
      { providerId: "chatterbox", modelId: "chatterbox" },
    ]);
  });
}

test("TTS canonical progress isolates same-name providers, stays pending through drain, and retries the exact pair", async ({
  page,
}) => {
  await bootApp(page, sameNamedTtsModels(false));
  await openTtsModelHub(page);
  const managed = page.locator(".tts-model-card").filter({
    has: page.getByRole("heading", {
      name: "Managed Chatterbox",
      exact: true,
    }),
  });
  const mlx = page.locator(".tts-model-card").filter({
    has: page.getByRole("heading", { name: "MLX Chatterbox", exact: true }),
  });
  await expect(managed).toBeVisible();
  await expect(mlx).toBeVisible();
  const identity = ttsInstallations.installations.chatterbox.chatterbox;
  const emitProgress = async (
    phase: string,
    domain = "tts",
    error: string | null = null,
  ) => {
    await page.evaluate(
      ({ artifact_id, phase, domain, error }) =>
        window.__voxJotEmit("artifact-download-progress", {
          domain,
          artifact_id,
          phase,
          error,
          file: "weights.safetensors",
          file_index: 1,
          file_count: 2,
          downloaded_bytes: 50,
          total_bytes: 100,
          percentage: 50,
        }),
      { artifact_id: identity, phase, domain, error },
    );
  };
  await emitProgress("downloading", "stt");
  await expect(
    managed.getByRole("button", { name: "Cancel download", exact: true }),
  ).toHaveCount(0);
  await emitProgress("downloading");
  const cancel = managed.getByRole("button", {
    name: "Cancel download",
    exact: true,
  });
  await expect(cancel).toBeVisible();
  await expect(
    mlx.getByRole("button", { name: "Cancel download", exact: true }),
  ).toHaveCount(0);
  await cancel.focus();
  await expect(cancel).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(
    managed.getByRole("button", { name: "Keep downloading", exact: true }),
  ).toBeVisible();
  const confirmCancel = managed.getByRole("button", {
    name: "Cancel download",
    exact: true,
  });
  await expect(confirmCancel).toBeVisible();
  await confirmCancel.focus();
  await page.keyboard.press("Enter");
  await expect
    .poll(() =>
      page.evaluate(() =>
        window.__voxJotCommandCalls
          .filter((call) => call.cmd === "cancel_artifact_download")
          .map((call) => call.args),
      ),
    )
    .toEqual([{ domain: "tts", artifactId: identity }]);
  await emitProgress("finalizing");
  await expect(cancel).toBeVisible();
  await expect(
    managed.getByRole("button", {
      name: "Download Managed Chatterbox",
      exact: true,
    }),
  ).toHaveCount(0);
  await emitProgress(
    "cancelled",
    "tts",
    "Installation cancelled after native drain.",
  );
  const resume = managed.getByRole("button", { name: "Resume", exact: true });
  await expect(resume).toBeVisible();
  await expect(
    mlx.getByRole("button", { name: "Resume", exact: true }),
  ).toHaveCount(0);
  await resume.focus();
  await page.keyboard.press("Enter");
  await expect
    .poll(() =>
      page.evaluate(() =>
        window.__voxJotCommandCalls
          .filter((call) => call.cmd === "install_tts_model")
          .map((call) => call.args),
      ),
    )
    .toEqual([{ providerId: "chatterbox", modelId: "chatterbox" }]);
});

test("TTS removal keeps inline confirmation and sends the chosen provider for same-name models", async ({
  page,
}) => {
  await bootApp(page, sameNamedTtsModels(true));
  await openTtsModelHub(page);
  const managed = page.locator(".tts-model-card").filter({
    has: page.getByRole("heading", {
      name: "Managed Chatterbox",
      exact: true,
    }),
  });
  const mlx = page.locator(".tts-model-card").filter({
    has: page.getByRole("heading", { name: "MLX Chatterbox", exact: true }),
  });
  await managed
    .getByRole("button", { name: "Remove Managed Chatterbox", exact: true })
    .click();
  await expect(
    managed.getByText(
      "Remove Managed Chatterbox? Downloaded voice files will be deleted from this Mac.",
      { exact: true },
    ),
  ).toBeVisible();
  expect(
    await page.evaluate(() =>
      window.__voxJotCommandCalls.filter(
        (call) => call.cmd === "remove_tts_model",
      ),
    ),
  ).toEqual([]);
  await managed.getByRole("button", { name: "Cancel", exact: true }).click();
  await expect(
    managed.getByText(
      "Remove Managed Chatterbox? Downloaded voice files will be deleted from this Mac.",
      { exact: true },
    ),
  ).toHaveCount(0);
  await expect(mlx).toBeVisible();
  await managed
    .getByRole("button", { name: "Remove Managed Chatterbox", exact: true })
    .click();
  const confirm = managed.getByRole("button", {
    name: "Delete",
    exact: true,
  });
  await confirm.focus();
  await expect(confirm).toBeFocused();
  await page.keyboard.press("Enter");
  await expect
    .poll(() =>
      page.evaluate(() =>
        window.__voxJotCommandCalls
          .filter((call) => call.cmd === "remove_tts_model")
          .map((call) => call.args),
      ),
    )
    .toEqual([{ providerId: "chatterbox", modelId: "chatterbox" }]);
  await expect(mlx).toBeVisible();
});

for (const readiness of [
  "installed",
  "preparing",
  "failed",
  "ready",
] as const) {
  test(`managed Speech ${readiness} preserves canonical selection and honest worker status`, async ({
    page,
  }) => {
    const scenario = sameNamedTtsModels(true);
    const model = scenario.modelOverview!.tts.models.find(
      (entry) => entry.provider_id === "chatterbox",
    )!;
    Object.assign(model, {
      readiness_status: readiness,
      runnable: readiness === "ready",
      active: readiness === "ready",
      selected: true,
      readiness_issues:
        readiness === "failed"
          ? ["The model worker stopped. Retry preparation."]
          : [],
    });
    scenario.settings = {
      ...scenario.settings,
      tts_voice_selection: configuredVoiceSelection(
        model.provider_id,
        model.id,
      ),
    };
    await bootApp(page, scenario);
    await openTtsModelHub(page);
    const card = page.locator(".tts-model-card").filter({
      has: page.getByRole("heading", { name: model.label, exact: true }),
    });
    await expect(card.getByText("Selected", { exact: true })).toBeVisible();
    const status = {
      installed: "Installed",
      preparing: "Preparing",
      failed: "Preparation failed",
      ready: "Ready",
    }[readiness];
    await expect(card.getByText(status, { exact: true })).toBeVisible();
    if (readiness !== "ready") {
      await expect(card.getByText("Ready", { exact: true })).toHaveCount(0);
      await expect(card.getByText("Active", { exact: true })).toHaveCount(0);
    }
    const select = card.getByRole("button", {
      name: `${readiness === "failed" ? "Retry" : "Select"} ${model.label}`,
      exact: true,
    });
    await select.focus();
    await expect(select).toBeFocused();
    await expect(select).toHaveCSS("min-height", "44px");
    await page.keyboard.press("Enter");
    const calls = await page.evaluate(() =>
      window.__voxJotCommandCalls.filter(
        (call) => call.cmd === "set_tts_platform_selection",
      ),
    );
    if (readiness === "ready" || readiness === "preparing") {
      await expect(select).toHaveAttribute("aria-disabled", "true");
      expect(calls).toHaveLength(0);
    } else {
      await expect
        .poll(() =>
          page.evaluate(
            () =>
              window.__voxJotCommandCalls.filter(
                (call) => call.cmd === "set_tts_platform_selection",
              ).length,
          ),
        )
        .toBe(1);
      const selection = await page.evaluate(
        () =>
          window.__voxJotCommandCalls.find(
            (call) => call.cmd === "set_tts_platform_selection",
          )?.args,
      );
      expect(selection).toMatchObject({
        providerId: "chatterbox",
        modelId: "chatterbox",
      });
    }
    const before = await page.evaluate(
      () =>
        window.__voxJotCommandCalls.filter(
          (call) => call.cmd === "get_model_catalog",
        ).length,
    );
    await page.evaluate(() =>
      window.__voxJotEmit("managed-speech-catalog-changed", {}),
    );
    await expect
      .poll(() =>
        page.evaluate(
          () =>
            window.__voxJotCommandCalls.filter(
              (call) => call.cmd === "get_model_catalog",
            ).length,
        ),
      )
      .toBeGreaterThan(before);
  });
}

for (const readiness of ["installed", "preparing", "ready"] as const) {
  test(`LFM ${readiness} keeps preparation accessible and never invents active execution`, async ({
    page,
  }) => {
    const scenario = sameNamedTtsModels(true);
    const domain = scenario.modelOverview!.tts;
    const model = domain.models.find(
      (entry) => entry.provider_id === "chatterbox",
    )!;
    const provider = domain.providers.find(
      (entry) => entry.id === "chatterbox",
    )!;
    Object.assign(provider, {
      id: "lfm_audio_gguf",
      label: "LFM Audio",
      available: true,
    });
    Object.assign(model, {
      id: "lfm2-5-audio-1-5b-q4-0",
      provider_id: "lfm_audio_gguf",
      label: "Native LFM Audio",
      source_kind: "builtin",
      readiness_status: readiness,
      installed: true,
      selected: true,
      active: false,
      runnable: readiness === "ready",
      readiness_issues:
        readiness === "installed"
          ? ["Select this model to prepare its native runner."]
          : [],
    });
    scenario.settings = {
      ...scenario.settings,
      tts_voice_selection: configuredVoiceSelection(
        model.provider_id,
        model.id,
      ),
    };
    await bootApp(page, scenario);
    await openTtsModelHub(page);
    const card = page.locator(".tts-model-card").filter({
      has: page.getByRole("heading", { name: model.label, exact: true }),
    });
    await expect(card.getByText("Selected", { exact: true })).toBeVisible();
    await expect(
      card.getByText(
        { installed: "Installed", preparing: "Preparing", ready: "Ready" }[
          readiness
        ],
        { exact: true },
      ),
    ).toBeVisible();
    await expect(card.getByText("Active", { exact: true })).toHaveCount(0);
    if (readiness === "installed") {
      const select = card.getByRole("button", {
        name: `Select ${model.label}`,
        exact: true,
      });
      await select.focus();
      await expect(select).toBeFocused();
      await expect(select).toHaveCSS("min-height", "44px");
      await page.keyboard.press("Enter");
      await expect
        .poll(() =>
          page.evaluate(() =>
            window.__voxJotCommandCalls
              .filter((call) => call.cmd === "set_tts_platform_selection")
              .map((call) => call.args),
          ),
        )
        .toEqual([
          { providerId: "lfm_audio_gguf", modelId: "lfm2-5-audio-1-5b-q4-0" },
        ]);
    }
  });
}

function managedVibeVoiceScenario(
  readiness: "installed" | "preparing" | "ready",
): ScenarioOverrides {
  const scenario = voiceControlScenario(false);
  const domain = scenario.modelOverview!.tts;
  const declared = ttsControlContract.models.find(
    (m) => m.provider_id === "vibevoice",
  )!;
  const model = domain.models[0];
  Object.assign(model, {
    id: "vibevoice-realtime-0-5b",
    provider_id: "vibevoice",
    label: "VibeVoice Realtime 0.5B",
    source_kind: "builtin",
    installed: true,
    selected: true,
    active: false,
    runnable: readiness === "ready",
    readiness_status: readiness,
    readiness_issues:
      readiness === "installed" ? ["Select this model to prepare speech."] : [],
    delivery_support: declared.delivery_support,
  });
  Object.assign(domain.providers[0], {
    id: "vibevoice",
    label: "VibeVoice",
    available: true,
  });
  Object.assign(scenario.ttsPresets![0], {
    provider_id: model.provider_id,
    model_id: model.id,
    voice_id: "en-Carter_man",
    voice_label_snapshot: "Carter man",
  });
  Object.assign(scenario.modelOverview!.selection, {
    selected_tts_provider_id: model.provider_id,
    selected_tts_model_id: model.id,
    selected_tts_voice_id: "en-Carter_man",
    active_tts_provider_id: model.provider_id,
    active_tts_model_id: model.id,
  });
  scenario.settings = {
    ...scenario.settings,
    experimental_enabled: true,
    tts_voice_selection: {
      kind: "preset",
      preset_id: scenario.ttsPresets![0].id,
    },
  };
  scenario.ttsVoices = vibeVoiceResources.voices.map((v) => ({
    id: v.id,
    label: v.label,
    locale: v.locale,
    engine: "sidecar",
    installed: true,
    available: true,
  }));
  return scenario;
}
for (const readiness of ["installed", "preparing", "ready"] as const) {
  test(`managed VibeVoice ${readiness} exposes preparation without inventing active execution`, async ({
    page,
  }) => {
    await bootApp(page, managedVibeVoiceScenario(readiness));
    await openTtsModelHub(page);
    const card = page.locator(".tts-model-card").filter({
      has: page.getByRole("heading", {
        name: "VibeVoice Realtime 0.5B",
        exact: true,
      }),
    });
    await expect(card.getByText("Selected", { exact: true })).toBeVisible();
    await expect(
      card.getByText(
        { installed: "Installed", preparing: "Preparing", ready: "Ready" }[
          readiness
        ],
        { exact: true },
      ),
    ).toBeVisible();
    await expect(card.getByText("Active", { exact: true })).toHaveCount(0);
    if (readiness === "installed") {
      const select = card.getByRole("button", {
        name: "Select VibeVoice Realtime 0.5B",
        exact: true,
      });
      await select.focus();
      await expect(select).toBeFocused();
      await page.keyboard.press("Enter");
      await expect
        .poll(() =>
          page.evaluate(() =>
            window.__voxJotCommandCalls
              .filter((c) => c.cmd === "set_tts_platform_selection")
              .map((c) => c.args),
          ),
        )
        .toEqual([
          { providerId: "vibevoice", modelId: "vibevoice-realtime-0-5b" },
        ]);
    }
  });
}
test("managed VibeVoice canonical voice and guidance reach the preset preview", async ({
  page,
}) => {
  await bootApp(page, managedVibeVoiceScenario("ready"));
  await openVoiceTuning(page);
  const guidance = page.getByRole("slider", { name: "Guidance", exact: true });
  await expect(guidance).toHaveAttribute("min", "0");
  await expect(guidance).toHaveAttribute("max", "5");
  await expect(guidance).toHaveValue("1.3");
  await guidance.focus();
  await page.keyboard.press("ArrowRight");
  await expect(guidance).toHaveValue("1.4");
  await page
    .getByRole("button", { name: "Preview current tuning", exact: true })
    .click();
  await expect
    .poll(() =>
      page.evaluate(() =>
        window.__voxJotCommandCalls
          .filter((c) => c.cmd === "preview_tts_voice_preset_draft")
          .map((c) => c.args.input),
      ),
    )
    .toEqual([
      expect.objectContaining({
        provider_id: "vibevoice",
        model_id: "vibevoice-realtime-0-5b",
        voice_id: "en-Carter_man",
        tuning: expect.objectContaining({
          advanced_overrides: expect.objectContaining({
            cfg_weight: { kind: "number", value: 1.4 },
          }),
        }),
      }),
    ]);
});

test.describe("Reader document visit completion fences", () => {
  const openBook = async (page: Page) => {
    await page.getByRole("button", { name: /research\.pdf/ }).click();
    await expect(page.getByTestId("reader-document-view")).toHaveAttribute(
      "data-document-id",
      storedReaderDocument.id,
    );
  };
  const reopenBook = async (page: Page) => {
    await page.getByRole("button", { name: "Document", exact: true }).click();
    await openBook(page);
  };

  for (const leave of ["reopen", "unmount"] as const) {
    test(`Reader drops a file picker completion after ${leave}`, async ({
      page,
    }) => {
      await bootApp(page, {
        readerDocuments: [storedReaderDocument],
        readerDelayedOperations: ["picker"],
      });
      await page.getByRole("button", { name: "Reader", exact: true }).click();
      await openBook(page);
      await page
        .getByRole("button", { name: "Add document", exact: true })
        .click();
      await expect.poll(() => callCount(page, "plugin:dialog|open")).toBe(1);
      if (leave === "reopen") await reopenBook(page);
      else
        await page.getByRole("button", { name: "Home", exact: true }).click();
      await page.evaluate(() => window.__voxJotFinishReaderOperation("picker"));
      await expect
        .poll(() => callCount(page, "read_reader_document"))
        .toBe(leave === "reopen" ? 2 : 1);
      if (leave === "unmount")
        await expect(page.getByTestId("reader-document-view")).toHaveCount(0);
    });
  }

  test("Reader restores the new book's settings without persisting the previous book's view state", async ({
    page,
  }) => {
    const newer = {
      ...storedReaderDocument,
      id: "newer-book",
      path: "/newer.txt",
      name: "newer.txt",
    };
    await bootApp(page, { readerDocuments: [storedReaderDocument, newer] });
    await page.evaluate(
      (ids) =>
        window.localStorage.setItem(
          "voxjot:reader-document-state:v1",
          JSON.stringify({
            [ids[0]]: {
              playbackRate: 0.75,
              language: "en",
              sectionDisabled: {},
            },
            [ids[1]]: {
              playbackRate: 1.5,
              language: "fr",
              sectionDisabled: {},
            },
          }),
        ),
      [storedReaderDocument.id, newer.id],
    );
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await openBook(page);
    await expect(
      page.getByRole("combobox", { name: "Speed", exact: true }),
    ).toHaveValue("0.75");
    await page.getByRole("button", { name: "Document", exact: true }).click();
    await page.getByRole("button", { name: /newer\.txt/ }).click();
    await expect(
      page.getByRole("combobox", { name: "Speed", exact: true }),
    ).toHaveValue("1.5");
    const states = await page.evaluate(() =>
      JSON.parse(
        window.localStorage.getItem("voxjot:reader-document-state:v1")!,
      ),
    );
    expect(states[storedReaderDocument.id]).toMatchObject({
      playbackRate: 0.75,
      language: "en",
    });
    expect(states[newer.id]).toMatchObject({
      playbackRate: 1.5,
      language: "fr",
    });
  });

  for (const outcome of ["success", "failed"] as const) {
    test(`Reader ignores a late page ${outcome} after reopening the same stored book`, async ({
      page,
    }) => {
      await bootApp(page, {
        readerDocuments: [storedReaderDocument],
        readerPdf: true,
        readerDelayedOperations: ["page"],
      });
      await page.getByRole("button", { name: "Reader", exact: true }).click();
      await openBook(page);
      await page.getByRole("button", { name: "Page", exact: true }).click();
      await expect.poll(() => callCount(page, "render_reader_page")).toBe(2);
      await reopenBook(page);
      await page.getByRole("button", { name: "Page", exact: true }).click();
      const image = page.locator('[data-page-index="0"] img');
      await expect(image).toBeVisible();
      const current = await image.getAttribute("src");
      await page.evaluate(
        (value) => window.__voxJotFinishReaderOperation("page", 0, value),
        outcome,
      );
      await expect(image).toHaveAttribute("src", current!);
      await expect(page.getByTestId("reader-document-view")).not.toContainText(
        "Old Reader page failed.",
      );
      await expect.poll(() => callCount(page, "render_reader_page")).toBe(4);
    });
  }

  test("Reader page view cancellation retains completed images and an old failure cannot replace a new render", async ({
    page,
  }) => {
    await bootApp(page, {
      readerDocuments: [storedReaderDocument],
      readerPdf: true,
      readerDelayedOperations: ["page"],
    });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await openBook(page);
    await page.getByRole("button", { name: "Page", exact: true }).click();
    await expect.poll(() => callCount(page, "render_reader_page")).toBe(2);
    const second = page.locator('[data-page-index="1"] img');
    await expect(second).toBeVisible();
    const retained = await second.getAttribute("src");
    const firstWork = await page.evaluate(
      () =>
        window.__voxJotCommandCalls.find(
          (c) => c.cmd === "render_reader_page" && c.args?.pageIndex === 0,
        )!.args!.work as ReaderWorkIntent,
    );
    await page.getByRole("button", { name: "Text", exact: true }).click();
    await expect
      .poll(() =>
        page.evaluate(
          (work) =>
            window.__voxJotCommandCalls.some(
              (c) =>
                c.cmd === "cancel_reader_work" &&
                JSON.stringify(c.args?.work) === JSON.stringify(work),
            ),
          firstWork,
        ),
      )
      .toBe(true);
    await page.getByRole("button", { name: "Page", exact: true }).click();
    const image = page.locator('[data-page-index="0"] img');
    await expect(image).toBeVisible();
    const current = await image.getAttribute("src");
    await expect(second).toHaveAttribute("src", retained!);
    await page.evaluate(() =>
      window.__voxJotFinishReaderOperation("page", 0, "failed"),
    );
    await expect(image).toHaveAttribute("src", current!);
    await expect(page.getByRole("alert")).toHaveCount(0);
    await expect.poll(() => callCount(page, "render_reader_page")).toBe(3);
  });

  test("Reader page rendering stays independent of narration setting changes", async ({
    page,
  }) => {
    await bootApp(page, {
      readerDocuments: [storedReaderDocument],
      readerPdf: true,
      readerDelayedOperations: ["page"],
    });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await openBook(page);
    await page.getByRole("button", { name: "Page", exact: true }).click();
    await expect.poll(() => callCount(page, "render_reader_page")).toBe(2);
    await page
      .getByRole("combobox", { name: "Speed", exact: true })
      .selectOption("1.25");
    await expect
      .poll(() => callCount(page, "advance_reader_audio_context"))
      .toBeGreaterThan(0);
    expect(
      await page.evaluate(() =>
        window.__voxJotCommandCalls.some(
          (c) =>
            c.cmd === "cancel_reader_work" &&
            typeof (c.args?.work as ReaderWorkIntent)?.kind === "object" &&
            ((c.args?.work as ReaderWorkIntent).kind as { page: number })
              .page === 0,
        ),
      ),
    ).toBe(false);
    await page.evaluate(() => window.__voxJotFinishReaderOperation("page"));
    await expect(page.locator('[data-page-index="0"] img')).toBeVisible();
    await expect.poll(() => callCount(page, "render_reader_page")).toBe(2);
  });

  test("Reader page rendering failure keeps visible keyboard retry and independent ready pages", async ({
    page,
  }) => {
    await bootApp(page, {
      readerDocuments: [storedReaderDocument],
      readerPdf: true,
      readerDelayedOperations: ["page"],
    });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await openBook(page);
    await page.getByRole("button", { name: "Page", exact: true }).click();
    await expect.poll(() => callCount(page, "render_reader_page")).toBe(2);
    const first = page.locator('[data-page-index="0"]');
    await expect(first.getByRole("status")).toBeVisible();
    await page.evaluate(() =>
      window.__voxJotFinishReaderOperation("page", 0, "failed"),
    );
    await expect(first.getByRole("alert")).toContainText(
      "Old Reader page failed.",
    );
    await expect(page.locator('[data-page-index="1"] img')).toBeVisible();
    const retry = first.getByRole("button", { name: /Retry/i });
    await retry.focus();
    await page.keyboard.press("Enter");
    await expect(first.locator("img")).toBeVisible();
    await expect(first.getByRole("alert")).toHaveCount(0);
    await expect.poll(() => callCount(page, "render_reader_page")).toBe(3);
  });

  test("Reader unmount cancels an actual page intent before its late result and remount stays current", async ({
    page,
  }) => {
    await bootApp(page, {
      readerDocuments: [storedReaderDocument],
      readerPdf: true,
      readerDelayedOperations: ["page"],
    });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await openBook(page);
    await page.getByRole("button", { name: "Page", exact: true }).click();
    await expect.poll(() => callCount(page, "render_reader_page")).toBe(2);
    const work = await page.evaluate(
      () =>
        window.__voxJotCommandCalls.find(
          (c) => c.cmd === "render_reader_page" && c.args?.pageIndex === 0,
        )!.args!.work as ReaderWorkIntent,
    );
    await page.getByRole("button", { name: "Home", exact: true }).click();
    await expect
      .poll(() =>
        page.evaluate(
          (w) =>
            window.__voxJotCommandCalls.some(
              (c) =>
                c.cmd === "cancel_reader_work" &&
                JSON.stringify(c.args?.work) === JSON.stringify(w),
            ),
          work,
        ),
      )
      .toBe(true);
    await page.evaluate(() => window.__voxJotFinishReaderOperation("page"));
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await openBook(page);
    await page.getByRole("button", { name: "Page", exact: true }).click();
    await expect(page.locator('[data-page-index="0"] img')).toBeVisible();
    await expect(page.getByRole("alert")).toHaveCount(0);
    await expect.poll(() => callCount(page, "render_reader_page")).toBe(4);
  });

  test("Reader reports optional word timing failure, keeps real playback usable and supports keyboard retry", async ({
    page,
  }) => {
    await bootApp(page, {
      readerDocuments: [storedReaderDocument],
      readerAlignmentFailures: 1,
    });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await openBook(page);
    const bar = page.locator(".reader-docked-player");
    await expect(bar.getByRole("status")).toContainText("141 MB");
    const prepare = bar.getByRole("button", {
      name: "Prepare audio",
      exact: true,
    });
    await prepare.focus();
    await page.keyboard.press("Enter");
    const retry = bar.getByRole("button", {
      name: "Retry word timings",
      exact: true,
    });
    await expect(retry).toBeEnabled();
    await expect(bar.getByRole("status")).toContainText(
      "The word-timing model download failed",
    );
    await expect(
      bar.getByRole("button", { name: "Ready", exact: true }),
    ).toHaveCount(0);
    await bar.getByRole("button", { name: "Play", exact: true }).click();
    await expect
      .poll(() =>
        page.evaluate(() =>
          window.__voxJotAudioElements.some(
            (audio) => audio.duration === 4 && audio.currentTime > 0.05,
          ),
        ),
      )
      .toBe(true);
    await retry.focus();
    await page.keyboard.press("Enter");
    await expect(
      bar.getByRole("button", { name: "Ready", exact: true }),
    ).toBeDisabled();
    await expect(bar.getByRole("status")).toContainText(
      "Precise word timings are ready for 3 parts",
    );
    await expect
      .poll(() => callCount(page, "prepare_reader_audio_cache"))
      .toBe(2);
  });

  test("Reader ignores an old fallback report after replacing its audio context", async ({
    page,
  }) => {
    await bootApp(page, {
      readerDocuments: [storedReaderDocument],
      readerAlignmentFailures: 1,
      readerDelayedOperations: ["prepare"],
    });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await openBook(page);
    const bar = page.locator(".reader-docked-player");
    await bar
      .getByRole("button", { name: "Prepare audio", exact: true })
      .click();
    await expect(
      bar.getByRole("button", { name: "Preparing", exact: true }),
    ).toBeDisabled();
    await bar
      .getByRole("combobox", { name: "Speed", exact: true })
      .selectOption("1.25");
    await page.evaluate(() => window.__voxJotFinishReaderOperation("prepare"));
    await expect(bar.getByRole("status")).not.toContainText("download failed");
    await expect(
      bar.getByRole("button", { name: "Retry word timings", exact: true }),
    ).toHaveCount(0);
    await bar
      .getByRole("button", { name: /^Prepare (audio|word timings)$/ })
      .click();
    await expect(
      bar.getByRole("button", { name: "Ready", exact: true }),
    ).toBeDisabled();
    await expect(bar.getByRole("status")).not.toContainText("download failed");
  });

  test("Reader keeps a current cache status when an earlier visit's query finishes", async ({
    page,
  }) => {
    await bootApp(page, {
      readerDocuments: [storedReaderDocument],
      readerDelayedOperations: ["status"],
      readerReadyAfterStatus: 1,
    });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await openBook(page);
    await expect
      .poll(() => callCount(page, "get_reader_audio_cache_status"))
      .toBe(1);
    await reopenBook(page);
    const ready = page
      .locator(".reader-docked-player")
      .getByRole("button", { name: "Prepare word timings", exact: true });
    await expect(ready).toBeVisible();
    await page.evaluate(() => window.__voxJotFinishReaderOperation("status"));
    await expect(ready).toBeEnabled();
    await expect(
      page.getByRole("button", { name: "Prepare audio", exact: true }),
    ).toHaveCount(0);
  });

  test("Reader retires a pending save dialog before it can start an export for an old visit", async ({
    page,
  }) => {
    await bootApp(page, {
      readerDocuments: [storedReaderDocument],
      readerDelayedOperations: ["save"],
    });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await openBook(page);
    await page.getByRole("button", { name: "Export M4B", exact: true }).click();
    await expect(
      page.getByRole("button", { name: "Exporting", exact: true }),
    ).toBeDisabled();
    await reopenBook(page);
    await page.evaluate(() => window.__voxJotFinishReaderOperation("save"));
    await expect(
      page.getByRole("button", { name: "Export M4B", exact: true }),
    ).toBeEnabled();
    expect(await callCount(page, "export_reader_audiobook")).toBe(0);
    await page.getByRole("button", { name: "Export M4B", exact: true }).click();
    await expect.poll(() => callCount(page, "export_reader_audiobook")).toBe(1);
  });

  for (const outcome of ["cancelled", "failed"] as const) {
    test(`Reader recovers from a ${outcome} save dialog and allows an export retry`, async ({
      page,
    }) => {
      await bootApp(page, {
        readerDocuments: [storedReaderDocument],
        readerDelayedOperations: ["save"],
      });
      await page.getByRole("button", { name: "Reader", exact: true }).click();
      await openBook(page);
      await page
        .getByRole("button", { name: "Export M4B", exact: true })
        .click();
      await page.evaluate(
        (value) => window.__voxJotFinishReaderOperation("save", 0, value),
        outcome,
      );
      await expect(
        page.getByRole("button", { name: "Export M4B", exact: true }),
      ).toBeEnabled();
      expect(await callCount(page, "export_reader_audiobook")).toBe(0);
      if (outcome === "failed")
        await expect(
          page.getByText("Old Reader save failed.", { exact: true }),
        ).toBeVisible();
      await page
        .getByRole("button", { name: "Export M4B", exact: true })
        .click();
      await expect
        .poll(() => callCount(page, "export_reader_audiobook"))
        .toBe(1);
    });
  }

  for (const operation of ["export", "prepare"] as const) {
    test(`Reader late ${operation} failure cannot finish a newer visit's pending work`, async ({
      page,
    }) => {
      await bootApp(page, {
        readerDocuments: [storedReaderDocument],
        readerDelayedOperations: [operation],
      });
      await page.getByRole("button", { name: "Reader", exact: true }).click();
      await openBook(page);
      const action = operation === "export" ? "Export M4B" : "Prepare audio";
      const busy = operation === "export" ? "Exporting" : "Preparing";
      const command =
        operation === "export"
          ? "export_reader_audiobook"
          : "prepare_reader_audio_cache";
      await page.getByRole("button", { name: action, exact: true }).click();
      await expect.poll(() => callCount(page, command)).toBe(1);
      await reopenBook(page);
      await page.evaluate(
        (kind) => window.__voxJotDelayReaderOperation(kind),
        operation,
      );
      await page.getByRole("button", { name: action, exact: true }).click();
      await expect.poll(() => callCount(page, command)).toBe(2);
      await page.evaluate(
        (kind) => window.__voxJotFinishReaderOperation(kind, 0, "failed"),
        operation,
      );
      await expect(
        page.getByRole("button", { name: busy, exact: true }),
      ).toBeDisabled();
      await expect(page.getByTestId("reader-document-view")).not.toContainText(
        `Old Reader ${operation} failed.`,
      );
      await page.evaluate(
        (kind) => window.__voxJotFinishReaderOperation(kind, 1),
        operation,
      );
      await expect(
        page.getByRole("button", { name: busy, exact: true }),
      ).toHaveCount(0);
    });
  }

  for (const operation of ["export", "prepare"] as const) {
    test(`Reader sends native cancellation for ${operation} when audio settings change and isolates a retry`, async ({
      page,
    }) => {
      await bootApp(page, {
        readerDocuments: [storedReaderDocument],
        readerDelayedOperations: [operation],
      });
      await page.getByRole("button", { name: "Reader", exact: true }).click();
      await openBook(page);
      const action = operation === "export" ? "Export M4B" : "Prepare audio";
      const busy = operation === "export" ? "Exporting" : "Preparing";
      const command =
        operation === "export"
          ? "export_reader_audiobook"
          : "prepare_reader_audio_cache";
      const intents = () =>
        page.evaluate(
          (command) =>
            window.__voxJotCommandCalls
              .filter((c) => c.cmd === command)
              .map(
                (c) =>
                  (c.args.request ?? c.args) as {
                    work: {
                      visit: string;
                      revision: number;
                      audio_revision: number;
                      kind: string;
                    };
                  },
              ),
          command,
        );
      await page.getByRole("button", { name: action, exact: true }).click();
      await expect.poll(() => callCount(page, command)).toBe(1);
      const first = (await intents())[0].work;
      await page
        .getByRole("combobox", { name: "Speed", exact: true })
        .selectOption("1.5");
      await expect
        .poll(() =>
          page.evaluate(
            (work) =>
              window.__voxJotCommandCalls.some(
                (c) =>
                  c.cmd === "cancel_reader_work" &&
                  JSON.stringify(c.args.work) === JSON.stringify(work),
              ),
            first,
          ),
        )
        .toBe(true);
      await expect
        .poll(() =>
          page.evaluate(
            (work) =>
              window.__voxJotCommandCalls.some(
                (c) =>
                  c.cmd === "advance_reader_audio_context" &&
                  c.args.visit === work.visit &&
                  Number(c.args.revision) > work.audio_revision,
              ),
            first,
          ),
        )
        .toBe(true);
      await expect(
        page.getByRole("button", { name: action, exact: true }),
      ).toBeEnabled();
      await page.evaluate(
        (kind) => window.__voxJotDelayReaderOperation(kind),
        operation,
      );
      await page.getByRole("button", { name: action, exact: true }).click();
      await expect.poll(() => callCount(page, command)).toBe(2);
      const next = (await intents())[1].work;
      expect(next.visit).toBe(first.visit);
      expect(next.revision).toBeGreaterThan(first.revision);
      expect(next.audio_revision).toBeGreaterThan(first.audio_revision);
      await page.evaluate(
        (kind) => window.__voxJotFinishReaderOperation(kind, 0, "failed"),
        operation,
      );
      await expect(
        page.getByRole("button", { name: busy, exact: true }),
      ).toBeDisabled();
      await expect(page.getByTestId("reader-document-view")).not.toContainText(
        `Old Reader ${operation} failed.`,
      );
      await page.evaluate(
        (kind) => window.__voxJotFinishReaderOperation(kind, 1),
        operation,
      );
      await expect(
        page.getByRole("button", { name: busy, exact: true }),
      ).toHaveCount(0);
      await expect(
        page.getByRole("button", {
          name: operation === "prepare" ? "Ready" : action,
          exact: true,
        }),
      ).toBeVisible();
    });
  }

  test("Reader rate changes cancel pending audio and resume with the new context only after an explicit action", async ({
    page,
  }) => {
    await bootApp(page, {
      readerDocuments: [storedReaderDocument],
      delayedReaderRender: true,
    });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await openBook(page);
    const bar = page.locator(".reader-docked-player");
    await bar.getByRole("button", { name: "Play", exact: true }).click();
    await expect
      .poll(() => callCount(page, "synthesize_reader_audio_unit"))
      .toBe(3);
    await page
      .getByRole("combobox", { name: "Speed", exact: true })
      .selectOption("1.5");
    await expect(
      bar.getByRole("button", { name: "Resume", exact: true }),
    ).toBeVisible();
    await page.evaluate(() => window.__voxJotFinishReaderRender());
    await expect
      .poll(() =>
        page.evaluate(() =>
          window.__voxJotAudioElements.every(
            (audio) => audio.paused && !audio.getAttribute("src"),
          ),
        ),
      )
      .toBe(true);
    await bar.getByRole("button", { name: "Resume", exact: true }).click();
    await expect
      .poll(() =>
        page.evaluate(() =>
          window.__voxJotAudioElements.some(
            (audio) => !audio.paused && audio.readyState >= 2,
          ),
        ),
      )
      .toBe(true);
    const rates = await page.evaluate(() =>
      window.__voxJotCommandCalls
        .filter((call) => call.cmd === "synthesize_reader_audio_unit")
        .map((call) => call.args.playbackRate),
    );
    expect(rates.slice(0, 3)).toEqual([1, 1, 1]);
    expect(rates.slice(3)).toEqual([1.5, 1.5, 1.5]);
  });

  test("Reader configured voice changes cancel pending audio and resume only after an explicit action", async ({
    page,
  }) => {
    await bootApp(page, {
      readerDocuments: [storedReaderDocument],
      delayedReaderRender: true,
    });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await openBook(page);
    const bar = page.locator(".reader-docked-player");
    await bar.getByRole("button", { name: "Play", exact: true }).click();
    await expect
      .poll(() => callCount(page, "synthesize_reader_audio_unit"))
      .toBe(3);
    await page.evaluate(async () => {
      const settings = (await window.__TAURI_INTERNALS__!.invoke(
        "get_app_settings",
      )) as Record<string, unknown>;
      const selection = settings.tts_voice_selection as {
        kind: "configured";
        voice: TtsVoicePreset;
      };
      await window.__TAURI_INTERNALS__!.invoke("update_setting", {
        update: {
          key: "tts_voice_selection",
          value: {
            kind: "configured",
            voice: { ...selection.voice, voice_id: "next-voice" },
          },
        },
      });
    });
    await expect(
      bar.getByRole("button", { name: "Resume", exact: true }),
    ).toBeVisible();
    await page.evaluate(() => window.__voxJotFinishReaderRender());
    await expect
      .poll(() =>
        page.evaluate(() =>
          window.__voxJotAudioElements.every(
            (audio) => audio.paused && !audio.getAttribute("src"),
          ),
        ),
      )
      .toBe(true);
    await bar.getByRole("button", { name: "Resume", exact: true }).click();
    await expect
      .poll(() =>
        page.evaluate(() =>
          window.__voxJotAudioElements.some(
            (audio) => !audio.paused && audio.readyState >= 2,
          ),
        ),
      )
      .toBe(true);
    const rates = await page.evaluate(() =>
      window.__voxJotCommandCalls
        .filter((call) => call.cmd === "synthesize_reader_audio_unit")
        .map((call) => call.args.playbackRate),
    );
    expect(rates.slice(0, 3)).toEqual([1, 1, 1]);
    expect(rates.slice(3)).toEqual([1, 1, 1]);
  });

  test("Reader resets transform results on a same-book visit and ignores an older failure", async ({
    page,
  }) => {
    await bootApp(page, {
      readerDocuments: [storedReaderDocument],
      readerDelayedOperations: ["transform"],
    });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await openBook(page);
    await page.getByRole("button", { name: "Transform", exact: true }).click();
    await page.getByRole("button", { name: "Summarize", exact: true }).click();
    await page.keyboard.press("Escape");
    await reopenBook(page);
    await page.getByRole("button", { name: "Transform", exact: true }).click();
    await page.getByRole("button", { name: "Clean up", exact: true }).click();
    await expect(
      page.getByText("Controlled Reader summary", { exact: true }),
    ).toBeVisible();
    await page.evaluate(() =>
      window.__voxJotFinishReaderOperation("transform", 0, "failed"),
    );
    await expect(
      page.getByText("Controlled Reader summary", { exact: true }),
    ).toBeVisible();
    await expect(
      page.getByText("Old Reader transform failed.", { exact: true }),
    ).toHaveCount(0);
  });
  test("Reader Listen cancels on clear and modal close, and stale speech errors stay retired", async ({
    page,
  }) => {
    await bootApp(page, {
      readerDocuments: [storedReaderDocument],
      readerDelayedOperations: ["listen"],
    });
    await page.getByRole("button", { name: "Reader", exact: true }).click();
    await openBook(page);
    await page.getByRole("button", { name: "Transform", exact: true }).click();
    await page.getByRole("button", { name: "Summarize", exact: true }).click();
    await page.getByRole("button", { name: "Listen", exact: true }).click();
    const first = await page.evaluate(
      () =>
        window.__voxJotCommandCalls.find(
          (call) => call.cmd === "tts_speak_reader_document",
        )!.args.work,
    );
    await page
      .getByRole("button", { name: "Clear result", exact: true })
      .click();
    await expect
      .poll(() =>
        page.evaluate(
          (work) =>
            window.__voxJotCommandCalls.some(
              (call) =>
                call.cmd === "cancel_reader_work" &&
                JSON.stringify(call.args.work) === JSON.stringify(work),
            ),
          first,
        ),
      )
      .toBe(true);
    await page.getByRole("button", { name: "Clean up", exact: true }).click();
    await page.evaluate(() =>
      window.__voxJotFinishReaderOperation("listen", 0, "failed"),
    );
    await expect(
      page.getByText("Old Reader listen failed.", { exact: true }),
    ).toHaveCount(0);
    await page.evaluate(() => window.__voxJotDelayReaderOperation("listen"));
    await page.getByRole("button", { name: "Listen", exact: true }).click();
    const current = await page.evaluate(
      () =>
        window.__voxJotCommandCalls
          .filter((call) => call.cmd === "tts_speak_reader_document")
          .at(-1)!.args.work,
    );
    await page.keyboard.press("Escape");
    await expect
      .poll(() =>
        page.evaluate(
          (work) =>
            window.__voxJotCommandCalls.some(
              (call) =>
                call.cmd === "cancel_reader_work" &&
                JSON.stringify(call.args.work) === JSON.stringify(work),
            ),
          current,
        ),
      )
      .toBe(true);
    await page.evaluate(() =>
      window.__voxJotFinishReaderOperation("listen", 1, "failed"),
    );
    await page.getByRole("button", { name: "Transform", exact: true }).click();
    await expect(
      page.getByText("Old Reader listen failed.", { exact: true }),
    ).toHaveCount(0);
    await page.getByRole("button", { name: "Make notes", exact: true }).click();
    await page.getByRole("button", { name: "Listen", exact: true }).click();
    await expect(
      page.getByText("Controlled Reader summary", { exact: true }),
    ).toBeVisible();
  });
});

test("voice inventories share one pending and cached request across Listen, Studio, Reader and the model picker", async ({
  page,
}) => {
  const scenario = voiceControlScenario(false);
  await bootApp(page, { ...scenario, delayedTtsVoices: true });
  await openVoiceTuning(page);
  await expect
    .poll(() => callCount(page, "get_tts_voices_for_selection"))
    .toBe(1);
  await page.getByRole("button", { name: "Studio", exact: true }).click();
  await page.getByRole("tab", { name: "Dictate", exact: true }).click();
  await page.getByRole("button", { name: "Reader", exact: true }).click();
  await expect(
    page.getByText("No documents yet.", { exact: true }),
  ).toBeVisible();
  expect(await callCount(page, "get_tts_voices_for_selection")).toBe(1);
  await page.evaluate(() =>
    window.__voxJotFinishVoiceInventory("Shared Heart"),
  );
  await openVoiceTuning(page);
  await page.getByRole("button", { name: "Voices", exact: true }).click();
  await expect(
    page.getByText("Shared Heart", { exact: true }).first(),
  ).toBeVisible();
  expect(await callCount(page, "get_tts_voices_for_selection")).toBe(1);
  expect(await callCount(page, "refresh_tts_voices")).toBe(0);
});

test("failed voice inventories remain visible and keyboard retry updates every consumer", async ({
  page,
}) => {
  const scenario = voiceControlScenario(false);
  await bootApp(page, { ...scenario, ttsVoiceFailures: 2 });
  await openVoiceTuning(page);
  await expect(
    page.getByRole("status").filter({ hasText: "Voice listing unavailable." }),
  ).toBeVisible();
  expect(await callCount(page, "get_tts_voices_for_selection")).toBe(2);
  const retry = page.getByRole("button", { name: "Try again", exact: true });
  await retry.focus();
  await page.keyboard.press("Enter");
  await expect(
    page.getByRole("status").filter({ hasText: "Voice listing unavailable." }),
  ).toHaveCount(0);
  await expect
    .poll(() => callCount(page, "get_tts_voices_for_selection"))
    .toBe(3);
  await page.getByRole("tab", { name: "Dictate", exact: true }).click();
  await page.getByRole("button", { name: "Reader", exact: true }).click();
  await expect(
    page.getByText("Voice listing unavailable.", { exact: false }),
  ).toHaveCount(0);
  expect(await callCount(page, "get_tts_voices_for_selection")).toBe(3);
});

test("storage invalidation drains an old voice request and refreshes its explicit canonical selection", async ({
  page,
}) => {
  await bootApp(page, {
    ...voiceControlScenario(false),
    delayedTtsVoices: true,
  });
  await openVoiceTuning(page);
  await expect
    .poll(() => callCount(page, "get_tts_voices_for_selection"))
    .toBe(1);
  await page.evaluate(() =>
    window.__voxJotEmit("external-model-storage-changed", {}),
  );
  expect(await callCount(page, "get_tts_voices_for_selection")).toBe(1);
  await page.evaluate(() =>
    window.__voxJotFinishVoiceInventory("Obsolete Heart"),
  );
  await expect
    .poll(() => callCount(page, "get_tts_voices_for_selection"))
    .toBe(2);
  await page.evaluate(() =>
    window.__voxJotFinishVoiceInventory("Current Heart"),
  );
  await page.getByRole("button", { name: "Voices", exact: true }).click();
  await expect(
    page.getByText("Current Heart", { exact: true }).first(),
  ).toBeVisible();
  await expect(page.getByText("Obsolete Heart", { exact: true })).toHaveCount(
    0,
  );
  const calls = await page.evaluate(() =>
    window.__voxJotCommandCalls.filter(
      (call) => call.cmd === "get_tts_voices_for_selection",
    ),
  );
  expect(calls).toHaveLength(2);
  expect(calls[1].args).toEqual({ ...calls[0].args, refresh: false });
  expect(await callCount(page, "set_tts_platform_selection")).toBe(0);
});

function catalogMaterializationScenario(): ScenarioOverrides {
  const scenario = voiceControlScenario(false);
  const preset = scenario.ttsPresets![0];
  const catalog = {
    ...preset,
    id: "catalog-heart",
    label: "Catalog Heart",
    voice_id: "heart",
    voice_label_snapshot: "Heart",
    tuning: { ...preset.tuning, tempo_rate: 1 },
  };
  return {
    ...scenario,
    readerDocuments: [storedReaderDocument],
    catalogMaterializationResult: catalog,
    ttsVoices: [
      {
        id: "heart",
        label: "Heart",
        locale: "en",
        engine: "sidecar",
        installed: true,
        available: true,
      },
    ],
  };
}
async function openReaderCatalogChoice(page: Page) {
  await page.getByRole("tab", { name: "Dictate", exact: true }).click();
  await page.getByRole("button", { name: "Reader", exact: true }).click();
  await page
    .getByRole("button", { name: /research\.pdf/ })
    .first()
    .click();
  await expect(page.getByTestId("reader-document-view")).toBeVisible();
  await page
    .getByRole("button", { name: "Control test voice", exact: true })
    .click();
  await page.getByRole("option").filter({ hasText: "Heart" }).click();
}

test("catalog materialization is native and does not change the default used by Listen", async ({
  page,
}) => {
  await bootApp(page, catalogMaterializationScenario());
  await openReaderCatalogChoice(page);
  await expect(
    page.getByRole("button", { name: "Catalog Heart", exact: true }),
  ).toBeVisible();
  const calls = await page.evaluate(() =>
    window.__voxJotCommandCalls.filter(
      (call) => call.cmd === "materialize_tts_catalog_voice",
    ),
  );
  expect(calls).toHaveLength(1);
  expect(calls[0].args.selection).toMatchObject({
    provider_id: "mlx_chatterbox",
    model_id: "chatterbox",
    voice_id: "heart",
    voice_label_snapshot: "Heart",
  });
  expect(await callCount(page, "create_tts_voice_preset")).toBe(0);
  const current = (await page.evaluate(() =>
    window.__TAURI_INTERNALS__!.invoke("get_app_settings"),
  )) as Record<string, unknown>;
  expect(current.tts_voice_selection).toEqual({
    kind: "preset",
    preset_id: "control-test-preset",
  });
  await openVoiceTuning(page);
  await expect(
    page.getByRole("button", { name: "Preview current tuning", exact: true }),
  ).toBeVisible();
  await expect(
    page.getByText("Control test voice", { exact: true }).first(),
  ).toBeVisible();
});

test("failed catalog materialization stays inline and a keyboard retry preserves default selection", async ({
  page,
}) => {
  await bootApp(page, {
    ...catalogMaterializationScenario(),
    ttsMaterializationFailures: 1,
  });
  await openReaderCatalogChoice(page);
  await expect(page.getByRole("alert")).toContainText(
    "Could not save that voice",
  );
  const retry = page.getByRole("option").filter({ hasText: "Heart" });
  await retry.focus();
  await page.keyboard.press("Enter");
  await expect(
    page.getByRole("button", { name: "Catalog Heart", exact: true }),
  ).toBeVisible();
  expect(await callCount(page, "materialize_tts_catalog_voice")).toBe(2);
  const current = (await page.evaluate(() =>
    window.__TAURI_INTERNALS__!.invoke("get_app_settings"),
  )) as Record<string, unknown>;
  expect(current.tts_voice_selection).toEqual({
    kind: "preset",
    preset_id: "control-test-preset",
  });
});

test("closing a catalog choice retires its result and a later retry reuses the committed voice", async ({
  page,
}) => {
  await bootApp(page, {
    ...catalogMaterializationScenario(),
    delayedTtsMaterialization: true,
  });
  await openReaderCatalogChoice(page);
  await expect
    .poll(() => callCount(page, "materialize_tts_catalog_voice"))
    .toBe(1);
  await page.keyboard.press("Escape");
  await page.evaluate(() => window.__voxJotFinishTtsMaterialization());
  await expect(
    page.getByRole("button", { name: "Control test voice", exact: true }),
  ).toBeVisible();
  await page
    .getByRole("button", { name: "Control test voice", exact: true })
    .click();
  await page.getByRole("option", { name: /^Catalog Heart(?: |$)/ }).click();
  await expect(
    page.getByRole("button", { name: "Catalog Heart", exact: true }),
  ).toBeVisible();
  expect(await callCount(page, "materialize_tts_catalog_voice")).toBe(1);
});

test("an unselected saved library stays accessible and default activation failure is keyboard retryable", async ({
  page,
}) => {
  const scenario = voiceControlScenario(false);
  await bootApp(page, {
    ...scenario,
    settings: {
      ...scenario.settings,
      tts_voice_selection: {
        kind: "configured",
        voice: scenario.ttsPresets![0],
      },
    },
    ttsActivationFailures: 1,
    readerDocuments: [storedReaderDocument],
  });
  await page.getByRole("button", { name: "Reader", exact: true }).click();
  await page
    .getByRole("button", { name: /research\.pdf/ })
    .first()
    .click();
  await expect(
    page.getByRole("button", { name: "Default voice", exact: true }),
  ).toBeVisible();
  await page.getByRole("tab", { name: "Listen", exact: true }).click();
  await page.getByRole("button", { name: "Voice Design", exact: true }).click();
  await expect(
    page.getByRole("button", { name: "Tuning", exact: true }),
  ).toBeVisible();
  const voice = page
    .getByRole("button")
    .filter({ hasText: "Control test voice" })
    .first();
  await voice.focus();
  await page.keyboard.press("Enter");
  await expect(
    page.getByText("Could not select that saved voice. Try again.", {
      exact: true,
    }),
  ).toBeVisible();
  await voice.focus();
  await page.keyboard.press("Enter");
  await expect
    .poll(() => callCount(page, "set_active_tts_voice_preset"))
    .toBe(2);
  await expect(
    page.getByText("Could not select that saved voice. Try again.", {
      exact: true,
    }),
  ).toHaveCount(0);
  const current = (await page.evaluate(() =>
    window.__TAURI_INTERNALS__!.invoke("get_app_settings"),
  )) as Record<string, unknown>;
  expect(current.tts_voice_selection).toEqual({
    kind: "preset",
    preset_id: "control-test-preset",
  });
});

test("Story cast choices use the same native catalog materialization without activating it", async ({
  page,
}) => {
  await bootApp(page, catalogMaterializationScenario());
  await page.getByRole("tab", { name: "Listen", exact: true }).click();
  await page.getByRole("button", { name: "Studio", exact: true }).click();
  await page.getByRole("button", { name: "Cast", exact: true }).click();
  await page
    .getByRole("button", { name: "Control test voice", exact: true })
    .first()
    .click();
  await page.getByRole("option").filter({ hasText: "Heart" }).click();
  await expect(
    page.getByRole("button", { name: "Catalog Heart", exact: true }),
  ).toBeVisible();
  expect(await callCount(page, "materialize_tts_catalog_voice")).toBe(1);
  expect(await callCount(page, "create_tts_voice_preset")).toBe(0);
  const current = (await page.evaluate(() =>
    window.__TAURI_INTERNALS__!.invoke("get_app_settings"),
  )) as Record<string, unknown>;
  expect(current.tts_voice_selection).toEqual({
    kind: "preset",
    preset_id: "control-test-preset",
  });
});

test("a configured default remains tunable and previewable after removing every saved voice", async ({
  page,
}) => {
  const scenario = voiceControlScenario(false);
  scenario.settings = {
    ...scenario.settings,
    tts_voice_selection: { kind: "configured", voice: scenario.ttsPresets![0] },
  };
  scenario.ttsPresets = [];
  await bootApp(page, scenario);
  await openVoiceTuning(page);
  const preview = page.getByRole("button", {
    name: "Preview current tuning",
    exact: true,
  });
  await expect(preview).toBeEnabled();
  await preview.click();
  await expect
    .poll(() => callCount(page, "preview_tts_voice_preset_draft"))
    .toBe(1);
  const calls = await page.evaluate(() =>
    window.__voxJotCommandCalls.filter(
      (c) => c.cmd === "preview_tts_voice_preset_draft",
    ),
  );
  expect(calls[0].args.input).toMatchObject({
    provider_id: "mlx_chatterbox",
    model_id: "chatterbox",
  });
  const current = (await page.evaluate(() =>
    window.__TAURI_INTERNALS__!.invoke("get_app_settings"),
  )) as Record<string, unknown>;
  expect(current.tts_voice_presets).toEqual([]);
  expect(current.tts_voice_selection).toMatchObject({ kind: "configured" });
});

test("voice metadata and committed presets are shared across Listen Studio and Reader", async ({
  page,
}) => {
  await bootApp(page, {
    ...voiceControlScenario(false),
    delayedTtsVoices: true,
  });
  await openVoiceTuning(page);
  await expect.poll(() => callCount(page, "get_model_catalog")).toBe(1);
  await expect.poll(() => callCount(page, "list_tts_voice_profiles")).toBe(1);
  await page.getByRole("button", { name: "Studio", exact: true }).click();
  await expect(
    page.getByRole("button", { name: "Generate", exact: true }),
  ).toBeEnabled();
  await page.evaluate(() =>
    window.__voxJotFinishVoiceInventory("Shared voice"),
  );
  await page.getByRole("tab", { name: "Dictate", exact: true }).click();
  await page.getByRole("button", { name: "Reader", exact: true }).click();
  await expect(
    page.getByText("No documents yet.", { exact: true }),
  ).toBeVisible();
  await openVoiceTuning(page);
  expect(await callCount(page, "get_model_catalog")).toBe(1);
  expect(await callCount(page, "list_tts_voice_profiles")).toBe(1);
  expect(await callCount(page, "get_available_tts_packs")).toBe(1);
  expect(await callCount(page, "list_tts_voice_presets")).toBe(0);
});

test("catalog and profile errors remain independent and have targeted keyboard retry", async ({
  page,
}) => {
  await bootApp(page, {
    ...voiceControlScenario(false),
    ttsCatalogFailures: 1,
    ttsProfileFailures: 1,
  });
  await page.getByRole("tab", { name: "Listen", exact: true }).click();
  await page.getByRole("button", { name: "Voice Design", exact: true }).click();
  await expect(
    page.getByRole("status").filter({ hasText: "Model catalog unavailable." }),
  ).toBeVisible();
  await expect(
    page.getByRole("status").filter({ hasText: "Voice profiles unavailable." }),
  ).toBeVisible();
  const retry = page.getByRole("button", {
    name: "Try again — Speech models",
    exact: true,
  });
  await retry.focus();
  await page.keyboard.press("Enter");
  await expect(
    page.getByText("Model catalog unavailable.", { exact: false }),
  ).toHaveCount(0);
  await expect(
    page.getByRole("status").filter({ hasText: "Voice profiles unavailable." }),
  ).toBeVisible();
  expect(await callCount(page, "list_tts_voice_profiles")).toBe(1);
  await page
    .getByRole("button", { name: "Try again — Voice profiles", exact: true })
    .click();
  await expect(
    page.getByText("Voice profiles unavailable.", { exact: false }),
  ).toHaveCount(0);
  expect(await callCount(page, "list_tts_voice_profiles")).toBe(2);
  await page.getByRole("button", { name: "Tuning", exact: true }).click();
  await expect(
    page.getByRole("button", { name: "Preview current tuning", exact: true }),
  ).toBeEnabled();
});

test("Story retains a deleted cast voice as an explicit repair instead of silently selecting another voice", async ({
  page,
}) => {
  const scenario = catalogMaterializationScenario();
  const replacement = {
    ...scenario.ttsPresets![0],
    id: "replacement-voice",
    label: "Replacement voice",
  };
  await bootApp(page, scenario);
  await page.getByRole("tab", { name: "Listen", exact: true }).click();
  await page.getByRole("button", { name: "Studio", exact: true }).click();
  await page.getByRole("button", { name: "Cast", exact: true }).click();
  await expect(
    page
      .getByRole("button", { name: "Control test voice", exact: true })
      .first(),
  ).toBeVisible();
  await page.evaluate(async (voice) => {
    await window.__TAURI_INTERNALS__!.invoke("update_setting", {
      update: { key: "tts_voice_presets", value: [voice] },
    });
  }, replacement);
  await expect(
    page
      .getByRole("button", { name: "Voice unavailable", exact: true })
      .first(),
  ).toBeVisible();
  await expect(
    page.getByText('Choose a saved voice preset for "Narrator".', {
      exact: true,
    }),
  ).toBeVisible();
  const draft = await page.evaluate(() =>
    JSON.parse(localStorage.getItem("vox-jot-story-studio-draft-v1")!),
  );
  expect(
    draft.cast.every(
      (member: { presetId: string }) =>
        member.presetId === "control-test-preset",
    ),
  ).toBe(true);
  await page
    .getByRole("button", { name: "Voice unavailable", exact: true })
    .first()
    .click();
  await page.getByRole("option").filter({ hasText: "Heart" }).click();
  await expect(
    page.getByRole("button", { name: "Catalog Heart", exact: true }),
  ).toBeVisible();
  const repaired = await page.evaluate(() =>
    JSON.parse(localStorage.getItem("vox-jot-story-studio-draft-v1")!),
  );
  expect(repaired.cast[0].presetId).toBe("catalog-heart");
  expect(repaired.cast[1].presetId).toBe("control-test-preset");
  expect(await callCount(page, "list_tts_voice_presets")).toBe(0);
});

test("Reader and Story expose a failed catalog even with a saved library and retry the shared resource", async ({
  page,
}) => {
  await bootApp(page, {
    ...voiceControlScenario(false),
    ttsCatalogFailures: 1,
  });
  await page.getByRole("button", { name: "Reader", exact: true }).click();
  await expect(
    page.getByRole("status").filter({ hasText: "Model catalog unavailable." }),
  ).toBeVisible();
  await page.getByRole("tab", { name: "Listen", exact: true }).click();
  await page.getByRole("button", { name: "Studio", exact: true }).click();
  await expect(
    page.getByRole("status").filter({ hasText: "Model catalog unavailable." }),
  ).toBeVisible();
  await page
    .getByRole("button", { name: "Try again — Speech models", exact: true })
    .click();
  await expect(
    page.getByText("Model catalog unavailable.", { exact: false }),
  ).toHaveCount(0);
  expect(await callCount(page, "get_model_catalog")).toBe(2);
  await page.getByRole("tab", { name: "Dictate", exact: true }).click();
  await page.getByRole("button", { name: "Reader", exact: true }).click();
  await expect(
    page.getByText("Model catalog unavailable.", { exact: false }),
  ).toHaveCount(0);
  expect(await callCount(page, "get_model_catalog")).toBe(2);
});

test("Model Hub uses the same retryable catalog owner and canonical saved library", async ({
  page,
}) => {
  await bootApp(page, {
    ...voiceControlScenario(false),
    ttsCatalogFailures: 1,
  });
  await openTtsModelHub(page);
  await expect(
    page.getByRole("status").filter({ hasText: "Model catalog unavailable." }),
  ).toBeVisible();
  await page
    .getByRole("button", { name: "Try again — Speech models", exact: true })
    .click();
  await expect(
    page.getByText("Model catalog unavailable.", { exact: false }),
  ).toHaveCount(0);
  const ttsReads = await page.evaluate(() =>
    window.__voxJotCommandCalls.filter(
      (call) => call.cmd === "get_model_catalog" && call.args.domain === "tts",
    ),
  );
  expect(ttsReads).toHaveLength(2);
  expect(await callCount(page, "list_tts_voice_presets")).toBe(0);
});

test("a failed profile inventory cannot clear the configured clone from a preview", async ({
  page,
}) => {
  const scenario = voiceControlScenario(false);
  const preset = scenario.ttsPresets![0];
  preset.voice_profile_id = "configured-clone";
  preset.voice_label_snapshot = "Configured clone";
  scenario.modelOverview!.tts.models[0].capabilities.supports_voice_cloning = true;
  await bootApp(page, { ...scenario, ttsProfileFailures: 1 });
  await openVoiceTuning(page);
  await expect(
    page.getByRole("status").filter({ hasText: "Voice profiles unavailable." }),
  ).toBeVisible();
  await page
    .getByRole("button", { name: "Preview current tuning", exact: true })
    .click();
  await expect
    .poll(() => callCount(page, "preview_tts_voice_preset_draft"))
    .toBe(1);
  const calls = await page.evaluate(() =>
    window.__voxJotCommandCalls.filter(
      (call) => call.cmd === "preview_tts_voice_preset_draft",
    ),
  );
  expect(calls[0].args.input.voice_profile_id).toBe("configured-clone");
  expect(calls[0].args.input.model_id).toBe(preset.model_id);
});
