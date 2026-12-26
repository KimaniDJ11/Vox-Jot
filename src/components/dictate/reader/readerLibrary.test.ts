import { describe, expect, it } from "vitest";
import type { ReaderLibraryItem } from "./readerLibrary";
import { sortReaderLibrary } from "./readerLibrary";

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

describe("Reader library projection", () => {
  it("sorts every native row without applying a browser retention limit", () => {
    const rows = Array.from({ length: 200 }, (_, i) => ({
      ...item(String(i)),
      openedAt: i,
    }));
    const sorted = sortReaderLibrary(rows, "recent");
    expect(sorted).toHaveLength(200);
    expect(sorted[0].openedAt).toBe(199);
    expect(rows[0].openedAt).toBe(0);
  });
});
