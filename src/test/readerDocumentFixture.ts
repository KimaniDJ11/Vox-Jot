import type { ReaderOpenedVisit as ReaderDocument } from "@/bindings";
import type { ReaderSessionBridge } from "@/components/dictate/reader/ReaderDocumentSession";
import { vi } from "vitest";

export function readerSessionBridgeFixture(): ReaderSessionBridge {
  return {
    reserveVisit: vi.fn().mockResolvedValue("reserved-visit"),
    closeVisit: vi.fn(),
    advanceAudio: vi.fn(),
    cancelWork: vi.fn(),
  };
}

export function readerDocumentFixture(
  id = "abc",
  text = "Reader fixture text.",
): ReaderDocument {
  return {
    id,
    visit: `visit-${id}`,
    handle: "00000000-0000-4000-8000-000000000001",
    path: `/${id}.txt`,
    name: `${id}.txt`,
    kind: "text",
    size_bytes: text.length,
    source_modified_ms: null,
    word_count: text.split(/\s+/).length,
    page_count: 0,
    extraction_engine: "fixture",
    thumbnail_data_url: null,
    text,
    pages: [],
    sections: [{ index: 0, title: "Fixture", text }],
  };
}
