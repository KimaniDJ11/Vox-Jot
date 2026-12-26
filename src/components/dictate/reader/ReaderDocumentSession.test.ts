import { describe, expect, it, vi } from "vitest";
import {
  readerDocumentFixture,
  readerSessionBridgeFixture,
} from "@/test/readerDocumentFixture";
import { ReaderDocumentSession } from "./ReaderDocumentSession";

function opened() {
  const session = new ReaderDocumentSession(readerSessionBridgeFixture());
  const document = readerDocumentFixture();
  session.acceptOpen(session.beginOpen(document.path), document);
  return { session, document, scope: session.scope(document)! };
}

describe("Reader opening reservation ownership", () => {
  it("closes a reservation that arrives after teardown without starting the read", async () => {
    const bridge = readerSessionBridgeFixture();
    let resolve!: (visit: string) => void;
    vi.mocked(bridge.reserveVisit).mockReturnValue(
      new Promise((done) => {
        resolve = done;
      }),
    );
    const session = new ReaderDocumentSession(bridge);
    const request = session.beginOpen("/book.pdf");
    const reserved = session.reserveOpen(request);
    expect(session.reserveOpen(request)).toBe(reserved);
    session.clear();
    resolve("obsolete");
    expect(await reserved).toBeNull();
    expect(bridge.closeVisit).toHaveBeenCalledWith("obsolete");
    expect(bridge.reserveVisit).toHaveBeenCalledTimes(1);
    expect(session.getSnapshot().document).toBeNull();
  });

  it("cancels an active opening on replacement and ignores its stale finalizer", async () => {
    const bridge = readerSessionBridgeFixture();
    vi.mocked(bridge.reserveVisit)
      .mockResolvedValueOnce("old")
      .mockResolvedValueOnce("new");
    const session = new ReaderDocumentSession(bridge);
    const old = session.beginOpen("/book.pdf");
    expect(await session.reserveOpen(old)).toBe("old");
    const next = session.beginOpen("/book.pdf");
    expect(bridge.closeVisit).toHaveBeenCalledWith("old");
    expect(await session.reserveOpen(next)).toBe("new");
    session.finishOpen(old);
    expect(bridge.closeVisit).not.toHaveBeenCalledWith("new");
    const document = { ...readerDocumentFixture(), visit: "new" };
    expect(session.acceptOpen(next, document)).toBe(true);
    session.finishOpen(next);
    expect(bridge.closeVisit).not.toHaveBeenCalledWith("new");
    expect(session.scope(document)?.isCurrent()).toBe(true);
    session.clear();
    expect(bridge.closeVisit).toHaveBeenCalledWith("new");
  });

  it("releases failed reads and keeps the previous document available for retry", async () => {
    const bridge = readerSessionBridgeFixture();
    const session = new ReaderDocumentSession(bridge);
    const document = readerDocumentFixture();
    session.acceptOpen(session.beginOpen(document.path), document);
    const failed = session.beginOpen("/missing.pdf");
    await session.reserveOpen(failed);
    session.finishOpen(failed);
    expect(bridge.closeVisit).toHaveBeenCalledWith("reserved-visit");
    expect(bridge.closeVisit).not.toHaveBeenCalledWith(document.visit);
    expect(session.scope(document)?.isCurrent()).toBe(true);
    vi.mocked(bridge.reserveVisit).mockRejectedValueOnce(
      new Error("Reservation failed"),
    );
    const retry = session.beginOpen("/retry.pdf");
    await expect(session.reserveOpen(retry)).rejects.toThrow(
      "Reservation failed",
    );
    session.finishOpen(retry);
    expect(session.scope(document)?.isCurrent()).toBe(true);
  });

  it("confirmed removal cancels its pending read while another book stays independent", async () => {
    const bridge = readerSessionBridgeFixture();
    const session = new ReaderDocumentSession(bridge);
    const document = readerDocumentFixture();
    session.acceptOpen(session.beginOpen(document.path), document);
    const request = session.beginOpen("/new.pdf");
    await session.reserveOpen(request);
    const unrelated = session.beginRemoval(document.id, document.path)!;
    expect(bridge.closeVisit).not.toHaveBeenCalledWith("reserved-visit");
    session.finishRemoval(unrelated, false);
    session.beginRemoval("new", "/new.pdf");
    expect(bridge.closeVisit).toHaveBeenCalledWith("reserved-visit");
    expect(session.isOpening(request)).toBe(false);
  });
});

describe("Reader document visit ownership", () => {
  it("cancels native batches on context changes and preserves late-cleanup identity", () => {
    const bridge = readerSessionBridgeFixture();
    const session = new ReaderDocumentSession(bridge);
    const document = readerDocumentFixture();
    session.acceptOpen(session.beginOpen(document.path), document);
    session.invalidateRequests("audio:");
    const scope = session.scope(document)!;
    const prepare = session.nativeRequest(scope, "prepare")!;
    const exportJob = session.nativeRequest(scope, "export")!;
    expect(prepare.work.visit).toBe(document.visit);
    expect(session.nativeRequest(scope, "prepare")).toBeNull();
    session.invalidateRequests("audio:");
    expect(bridge.cancelWork).toHaveBeenCalledWith(prepare.work);
    expect(bridge.cancelWork).toHaveBeenCalledWith(exportJob.work);
    const next = session.nativeRequest(scope, "prepare")!;
    expect(next.work.audio_revision).toBeGreaterThan(
      prepare.work.audio_revision,
    );
    prepare.finish();
    expect(next.isCurrent()).toBe(true);
    expect(bridge.cancelWork).not.toHaveBeenCalledWith(next.work);
    next.finish();
    expect(bridge.cancelWork).toHaveBeenCalledWith(next.work);
  });

  it("suspends a visit on failed open/removal, closes replacements and rejected opens, and closes on teardown", () => {
    const bridge = readerSessionBridgeFixture();
    const session = new ReaderDocumentSession(bridge);
    const document = readerDocumentFixture();
    session.acceptOpen(session.beginOpen(document.path), document);
    const prepare = session.nativeRequest(session.scope(document), "prepare")!;
    const attempt = session.beginOpen("/missing.txt");
    expect(bridge.cancelWork).toHaveBeenCalledWith(prepare.work);
    session.finishOpen(attempt);
    expect(bridge.closeVisit).not.toHaveBeenCalledWith(document.visit);
    expect(
      session.nativeRequest(session.scope(document), "prepare"),
    ).not.toBeNull();
    const removal = session.beginRemoval(document.id, document.path)!;
    session.finishRemoval(removal, false);
    expect(session.scope(document)?.isCurrent()).toBe(true);
    expect(bridge.closeVisit).not.toHaveBeenCalledWith(document.visit);
    const oldOpen = session.beginOpen("/old.txt");
    const next = { ...document, visit: "next-visit" };
    session.acceptOpen(session.beginOpen(document.path), next);
    expect(bridge.closeVisit).toHaveBeenCalledWith(document.visit);
    const obsolete = { ...document, visit: "obsolete-visit" };
    expect(session.acceptOpen(oldOpen, obsolete)).toBe(false);
    expect(bridge.closeVisit).toHaveBeenCalledWith(obsolete.visit);
    expect(bridge.closeVisit).not.toHaveBeenCalledWith(next.visit);
    session.clear();
    expect(bridge.closeVisit).toHaveBeenCalledWith(next.visit);
  });
  it("retires file picker intents on a newer picker, open, or teardown", () => {
    const session = new ReaderDocumentSession(readerSessionBridgeFixture());
    const first = session.request(session.intent(), "open:picker")!;
    const next = session.request(session.intent(), "open:picker")!;
    expect(first.isCurrent()).toBe(false);
    expect(next.isCurrent()).toBe(true);
    session.beginOpen("/new.txt");
    expect(next.isCurrent()).toBe(false);
    const last = session.intent();
    session.clear();
    expect(last.isCurrent()).toBe(false);
  });
  it("rejects superseded opens and their finalizers, including the same path", () => {
    const { session, document } = opened();
    const first = session.beginOpen(document.path);
    const next = session.beginOpen(document.path);
    expect(session.acceptOpen(first, document)).toBe(false);
    session.finishOpen(first);
    expect(session.isOpening(next)).toBe(true);
    const replacement = { ...document, text: "New extraction" };
    expect(session.acceptOpen(next, replacement)).toBe(true);
    expect(session.getSnapshot().document).toBe(replacement);
    expect(session.scope(document)).toBeNull();
  });

  it("retires page, audio, transform, copy and export results at open intent", () => {
    const { session, document, scope } = opened();
    const requests = [
      "page:0",
      "audio:prepare",
      "audio:export",
      "transform:run",
      "copy",
    ].map((lane) => session.request(scope, lane)!);
    const next = session.beginOpen(document.path);
    expect(scope.isCurrent()).toBe(false);
    expect(session.scope(document)).toBeNull();
    expect(requests.every((request) => !request.isCurrent())).toBe(true);
    session.acceptOpen(next, document);
    expect(requests.every((request) => !request.isCurrent())).toBe(true);
    expect(session.scope(document)?.isCurrent()).toBe(true);
  });

  it("keeps the previous document usable after a failed or cancelled open", () => {
    const { session, document, scope } = opened();
    const next = session.beginOpen("/missing.pdf");
    session.finishOpen(next);
    expect(session.getSnapshot().document).toBe(document);
    expect(session.getSnapshot().opening).toBeNull();
    expect(scope.isCurrent()).toBe(false);
    expect(session.scope(document)?.isCurrent()).toBe(true);
  });

  it("isolates page lanes and prevents old finalizers from retiring replacements", () => {
    const { session, scope } = opened();
    const first = session.request(scope, "page:0")!;
    const other = session.request(scope, "page:1")!;
    const replacement = session.request(scope, "page:0")!;
    first.finish();
    expect(first.isCurrent()).toBe(false);
    expect(other.isCurrent()).toBe(true);
    expect(replacement.isCurrent()).toBe(true);
    replacement.finish();
    expect(replacement.isCurrent()).toBe(false);
  });

  it("admits one export per context and allows retry after completion or invalidation", () => {
    const { session, scope } = opened();
    const first = session.start(scope, "audio:export")!;
    expect(session.start(scope, "audio:export")).toBeNull();
    first.finish();
    const second = session.start(scope, "audio:export")!;
    const page = session.request(scope, "page:0")!;
    session.invalidateRequests("audio:");
    expect(second.isCurrent()).toBe(false);
    expect(page.isCurrent()).toBe(true);
    expect(session.start(scope, "audio:export")?.isCurrent()).toBe(true);
  });

  it("fences pending opens and active callbacks during removal, and permits retry on failure", () => {
    const { session, document, scope } = opened();
    const pending = session.beginOpen(document.path);
    const removal = session.beginRemoval(document.id, document.path)!;
    expect(session.beginRemoval(document.id, document.path)).toBeNull();
    expect(session.acceptOpen(pending, document)).toBe(false);
    expect(scope.isCurrent()).toBe(false);
    expect(session.scope(document)).toBeNull();
    expect(session.finishRemoval(removal, false)).toBe(false);
    expect(session.getSnapshot().document).toBe(document);
    expect(session.scope(document)?.isCurrent()).toBe(true);
    expect(session.beginRemoval(document.id, document.path)).not.toBeNull();
  });

  it("removes only the captured visit and preserves a later open", () => {
    const { session, document } = opened();
    const removal = session.beginRemoval(document.id, document.path)!;
    const next = readerDocumentFixture("def");
    session.acceptOpen(session.beginOpen(next.path), next);
    expect(session.finishRemoval(removal, true)).toBe(false);
    expect(session.getSnapshot().document).toBe(next);
    const removeNext = session.beginRemoval(next.id, next.path)!;
    expect(session.finishRemoval(removeNext, true)).toBe(true);
    expect(session.getSnapshot().document).toBeNull();
  });

  it("does not invalidate unrelated document work for a library removal", () => {
    const { session, scope } = opened();
    const page = session.request(scope, "page:0")!;
    const removal = session.beginRemoval("def", "/def.txt")!;
    expect(scope.isCurrent()).toBe(true);
    expect(page.isCurrent()).toBe(true);
    session.finishRemoval(removal, true);
    expect(page.isCurrent()).toBe(true);
  });

  it("invalidates every callback on teardown and can mount again without reviving them", () => {
    const { session, document, scope } = opened();
    const job = session.request(scope, "copy")!;
    const removal = session.beginRemoval("def", "/def.txt")!;
    const pending = session.beginOpen(document.path);
    session.clear();
    expect(job.isCurrent()).toBe(false);
    expect(session.acceptOpen(pending, document)).toBe(false);
    expect(session.isRemoving(removal)).toBe(false);
    session.acceptOpen(session.beginOpen(document.path), document);
    expect(scope.isCurrent()).toBe(false);
    expect(session.scope(document)?.isCurrent()).toBe(true);
  });
});

it("owns transform and repeat Listen work without letting stale cleanup cancel a replacement", () => {
  const bridge = readerSessionBridgeFixture();
  const session = new ReaderDocumentSession(bridge);
  const document = readerDocumentFixture();
  session.acceptOpen(session.beginOpen(document.path), document);
  const scope = session.scope(document)!;
  const transform = session.nativeRequest(
    scope,
    "transform",
    "transform:dialog:run",
  )!;
  const listen = session.nativeRequest(
    scope,
    "listen",
    "transform:dialog:listen",
  )!;
  expect(transform.document).toBe(document.handle);
  const next = session.nativeRequest(
    scope,
    "listen",
    "transform:dialog:listen",
  )!;
  expect(bridge.cancelWork).toHaveBeenCalledWith(listen.work);
  listen.finish();
  expect(bridge.cancelWork).not.toHaveBeenCalledWith(next.work);
  session.invalidateRequests("audio:");
  expect(transform.isCurrent()).toBe(true);
  expect(bridge.advanceAudio).toHaveBeenCalledWith(
    document.visit,
    expect.any(Number),
  );
  session.invalidateRequests("transform:dialog:");
  expect(bridge.cancelWork).toHaveBeenCalledWith(transform.work);
  expect(bridge.cancelWork).toHaveBeenCalledWith(next.work);
  expect(transform.isCurrent()).toBe(false);
});

function pageSession() {
  const bridge = readerSessionBridgeFixture();
  const session = new ReaderDocumentSession(bridge);
  const document = {
    ...readerDocumentFixture(),
    kind: "pdf" as const,
    page_count: 3,
  };
  session.acceptOpen(session.beginOpen(document.path), document);
  return { bridge, session, document, scope: session.scope(document)! };
}
function pageValue(index: number, image = "current image") {
  return {
    index,
    width: 10,
    height: 20,
    scale: 2,
    imageDataUrl: image,
    words: [],
  };
}
function pending<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}
const pageFailure = (error: unknown) => String(error);

describe("Reader page ownership", () => {
  it("deduplicates a pending page, renders different pages independently and finishes each native request", async () => {
    const { bridge, session, document, scope } = pageSession();
    const zero = pending<ReturnType<typeof pageValue>>();
    const one = pending<ReturnType<typeof pageValue>>();
    const load = vi.fn((_work: unknown, _document: string, index: number) =>
      index === 0 ? zero.promise : one.promise,
    );
    const a = session.renderPage(scope, 0, load, pageFailure);
    const b = session.renderPage(scope, 1, load, pageFailure);
    await session.renderPage(scope, 0, load, pageFailure);
    expect(load).toHaveBeenCalledTimes(2);
    expect(load.mock.calls[0]).toEqual([
      expect.objectContaining({ visit: document.visit, kind: { page: 0 } }),
      document.handle,
      0,
    ]);
    expect(session.getSnapshot().pages.pending).toEqual(new Set([0, 1]));
    session.invalidateRequests("audio:");
    expect(bridge.cancelWork).not.toHaveBeenCalled();
    one.resolve(pageValue(1));
    await b;
    expect(session.getSnapshot().pages.pending).toEqual(new Set([0]));
    expect(session.getSnapshot().pages.ready.get(1)?.index).toBe(1);
    zero.resolve(pageValue(0));
    await a;
    expect(session.getSnapshot().pages.pending.size).toBe(0);
    expect(bridge.cancelWork).toHaveBeenCalledTimes(2);
    await session.renderPage(scope, 0, load, pageFailure);
    expect(load).toHaveBeenCalledTimes(2);
  });

  it("leaving page view cancels pending graphics, retains completed images and cannot clear a new retry", async () => {
    const { bridge, session, scope } = pageSession();
    await session.renderPage(scope, 0, async () => pageValue(0), pageFailure);
    const audio = session.nativeRequest(scope, "prepare")!;
    const old = pending<ReturnType<typeof pageValue>>();
    const first = session.renderPage(scope, 1, () => old.promise, pageFailure);
    const oldWork = vi.mocked(bridge.cancelWork).mock.calls.length;
    session.cancelPages(scope);
    expect(session.getSnapshot().pages.ready.has(0)).toBe(true);
    expect(session.getSnapshot().pages.pending.size).toBe(0);
    expect(bridge.cancelWork).toHaveBeenCalledTimes(oldWork + 1);
    expect(audio.isCurrent()).toBe(true);
    const next = pending<ReturnType<typeof pageValue>>();
    const retry = session.renderPage(scope, 1, () => next.promise, pageFailure);
    old.reject("obsolete page error");
    await first;
    expect(session.getSnapshot().pages.errors.size).toBe(0);
    expect(session.getSnapshot().pages.pending).toEqual(new Set([1]));
    next.resolve(pageValue(1, "retry image"));
    await retry;
    expect(session.getSnapshot().pages.ready.get(1)?.imageDataUrl).toBe(
      "retry image",
    );
    expect(audio.isCurrent()).toBe(true);
  });

  it("keeps a current page failure visible and retryable and rejects mismatched completion identity", async () => {
    const { session, scope } = pageSession();
    await session.renderPage(
      scope,
      0,
      async () => {
        throw new Error("render failed");
      },
      pageFailure,
    );
    expect(session.getSnapshot().pages.errors.get(0)).toContain(
      "render failed",
    );
    expect(session.getSnapshot().pages.pending.size).toBe(0);
    const next = pending<ReturnType<typeof pageValue>>();
    const retry = session.renderPage(scope, 0, () => next.promise, pageFailure);
    expect(session.getSnapshot().pages.errors.has(0)).toBe(false);
    next.resolve(pageValue(1));
    await retry;
    expect(session.getSnapshot().pages.ready.size).toBe(0);
    expect(session.getSnapshot().pages.errors.get(0)).toContain(
      "different page",
    );
    await session.renderPage(scope, 0, async () => pageValue(0), pageFailure);
    expect(session.getSnapshot().pages.errors.size).toBe(0);
    expect(session.getSnapshot().pages.ready.has(0)).toBe(true);
  });

  it("rejects invalid page indices before dispatch and isolates reopen and removal failure from old page completion", async () => {
    const { bridge, session, document, scope } = pageSession();
    const load = vi.fn(async () => pageValue(0));
    for (const index of [-1, 0.1, 3, NaN])
      await session.renderPage(scope, index, load, pageFailure);
    expect(load).not.toHaveBeenCalled();
    const old = pending<ReturnType<typeof pageValue>>();
    const rendering = session.renderPage(
      scope,
      0,
      () => old.promise,
      pageFailure,
    );
    const request = session.beginOpen(document.path);
    expect(bridge.cancelWork).toHaveBeenCalledTimes(1);
    session.finishOpen(request);
    const currentScope = session.scope(document)!;
    await session.renderPage(
      currentScope,
      0,
      async () => pageValue(0, "new visit"),
      pageFailure,
    );
    old.resolve(pageValue(0, "obsolete"));
    await rendering;
    expect(session.getSnapshot().pages.ready.get(0)?.imageDataUrl).toBe(
      "new visit",
    );
    const another = pending<ReturnType<typeof pageValue>>();
    const current = session.renderPage(
      currentScope,
      1,
      () => another.promise,
      pageFailure,
    );
    const removal = session.beginRemoval(document.id, document.path)!;
    session.finishRemoval(removal, false);
    expect(session.getSnapshot().pages.ready.size).toBe(0);
    another.reject("old removal error");
    await current;
    expect(session.getSnapshot().pages.errors.size).toBe(0);
    await session.renderPage(
      session.scope(document),
      1,
      async () => pageValue(1),
      pageFailure,
    );
    expect(session.getSnapshot().pages.ready.has(1)).toBe(true);
  });
});
