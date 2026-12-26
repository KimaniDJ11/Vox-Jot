import { act, StrictMode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { deferred } from "@/test/audioPlaybackFixture";
import {
  readerDocumentFixture,
  readerSessionBridgeFixture,
} from "@/test/readerDocumentFixture";
import { ReaderDocumentSession } from "./ReaderDocumentSession";
import { ReaderTransformTools } from "./ReaderTransformTools";

const f = vi.hoisted(() => ({ transform: vi.fn(), copy: vi.fn() }));
vi.mock("@/bindings", () => ({
  commands: { readerTransformText: f.transform },
}));
vi.mock("../../../lib/textOutput", () => ({ copyTextOutput: f.copy }));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (_key: string, options: { defaultValue: string }) =>
      options.defaultValue,
  }),
}));

describe("Reader transform visit ownership", () => {
  let root: Root;
  let element: HTMLDivElement;
  let session: ReaderDocumentSession;
  let document: ReturnType<typeof readerDocumentFixture>;
  let mounted: boolean;
  const onListen = vi.fn();
  const render = async () =>
    act(async () =>
      root.render(
        <StrictMode>
          <ReaderTransformTools
            key={session.getSnapshot().revision}
            session={session}
            scope={session.scope(document)}
            audioScope={session.scope(document)}
            documentText={document.text}
            onListen={onListen}
          />
        </StrictMode>,
      ),
    );
  const button = (label: string) =>
    [...element.querySelectorAll("button")].find(
      (item) => item.textContent === label,
    )!;
  const click = async (label: string) => act(async () => button(label).click());
  beforeEach(() => {
    (
      globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
    ).IS_REACT_ACT_ENVIRONMENT = true;
    element = window.document.createElement("div");
    window.document.body.append(element);
    root = createRoot(element);
    mounted = true;
    session = new ReaderDocumentSession(readerSessionBridgeFixture());
    document = readerDocumentFixture();
    session.acceptOpen(session.beginOpen(document.path), document);
    f.transform.mockReset();
    f.copy.mockReset();
    onListen.mockReset();
    onListen.mockResolvedValue(undefined);
    f.transform.mockResolvedValue({ status: "ok", data: "Current summary" });
    f.copy.mockResolvedValue(undefined);
  });
  afterEach(async () => {
    if (mounted) await act(async () => root.unmount());
    element.remove();
    vi.useRealTimers();
  });

  it.each(["success", "failed"])(
    "ignores a late %s after reopening the same book and permits a new transform",
    async (outcome) => {
      const old = deferred<{ status: string; data?: string; error?: string }>();
      f.transform.mockReturnValueOnce(old.promise);
      await render();
      await click("Summarize");
      document = { ...document, text: "New source text" };
      session.acceptOpen(session.beginOpen(document.path), document);
      await render();
      await click("Clean up");
      expect(element.textContent).toContain("Current summary");
      await act(async () =>
        old.resolve(
          outcome === "success"
            ? { status: "ok", data: "Obsolete summary" }
            : { status: "error", error: "Obsolete failure" },
        ),
      );
      expect(element.textContent).not.toContain("Obsolete");
      expect(button("Summarize").disabled).toBe(false);
      await click("Listen");
      expect(onListen).toHaveBeenCalledWith(
        "Current summary",
        expect.objectContaining({ kind: "listen", visit: document.visit }),
        document.handle,
      );
    },
  );

  it("shows a current failure and retries normally", async () => {
    f.transform.mockResolvedValueOnce({
      status: "error",
      error: "Provider unavailable",
    });
    await render();
    await click("Summarize");
    expect(element.querySelector('[role="alert"]')?.textContent).toBe(
      "Provider unavailable",
    );
    await click("Summarize");
    expect(element.textContent).toContain("Current summary");
  });

  it("does not apply copy errors or feedback to a replacement visit", async () => {
    const copy = deferred<void>();
    f.copy.mockReturnValueOnce(copy.promise);
    await render();
    await click("Summarize");
    await click("Copy");
    session.acceptOpen(session.beginOpen(document.path), document);
    await render();
    await act(async () => copy.reject(new Error("Old copy error")));
    expect(element.textContent).not.toContain("Failed to copy");
    expect(element.textContent).not.toContain("Copied");
    await click("Summarize");
    await click("Copy");
    expect(element.textContent).toContain("Copied");
  });

  it("unmount retires the work while its native promise is still pending", async () => {
    const old = deferred<{ status: string; data: string }>();
    f.transform.mockReturnValue(old.promise);
    await render();
    await click("Summarize");
    await act(async () => root.unmount());
    mounted = false;
    await act(async () => old.resolve({ status: "ok", data: "Obsolete" }));
    root = createRoot(element);
    await render();
    mounted = true;
    expect(element.textContent).not.toContain("Obsolete");
    expect(button("Summarize").disabled).toBe(false);
  });

  it("clearing a result retires its pending copy feedback before a new transform", async () => {
    const copy = deferred<void>();
    f.copy.mockReturnValueOnce(copy.promise);
    await render();
    await click("Summarize");
    await click("Copy");
    await act(async () =>
      element
        .querySelector<HTMLButtonElement>('[aria-label="Clear result"]')!
        .click(),
    );
    await click("Clean up");
    await act(async () => copy.resolve());
    expect(element.textContent).not.toContain("Copied");
    await click("Copy");
    expect(element.textContent).toContain("Copied");
  });

  it("cancels transform on modal close and Listen on clear, with current failures retryable", async () => {
    const bridge = readerSessionBridgeFixture();
    session = new ReaderDocumentSession(bridge);
    session.acceptOpen(session.beginOpen(document.path), document);
    await render();
    await click("Summarize");
    expect(f.transform).toHaveBeenCalledWith(
      expect.objectContaining({ kind: "transform", visit: document.visit }),
      document.handle,
      document.text,
      "summarize",
    );
    const old = deferred<void>();
    onListen.mockReturnValueOnce(old.promise);
    await click("Listen");
    const work = onListen.mock.calls[0][1];
    await act(async () =>
      element
        .querySelector<HTMLButtonElement>('[aria-label="Clear result"]')!
        .click(),
    );
    expect(bridge.cancelWork).toHaveBeenCalledWith(work);
    await click("Clean up");
    await act(async () => old.reject(new Error("Obsolete speech failure")));
    expect(element.textContent).not.toContain("Obsolete speech failure");
    onListen.mockRejectedValueOnce(new Error("Voice unavailable"));
    await click("Listen");
    expect(element.querySelector('[role="alert"]')?.textContent).toBe(
      "Voice unavailable",
    );
    await click("Listen");
    expect(element.querySelector('[role="alert"]')).toBeNull();
    const pending = deferred<{ status: string; data: string }>();
    f.transform.mockReturnValueOnce(pending.promise);
    await click("Make notes");
    const transform =
      f.transform.mock.calls[f.transform.mock.calls.length - 1][0];
    await act(async () => root.unmount());
    mounted = false;
    expect(bridge.cancelWork).toHaveBeenCalledWith(transform);
    await act(async () => pending.resolve({ status: "ok", data: "Obsolete" }));
  });
});
