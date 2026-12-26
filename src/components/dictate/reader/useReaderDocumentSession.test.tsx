import { act, StrictMode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { readerDocumentFixture } from "@/test/readerDocumentFixture";
import { useReaderDocumentSession } from "./useReaderDocumentSession";

vi.mock("./readerCommands", () => ({
  readerSessionBridge: {
    reserveVisit: vi.fn().mockResolvedValue("reserved-visit"),
    closeVisit: vi.fn(),
    advanceAudio: vi.fn(),
    cancelWork: vi.fn(),
  },
}));

let root: Root;
let element: HTMLDivElement;
let model: ReturnType<typeof useReaderDocumentSession>;
let mounted = false;
function Harness() {
  model = useReaderDocumentSession();
  return (
    <output>
      {model.opening ? "opening" : (model.document?.text ?? "empty")}
    </output>
  );
}
beforeEach(() => {
  (
    globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
  ).IS_REACT_ACT_ENVIRONMENT = true;
  element = document.createElement("div");
  document.body.append(element);
  root = createRoot(element);
  mounted = true;
});
afterEach(async () => {
  if (mounted) await act(async () => root.unmount());
  element.remove();
});

it("projects a same-book replacement and does not revive callbacks after StrictMode teardown", async () => {
  await act(async () =>
    root.render(
      <StrictMode>
        <Harness />
      </StrictMode>,
    ),
  );
  const first = readerDocumentFixture();
  await act(async () => {
    model.session.acceptOpen(model.session.beginOpen(first.path), first);
  });
  const old = model.session.scope(first)!;
  const revision = model.revision;
  const replacement = { ...first, text: "Replacement document" };
  await act(async () => {
    model.session.acceptOpen(model.session.beginOpen(first.path), replacement);
  });
  expect(model.revision).toBeGreaterThan(revision);
  expect(element.textContent).toBe("Replacement document");
  expect(old.isCurrent()).toBe(false);
  const current = model.session.scope(replacement)!;
  await act(async () => root.unmount());
  mounted = false;
  expect(current.isCurrent()).toBe(false);
  expect(model.session.getSnapshot().document).toBeNull();
});

it("ignores a dropped open waiter after unmount", async () => {
  await act(async () => root.render(<Harness />));
  const document = readerDocumentFixture();
  let request: ReturnType<typeof model.session.beginOpen>;
  await act(async () => {
    request = model.session.beginOpen(document.path);
  });
  expect(element.textContent).toBe("opening");
  await act(async () => root.unmount());
  mounted = false;
  expect(model.session.acceptOpen(request!, document)).toBe(false);
  expect(model.session.getSnapshot().document).toBeNull();
});
