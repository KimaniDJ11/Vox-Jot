import type {
  ReaderOpenedVisit as ReaderDocument,
  ReaderWorkIntent,
  ReaderWorkKind,
} from "@/bindings";
import type { ReaderRenderedPage } from "./ReaderPageView";

export type ReaderSessionBridge = {
  reserveVisit: () => Promise<string>;
  closeVisit: (visit: string) => void;
  advanceAudio: (visit: string, revision: number) => void;
  cancelWork: (work: ReaderWorkIntent) => void;
};

export type ReaderOpenRequest = Readonly<{ path: string; revision: number }>;
export type ReaderRemovalRequest = Readonly<{
  id: string;
  revision: number;
}>;
export type ReaderRequestScope = Readonly<{
  isCurrent: () => boolean;
  visit?: string;
}>;
type Request = ReaderRequestScope &
  Readonly<{ finish: () => void }> & { cancelNative?: () => void };

type Snapshot = Readonly<{
  document: ReaderDocument | null;
  revision: number;
  opening: ReaderOpenRequest | null;
  removing: ReadonlySet<string>;
  pages: Readonly<{
    ready: ReadonlyMap<number, ReaderRenderedPage>;
    errors: ReadonlyMap<number, string>;
    pending: ReadonlySet<number>;
  }>;
}>;
const emptyPages = (): Snapshot["pages"] => ({
  ready: new Map(),
  errors: new Map(),
  pending: new Set(),
});

/** One mounted Reader's document and request authority. IDs identify stored
 * books; revisions identify visits, including reopening the same stored book.
 * All work stays in memory. Native work retains its own cancellation/drain owner.
 */
export class ReaderDocumentSession {
  private workRevision = 0;
  private audioRevision = 0;
  constructor(private readonly bridge: ReaderSessionBridge) {}
  private snapshot: Snapshot = {
    document: null,
    revision: 0,
    opening: null,
    removing: new Set(),
    pages: emptyPages(),
  };
  private readonly listeners = new Set<() => void>();
  private readonly requests = new Map<string, Request>();
  private readonly removals = new Map<string, ReaderRemovalRequest>();
  private openingReservation: {
    request: ReaderOpenRequest;
    visit?: string;
    promise: Promise<string | null>;
  } | null = null;

  getSnapshot = (): Snapshot => this.snapshot;
  subscribe = (listener: () => void) => {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  };

  private publish(next: Snapshot) {
    this.snapshot = next;
    for (const listener of this.listeners) listener();
  }

  beginOpen(path: string): ReaderOpenRequest {
    this.releaseOpening();
    this.invalidateRequests("");
    this.advanceAudio();
    const request = { path, revision: this.snapshot.revision + 1 };
    this.publish({
      ...this.snapshot,
      revision: request.revision,
      opening: request,
      pages: emptyPages(),
    });
    return request;
  }

  isOpening(request: ReaderOpenRequest): boolean {
    return this.snapshot.opening === request;
  }

  /** The native reservation precedes setup. Teardown while this control call
   * is pending closes its late result without ever starting extraction. */
  reserveOpen(request: ReaderOpenRequest): Promise<string | null> {
    if (!this.isOpening(request)) return Promise.resolve(null);
    if (this.openingReservation?.request === request)
      return this.openingReservation.promise;
    const reservation: NonNullable<typeof this.openingReservation> = {
      request,
      promise: Promise.resolve(null),
    };
    this.openingReservation = reservation;
    reservation.promise = this.bridge.reserveVisit().then((visit) => {
      if (this.openingReservation !== reservation || !this.isOpening(request)) {
        this.bridge.closeVisit(visit);
        return null;
      }
      reservation.visit = visit;
      return visit;
    });
    return reservation.promise;
  }

  private releaseOpening() {
    const reservation = this.openingReservation;
    this.openingReservation = null;
    if (reservation?.visit) this.bridge.closeVisit(reservation.visit);
  }

  /** File pickers can start before the first document exists. Their completion
   * still belongs to the visit that opened them, including component teardown. */
  intent(): ReaderRequestScope {
    const { document, revision, opening } = this.snapshot;
    return {
      isCurrent: () =>
        this.snapshot.document === document &&
        this.snapshot.revision === revision &&
        this.snapshot.opening === opening,
    };
  }

  acceptOpen(request: ReaderOpenRequest, document: ReaderDocument): boolean {
    if (!this.isOpening(request) || this.removals.has(document.id)) {
      this.discardOpen(document);
      return false;
    }
    const previous = this.snapshot.document;
    const reservation = this.openingReservation;
    if (reservation?.visit && reservation.visit !== document.visit) {
      this.discardOpen(document);
      return false;
    }
    this.openingReservation = null;
    if (previous && previous.visit !== document.visit)
      this.bridge.closeVisit(previous.visit);
    this.publish({ ...this.snapshot, document, opening: null });
    return true;
  }

  discardOpen(document: ReaderDocument) {
    if (this.snapshot.document?.visit !== document.visit)
      this.bridge.closeVisit(document.visit);
  }

  finishOpen(request: ReaderOpenRequest) {
    if (this.isOpening(request)) {
      this.releaseOpening();
      this.publish({ ...this.snapshot, opening: null });
    }
  }

  /** Capture the actual document object and visit, never just its stored ID. */
  scope(document: ReaderDocument | null): ReaderRequestScope | null {
    const { revision } = this.snapshot;
    if (
      !document ||
      this.snapshot.document !== document ||
      this.snapshot.opening ||
      this.removals.has(document.id)
    )
      return null;
    return {
      visit: document.visit,
      isCurrent: () =>
        this.snapshot.document === document &&
        this.snapshot.revision === revision &&
        !this.snapshot.opening &&
        !this.removals.has(document.id),
    };
  }

  /** A lane supersedes only its own requests: rendering page 1 does not cancel
   * page 2, copy, or export. Invalidating a visit cancels every lane together. */
  request(scope: ReaderRequestScope | null, lane: string): Request | null {
    if (!scope?.isCurrent()) return null;
    this.requests.get(lane)?.cancelNative?.();
    const request: Request = {
      isCurrent: () => scope.isCurrent() && this.requests.get(lane) === request,
      finish: () => {
        request.cancelNative?.();
        if (this.requests.get(lane) === request) this.requests.delete(lane);
      },
    };
    this.requests.set(lane, request);
    return request;
  }

  start(scope: ReaderRequestScope | null, lane: string): Request | null {
    if (this.requests.get(lane)?.isCurrent()) return null;
    return this.request(scope, lane);
  }

  nativeRequest(
    scope: ReaderRequestScope | null,
    kind: ReaderWorkKind,
    lane = typeof kind === "object"
      ? `page:${kind.page}`
      : `${kind === "transform" ? "transform" : "audio"}:${kind}`,
  ): (Request & { work: ReaderWorkIntent; document: string }) | null {
    const document = this.snapshot.document;
    if (!scope?.visit || scope.visit !== document?.visit || !scope.isCurrent())
      return null;
    const request =
      kind === "listen" ? this.request(scope, lane) : this.start(scope, lane);
    if (!request) return null;
    const work: ReaderWorkIntent = {
      visit: scope.visit,
      kind,
      revision: ++this.workRevision,
      audio_revision: this.audioRevision,
    };
    let cancelled = false;
    request.cancelNative = () => {
      if (!cancelled) {
        cancelled = true;
        this.bridge.cancelWork(work);
      }
    };
    return { ...request, work, document: document.handle };
  }

  /** The document session owns page identity, cache, pending state and retry.
   * A render for another page never replaces this page's request. */
  async renderPage(
    scope: ReaderRequestScope | null,
    index: number,
    load: (
      work: ReaderWorkIntent,
      document: string,
      index: number,
    ) => Promise<ReaderRenderedPage>,
    failure: (error: unknown) => string,
  ): Promise<void> {
    const document = this.snapshot.document;
    if (
      !document ||
      !Number.isInteger(index) ||
      index < 0 ||
      index >= document.page_count ||
      this.snapshot.pages.ready.has(index)
    )
      return;
    const request = this.nativeRequest(scope, { page: index });
    if (!request) return;
    let errors = this.snapshot.pages.errors;
    if (errors.has(index)) {
      const next = new Map(errors);
      next.delete(index);
      errors = next;
    }
    this.publish({
      ...this.snapshot,
      pages: {
        ...this.snapshot.pages,
        errors,
        pending: new Set([...this.snapshot.pages.pending, index]),
      },
    });
    try {
      const page = await load(request.work, request.document, index);
      if (!request.isCurrent()) return;
      if (page.index !== index)
        throw new Error("Reader returned a different page. Retry rendering.");
      const ready = new Map(this.snapshot.pages.ready);
      ready.set(index, page);
      this.publish({
        ...this.snapshot,
        pages: { ...this.snapshot.pages, ready },
      });
      return;
    } catch (error) {
      if (!request.isCurrent()) return;
      const message = failure(error);
      const errors = new Map(this.snapshot.pages.errors);
      errors.set(index, message);
      this.publish({
        ...this.snapshot,
        pages: { ...this.snapshot.pages, errors },
      });
      return;
    } finally {
      if (request.isCurrent()) {
        const pending = new Set(this.snapshot.pages.pending);
        pending.delete(index);
        this.publish({
          ...this.snapshot,
          pages: { ...this.snapshot.pages, pending },
        });
      }
      request.finish();
    }
  }

  /** Leaving page view cancels only pending graphics, retaining completed pages. */
  cancelPages(scope: ReaderRequestScope | null) {
    if (!scope?.isCurrent()) return;
    this.invalidateRequests("page:");
    if (this.snapshot.pages.pending.size)
      this.publish({
        ...this.snapshot,
        pages: { ...this.snapshot.pages, pending: new Set() },
      });
  }

  private advanceAudio() {
    const revision = ++this.audioRevision;
    const visit = this.snapshot.document?.visit;
    if (visit) this.bridge.advanceAudio(visit, revision);
  }

  invalidateRequests(prefix: string) {
    for (const [lane, request] of this.requests) {
      if (lane.startsWith(prefix)) {
        request.cancelNative?.();
        this.requests.delete(lane);
      }
    }
    if (prefix === "audio:") this.advanceAudio();
  }

  beginRemoval(id: string, path: string): ReaderRemovalRequest | null {
    if (this.removals.has(id)) return null;
    const affectsDocument = this.snapshot.document?.id === id;
    const affectsOpen = this.snapshot.opening?.path === path;
    const revision =
      this.snapshot.revision + (affectsDocument || affectsOpen ? 1 : 0);
    const request = { id, revision };
    this.removals.set(id, request);
    if (affectsDocument || affectsOpen) {
      this.invalidateRequests("");
      this.advanceAudio();
    }
    if (affectsOpen) this.releaseOpening();
    this.publish({
      ...this.snapshot,
      revision,
      opening: affectsOpen ? null : this.snapshot.opening,
      removing: new Set(this.removals.keys()),
      pages:
        affectsDocument || affectsOpen ? emptyPages() : this.snapshot.pages,
    });
    return request;
  }

  finishRemoval(request: ReaderRemovalRequest, succeeded: boolean): boolean {
    if (!this.isRemoving(request)) return false;
    this.removals.delete(request.id);
    const removedCurrent =
      succeeded &&
      this.snapshot.document?.id === request.id &&
      this.snapshot.revision === request.revision;
    if (removedCurrent && this.snapshot.document)
      this.bridge.closeVisit(this.snapshot.document.visit);
    this.publish({
      ...this.snapshot,
      document: removedCurrent ? null : this.snapshot.document,
      removing: new Set(this.removals.keys()),
    });
    return removedCurrent;
  }

  isRemoving(request: ReaderRemovalRequest): boolean {
    return this.removals.get(request.id) === request;
  }

  /** Teardown invalidates all callbacks, including a native command whose
   * caller disappeared. A later StrictMode mount can use this owner afresh. */
  clear() {
    this.releaseOpening();
    this.invalidateRequests("");
    if (this.snapshot.document)
      this.bridge.closeVisit(this.snapshot.document.visit);
    this.removals.clear();
    this.publish({
      document: null,
      revision: this.snapshot.revision + 1,
      opening: null,
      removing: new Set(),
      pages: emptyPages(),
    });
  }
}
