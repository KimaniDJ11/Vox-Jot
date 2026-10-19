import type { ReaderDocument, ReaderStoredDocument } from "@/bindings";
import type { ReaderLibraryItem } from "@/lib/readerLibraryStorage";
import type { ReaderLibrarySort } from "../file-workspace/types";

export function readerItemFromDocument(
  document: ReaderDocument,
): ReaderLibraryItem {
  return {
    id: document.id,
    path: document.path,
    name: document.name,
    kind: document.kind,
    sizeBytes: document.size_bytes,
    sourceModifiedMs: document.source_modified_ms,
    wordCount: document.word_count,
    pageCount: document.page_count,
    sectionCount: document.sections.length,
    extractionEngine: document.extraction_engine,
    thumbnailDataUrl: document.thumbnail_data_url,
    openedAt: Date.now(),
  };
}

export function readerItemFromStoredDocument(
  document: ReaderStoredDocument,
): ReaderLibraryItem {
  return {
    id: document.id,
    path: document.path,
    name: document.name,
    kind: document.kind,
    sizeBytes: document.size_bytes,
    sourceModifiedMs: document.source_modified_ms,
    wordCount: document.word_count,
    pageCount: document.page_count,
    sectionCount: document.section_count,
    extractionEngine: document.extraction_engine,
    thumbnailDataUrl: document.thumbnail_data_url,
    openedAt: document.updated_at_ms,
  };
}

/**
 * A successful native library read replaces the browser cache, including an
 * empty list. Ignore a response that started before a later local edit.
 */
export function readerLibraryAfterNativeList(
  nativeItems: readonly ReaderLibraryItem[],
  requestedEpoch: number,
  currentEpoch: number,
): ReaderLibraryItem[] | null {
  if (requestedEpoch !== currentEpoch) return null;
  return [...nativeItems];
}

export function readerLibraryWithoutItem(
  items: readonly ReaderLibraryItem[],
  removed: { id: string; path: string },
): ReaderLibraryItem[] {
  return items.filter(
    (existing) => existing.id !== removed.id && existing.path !== removed.path,
  );
}

export function readerRequestIsCurrent(
  requestGeneration: number,
  currentGeneration: number,
): boolean {
  return requestGeneration === currentGeneration;
}

export function upsertReaderLibraryItem(
  items: ReaderLibraryItem[],
  item: ReaderLibraryItem,
): ReaderLibraryItem[] {
  return [
    item,
    ...items.filter(
      (existing) => existing.id !== item.id && existing.path !== item.path,
    ),
  ].slice(0, 48);
}

export function sortReaderLibrary(
  items: ReaderLibraryItem[],
  sort: ReaderLibrarySort,
): ReaderLibraryItem[] {
  const sorted = [...items];
  switch (sort) {
    case "name_asc":
      return sorted.sort((a, b) => a.name.localeCompare(b.name));
    case "name_desc":
      return sorted.sort((a, b) => b.name.localeCompare(a.name));
    case "oldest":
      return sorted.sort((a, b) => a.openedAt - b.openedAt);
    case "largest":
      return sorted.sort((a, b) => b.sizeBytes - a.sizeBytes);
    case "smallest":
      return sorted.sort((a, b) => a.sizeBytes - b.sizeBytes);
    case "recent":
    default:
      return sorted.sort((a, b) => b.openedAt - a.openedAt);
  }
}
