import { describe, expect, it, vi } from "vitest";
const native = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => native);
import {
  readReaderDocument,
  removeStoredReaderDocument,
  renderReaderPage,
  synthesizeReaderUnit,
  exportReaderAudiobook,
  readerSessionBridge,
  speakReaderTextWithPreset,
  speakReaderDocumentText,
} from "./readerCommands";

const handle = "00000000-0000-4000-8000-000000000001";
const pageWork = {
  visit: "visit",
  kind: { page: 0 },
  revision: 1,
  audio_revision: 0,
};

describe("Reader native contracts", () => {
  it("reserves an opening and forwards native visit invalidation", async () => {
    native.invoke.mockClear();
    native.invoke.mockResolvedValueOnce("reserved-visit");
    expect(await readerSessionBridge.reserveVisit()).toBe("reserved-visit");
    native.invoke.mockResolvedValue(null);
    const work = {
      visit: "visit",
      kind: "prepare" as const,
      revision: 4,
      audio_revision: 2,
    };
    readerSessionBridge.advanceAudio("visit", 2);
    readerSessionBridge.cancelWork(work);
    readerSessionBridge.closeVisit("visit");
    await Promise.resolve();
    expect(native.invoke.mock.calls).toEqual([
      ["reserve_reader_visit"],
      ["advance_reader_audio_context", { visit: "visit", revision: 2 }],
      ["cancel_reader_work", { work }],
      ["close_reader_visit", { visit: "visit" }],
    ]);
    native.invoke.mockClear();
  });
  it("uses the generation handle and default narration settings", async () => {
    native.invoke.mockResolvedValue(null);
    await readReaderDocument("/docs/book.pdf", "visit");
    await removeStoredReaderDocument("book");
    const unit = { id: "unit", text: "Hello", preset_id: "voice" };
    const intent = {
      window_epoch: 1,
      request_sequence: 42,
      interruption_epoch: 0,
    };
    await synthesizeReaderUnit(handle, intent, unit, 1.25, "en");
    await speakReaderTextWithPreset("  Hello  ", "voice");
    expect(native.invoke.mock.calls).toEqual([
      [
        "read_reader_document",
        { sourcePath: "/docs/book.pdf", visit: "visit" },
      ],
      ["remove_reader_document", { id: "book" }],
      [
        "synthesize_reader_audio_unit",
        {
          intent,
          document: handle,
          unit,
          playbackRate: 1.25,
          language: "en",
        },
      ],
      [
        "tts_speak_reader",
        {
          text: "Hello",
          locale: null,
          presetId: "voice",
          playbackRate: 1,
          trigger: "reader_document",
          rememberLastOutput: false,
        },
      ],
    ]);
  });

  it("exports ordered chapters with the selected voice, format and document metadata", async () => {
    native.invoke.mockResolvedValue({ output_path: "/export/book.m4b" });
    const request = {
      work: {
        visit: "visit",
        kind: "export" as const,
        revision: 1,
        audio_revision: 1,
      },
      document: handle,
      chapters: [
        {
          title: "Chapter one",
          units: [{ id: "u", text: "Hello", preset_id: "voice" }],
        },
      ],
      outputPath: "/export/book.m4b",
      format: "m4b" as const,
      playbackRate: 1,
      language: null,
      title: "Book",
      author: null,
      coverDataUrl: null,
    };
    await expect(exportReaderAudiobook(request)).resolves.toEqual({
      output_path: "/export/book.m4b",
    });
    expect(native.invoke).toHaveBeenCalledWith("export_reader_audiobook", {
      request,
    });
  });

  it("converts native page geometry to the renderer contract", async () => {
    native.invoke.mockResolvedValue({
      index: 0,
      width: 600,
      height: 800,
      scale: 2,
      image_data_url: "data:image/png;base64,example",
      words: [{ text: "Hello", x0: 1, y0: 2, x1: 3, y1: 4 }],
    });
    const page = await renderReaderPage(pageWork, handle, 0);
    expect(page.imageDataUrl).toBe("data:image/png;base64,example");
    expect(page.words[0]).toEqual({
      text: "Hello",
      x0: 1,
      y0: 2,
      x1: 3,
      y1: 4,
    });
    expect(native.invoke).toHaveBeenCalledWith("render_reader_page", {
      work: pageWork,
      document: handle,
      pageIndex: 0,
      scale: 2,
    });
  });

  it("surfaces native failures and invalid page geometry", async () => {
    native.invoke.mockRejectedValue("Document missing");
    await expect(readReaderDocument("missing.pdf", "visit")).rejects.toThrow(
      "Document missing",
    );
    native.invoke.mockResolvedValue({
      index: 0,
      width: null,
      height: 800,
      scale: 2,
      words: [],
    });
    await expect(renderReaderPage(pageWork, handle, 0)).rejects.toThrow(
      "invalid geometry",
    );
  });
});

it("scopes transformed-result Listen to its native document visit and preserves real failures", async () => {
  const work = {
    visit: "visit",
    kind: "listen" as const,
    revision: 3,
    audio_revision: 2,
  };
  native.invoke.mockClear();
  native.invoke.mockResolvedValue(null);
  await speakReaderDocumentText(work, handle, "Summary", "voice", 1.25, "en");
  expect(native.invoke).toHaveBeenCalledWith("tts_speak_reader_document", {
    work,
    document: handle,
    text: "Summary",
    presetId: "voice",
    playbackRate: 1.25,
    locale: "en",
  });
  native.invoke.mockRejectedValueOnce("Voice unavailable");
  await expect(
    speakReaderDocumentText(work, handle, "Summary", "voice", 1.25, "en"),
  ).rejects.toThrow("Voice unavailable");
});
