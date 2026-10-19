import { describe, expect, it } from "vitest";
import type { ReaderLibraryItem } from "@/lib/readerLibraryStorage";
import {
  readerLibraryAfterNativeList,
  readerLibraryWithoutItem,
  readerRequestIsCurrent,
} from "./readerLibrary";

function item(id: string, path = `/${id}.pdf`): ReaderLibraryItem {
  return {
    id,
    path,
    name: id,
    kind: "pdf",
    sizeBytes: 1,
    sourceModifiedMs: null,
    wordCount: 1,
    pageCount: 1,
    sectionCount: 1,
    extractionEngine: "test",
    thumbnailDataUrl: null,
    openedAt: 1,
  };
}

describe("Reader library reconciliation", () => {
  it("replaces the browser cache with a successful native list, including empty", () => {
    expect(readerLibraryAfterNativeList([], 0, 0)).toEqual([]);
    expect(readerLibraryAfterNativeList([item("book")], 2, 2)).toEqual([
      item("book"),
    ]);
  });

  it("drops a native response that started before a later local edit", () => {
    expect(readerLibraryAfterNativeList([item("stale")], 0, 1)).toBeNull();
  });

  it("accepts only the latest document open", () => {
    expect(readerRequestIsCurrent(2, 2)).toBe(true);
    expect(readerRequestIsCurrent(1, 2)).toBe(false);
  });

  it("keeps a document when removal matches a different id and path", () => {
    const kept = item("kept", "/kept.pdf");
    const removed = item("gone", "/gone.pdf");
    expect(readerLibraryWithoutItem([kept, removed], removed)).toEqual([kept]);
  });

  it("removes a document that shares either the stored id or path", () => {
    const samePath = item("copy", "/gone.pdf");
    expect(
      readerLibraryWithoutItem([samePath], { id: "copy", path: "/other.pdf" }),
    ).toEqual([]);
    expect(
      readerLibraryWithoutItem([samePath], { id: "other", path: "/gone.pdf" }),
    ).toEqual([]);
  });
});
