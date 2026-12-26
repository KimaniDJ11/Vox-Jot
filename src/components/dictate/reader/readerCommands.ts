import {
  type ReaderOpenedDocument,
  type ReaderOpenedVisit,
  type ReaderWorkIntent,
  type WebPlaybackIntent,
  type ReaderAudioCacheUnit,
  type ReaderAudiobookChapter,
  commands,
} from "@/bindings";
import type { ReaderLibraryItem } from "./readerLibrary";
import type { ReaderRenderedPage } from "./ReaderPageView";
import { unwrapCommandResult } from "@/lib/commandResult";
import { readerItemFromStoredDocument } from "./readerLibrary";
import { readerErrorMessage } from "../file-workspace/errors";
import type { ReaderSessionBridge } from "./ReaderDocumentSession";

export type ReaderDocumentHandle = ReaderOpenedDocument["handle"];

export async function readReaderDocument(
  path: string,
  visit: string,
): Promise<ReaderOpenedVisit> {
  return unwrapCommandResult(commands.readReaderDocument(path, visit));
}

function observeControl(work: Promise<unknown>) {
  void work.catch((error) =>
    console.warn("Reader cancellation failed:", error),
  );
}

export const readerSessionBridge: ReaderSessionBridge = {
  reserveVisit: () => unwrapCommandResult(commands.reserveReaderVisit()),
  closeVisit: (visit) => observeControl(commands.closeReaderVisit(visit)),
  advanceAudio: (visit, revision) =>
    observeControl(
      unwrapCommandResult(commands.advanceReaderAudioContext(visit, revision)),
    ),
  cancelWork: (work) =>
    observeControl(unwrapCommandResult(commands.cancelReaderWork(work))),
};

export async function listReaderDocuments(): Promise<ReaderLibraryItem[]> {
  const documents = await unwrapCommandResult(commands.listReaderDocuments());
  return documents.map(readerItemFromStoredDocument);
}

export async function removeStoredReaderDocument(id: string): Promise<void> {
  await unwrapCommandResult(commands.removeReaderDocument(id));
}

export function synthesizeReaderUnit(
  document: ReaderDocumentHandle,
  intent: WebPlaybackIntent,
  unit: ReaderAudioCacheUnit,
  playbackRate: number,
  language: string | null,
) {
  return unwrapCommandResult(
    commands.synthesizeReaderAudioUnit(
      intent,
      document,
      unit,
      playbackRate,
      language,
    ),
  );
}

function pageCoordinate(value: number | null): number {
  if (value === null || !Number.isFinite(value)) {
    throw new Error("Reader page contains invalid geometry.");
  }
  return value;
}

/** Convert native geometry once, before it reaches the page renderer. */
export async function renderReaderPage(
  work: ReaderWorkIntent,
  document: ReaderDocumentHandle,
  pageIndex: number,
): Promise<ReaderRenderedPage> {
  const page = await unwrapCommandResult(
    commands.renderReaderPage(work, document, pageIndex, 2),
  );
  return {
    index: page.index,
    width: pageCoordinate(page.width),
    height: pageCoordinate(page.height),
    scale: pageCoordinate(page.scale),
    imageDataUrl: page.image_data_url,
    words: page.words.map((word) => ({
      text: word.text,
      x0: pageCoordinate(word.x0),
      y0: pageCoordinate(word.y0),
      x1: pageCoordinate(word.x1),
      y1: pageCoordinate(word.y1),
    })),
  };
}

export type ReaderAudiobookFormat = "wav" | "mp3" | "m4b";

export function exportReaderAudiobook(request: {
  work: ReaderWorkIntent;
  document: ReaderDocumentHandle;
  chapters: ReaderAudiobookChapter[];
  outputPath: string;
  format: ReaderAudiobookFormat;
  playbackRate: number;
  language: string | null;
  title: string;
  author: string | null;
  coverDataUrl: string | null;
}) {
  return unwrapCommandResult(commands.exportReaderAudiobook(request));
}

export async function speakReaderTextWithPreset(
  text: string,
  presetId: string | null,
  playbackRate = 1,
): Promise<void> {
  const trimmed = text.trim();
  if (!trimmed) return;

  const fallback = "Reader playback failed.";
  const result = await commands.ttsSpeakReader(
    trimmed,
    null,
    presetId,
    playbackRate,
    "reader_document",
    false,
  );
  if (result.status === "error") {
    throw new Error(readerErrorMessage(result.error, fallback));
  }
}

export async function speakReaderDocumentText(
  work: ReaderWorkIntent,
  document: ReaderDocumentHandle,
  text: string,
  presetId: string | null,
  playbackRate: number,
  locale: string | null,
): Promise<void> {
  await unwrapCommandResult(
    commands.ttsSpeakReaderDocument(
      work,
      document,
      text,
      presetId,
      playbackRate,
      locale,
    ),
  );
}
