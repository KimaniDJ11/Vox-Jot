import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  ReaderPlaybackBar,
  type ReaderPlaybackBarProps,
} from "./ReaderPlaybackBar";
import alignmentModel from "../../../../src-tauri/resources/python/reader-alignment-model.json";
import { formatBytes } from "./readerPresentation";

vi.mock("./ReaderVoicePicker", () => ({ ReaderVoicePicker: () => null }));
vi.mock("@/components/model-hub/ModelListControls", () => ({
  SelectControl: () => null,
}));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (
      _key: string,
      options: { defaultValue: string; [name: string]: unknown },
    ) =>
      options.defaultValue.replace(/\{\{(\w+)\}\}/g, (_match, key: string) =>
        String(options[key] ?? ""),
      ),
  }),
}));

describe("Reader preparation feedback and retry", () => {
  let element: HTMLDivElement;
  let root: Root;
  let props: ReaderPlaybackBarProps;
  const render = () =>
    act(async () => root.render(<ReaderPlaybackBar {...props} />));
  const button = (label: string) =>
    [...element.querySelectorAll("button")].find(
      (b) => b.textContent === label,
    )!;
  beforeEach(() => {
    (
      globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
    ).IS_REACT_ACT_ENVIRONMENT = true;
    element = document.createElement("div");
    document.body.append(element);
    root = createRoot(element);
    props = {
      status: "idle",
      index: 0,
      total: 2,
      playbackRate: 1,
      audiobookFormat: "m4b",
      pageLabel: null,
      onToggle: vi.fn(),
      onStop: vi.fn(),
      onPrev: vi.fn(),
      onNext: vi.fn(),
      onSeek: vi.fn(),
      onPlaybackRateChange: vi.fn(),
      onAudiobookFormatChange: vi.fn(),
      presets: [],
      presetVoices: [],
      selectedPresetId: null,
      onSelectPreset: vi.fn(),
      onCreatePresetFromVoice: vi.fn(),
      audioCacheStatus: null,
      isPreparingAudio: false,
      alignmentOutcome: null,
      onPrepareAudio: vi.fn(),
      onExportAudio: vi.fn(),
      isExportingAudio: false,
      exportDisabled: false,
      onCopySection: vi.fn(),
      copyFeedback: false,
      documentLanguage: "auto",
      readerLanguageOptions: [],
      onDocumentLanguageChange: vi.fn(),
      selectedReaderLanguageLabel: "Auto",
    };
  });
  afterEach(async () => {
    await act(async () => root.unmount());
    element.remove();
  });
  it("shows the canonical first-use size and keeps audio-ready timing setup accessible", async () => {
    props.audioCacheStatus = {
      total_count: 2,
      ready_count: 2,
      missing_count: 0,
    };
    await render();
    const prepare = button("Prepare word timings");
    expect(prepare.disabled).toBe(false);
    prepare.focus();
    expect(document.activeElement).toBe(prepare);
    expect(prepare.getAttribute("aria-describedby")).toBe(
      element.querySelector('[role="status"]')?.id,
    );
    expect(element.textContent).toContain(
      formatBytes(alignmentModel.files.reduce((sum, f) => sum + f.bytes, 0)),
    );
    await act(async () => prepare.click());
    expect(props.onPrepareAudio).toHaveBeenCalledOnce();
  });
  it("keeps failed timing preparation visibly retryable without disabling playback", async () => {
    props.audioCacheStatus = {
      total_count: 2,
      ready_count: 2,
      missing_count: 0,
    };
    props.alignmentOutcome = {
      status: "fallback",
      aligned_count: 1,
      pending_count: 1,
      reason: "Model preparation failed. Retry.",
    };
    await render();
    expect(element.querySelector('[role="status"]')?.textContent).toContain(
      "Model preparation failed. Retry.",
    );
    expect(button("Retry word timings").disabled).toBe(false);
    expect(button("Ready")).toBeUndefined();
    await act(async () => button("Retry word timings").click());
    expect(props.onPrepareAudio).toHaveBeenCalledOnce();
  });
  it("marks Ready only after actual precise completion and resets on context replacement", async () => {
    props.audioCacheStatus = {
      total_count: 2,
      ready_count: 2,
      missing_count: 0,
    };
    props.alignmentOutcome = { status: "succeeded", aligned_count: 2 };
    await render();
    expect(button("Ready").disabled).toBe(true);
    expect(element.textContent).toContain(
      "Precise word timings are ready for 2 parts.",
    );
    props.alignmentOutcome = null;
    await render();
    expect(button("Prepare word timings").disabled).toBe(false);
  });
  it("announces busy status and prevents duplicate preparation", async () => {
    props.isPreparingAudio = true;
    await render();
    expect(button("Preparing").disabled).toBe(true);
    expect(element.querySelector('[role="status"]')?.textContent).toContain(
      "Preparing audio and precise word timings",
    );
  });
});
