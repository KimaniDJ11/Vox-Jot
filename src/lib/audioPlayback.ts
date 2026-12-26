import type {
  AudioPolicySnapshot,
  WebPlaybackSession,
  WebPlaybackIntent,
  WebAudioPolicy,
} from "@/bindings";

export type AudioPlaybackBridge = {
  subscribe: (
    update: (snapshot: AudioPolicySnapshot) => void,
  ) => Promise<() => void>;
  snapshot: () => Promise<WebAudioPolicy>;
  begin: (intent: WebPlaybackIntent) => Promise<WebPlaybackSession>;
  end: (intent: WebPlaybackIntent) => Promise<unknown>;
  releaseFailed?: (error: unknown) => void;
};

export function playbackCancelled(): Error {
  return new DOMException(
    "Audio playback was cancelled or replaced.",
    "AbortError",
  );
}

export function isPlaybackCancelled(error: unknown): boolean {
  return error instanceof Error && error.name === "AbortError";
}

/** A single audible operation, including its pending/prefetched synthesis. */
export type AudioPlaybackLease = {
  readonly signal: AbortSignal;
  readonly ready: Promise<number>;
  readonly intentReady: Promise<WebPlaybackIntent>;
  accept: (session: WebPlaybackSession) => void;
  admit: () => Promise<number>;
  readonly id: number | null;
  assertActive: () => void;
  release: () => void;
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((accept, fail) => {
    resolve = accept;
    reject = fail;
  });
  // An owner can cancel before a consumer starts awaiting either phase. These
  // internal observers do not change rejection for the actual awaiting caller.
  void promise.catch(() => {});
  return { promise, resolve, reject };
}

class OwnedPlaybackLease implements AudioPlaybackLease {
  readonly controller = new AbortController();
  readonly signal = this.controller.signal;
  private readonly prepared = deferred<WebPlaybackIntent>();
  private readonly admitted = deferred<WebPlaybackSession>();
  readonly intentReady = this.prepared.promise;
  readonly ready: Promise<number>;
  private receiptSettled = false;
  private admissionStarted = false;
  id: number | null = null;
  intent: WebPlaybackIntent | null = null;
  endSent = false;
  interruptionEpoch: number | null;

  constructor(
    epoch: number | null,
    ready: (lease: OwnedPlaybackLease) => Promise<number>,
    private readonly nativeBegin: AudioPlaybackBridge["begin"],
    private readonly consume: (
      lease: OwnedPlaybackLease,
      session: WebPlaybackSession,
    ) => void,
    readonly onInterrupt: () => void,
    private readonly finish: (
      lease: OwnedPlaybackLease,
      notify: boolean,
      error?: unknown,
    ) => void,
  ) {
    this.interruptionEpoch = epoch;
    this.ready = Promise.resolve()
      .then(() => ready(this))
      .catch((error) => {
        finish(this, false, error);
        throw error;
      });
    void this.ready.catch(() => {});
  }
  setIntent(intent: WebPlaybackIntent): void {
    this.intent = intent;
    this.prepared.resolve(intent);
  }
  receipt(): Promise<WebPlaybackSession> {
    return this.admitted.promise;
  }
  accept(session: WebPlaybackSession): void {
    this.consume(this, session);
    if (!this.receiptSettled) {
      this.receiptSettled = true;
      this.admitted.resolve(session);
    }
  }
  admit(): Promise<number> {
    if (!this.admissionStarted && !this.receiptSettled) {
      this.admissionStarted = true;
      void this.intentReady
        .then((intent) => {
          this.assertActive();
          return this.nativeBegin(intent);
        })
        .then((session) => this.accept(session))
        .catch((error) => this.admitted.reject(error));
    }
    return this.ready;
  }
  cancelPending(error: unknown): void {
    this.receiptSettled = true;
    this.prepared.reject(error);
    this.admitted.reject(error);
  }
  assertActive(): void {
    if (this.signal.aborted) throw playbackCancelled();
  }
  release(): void {
    this.finish(this, false);
  }
}

/** App-lifetime projection of the native authority. It does not infer recording
 * from DOM, settings, timers, or a second request-generation source. */
export class AudioPlaybackCoordinator {
  private current: OwnedPlaybackLease | null = null;
  private pending: OwnedPlaybackLease | null = null;
  private windowEpoch: number | null = null;
  private requestSequence = 0;
  private policy: AudioPolicySnapshot | null = null;
  private connection: Promise<void> | null = null;
  private unlisten: (() => void) | null = null;
  private lifecycle = 0;

  constructor(private readonly bridge: AudioPlaybackBridge) {}

  connect(): Promise<void> {
    if (this.connection) return this.connection;
    const lifecycle = this.lifecycle;
    const connection = (async () => {
      const unlisten = await this.bridge.subscribe((state) => {
        if (lifecycle === this.lifecycle) this.apply(state);
      });
      if (lifecycle !== this.lifecycle) {
        unlisten();
        throw playbackCancelled();
      }
      this.unlisten = unlisten;
      // Subscribe first; an older query cannot overwrite a newer event.
      const snapshot = await this.bridge.snapshot();
      if (lifecycle !== this.lifecycle) throw playbackCancelled();
      if (this.windowEpoch !== snapshot.window_epoch)
        this.requestSequence = snapshot.request_sequence;
      else
        this.requestSequence = Math.max(
          this.requestSequence,
          snapshot.request_sequence,
        );
      this.windowEpoch = snapshot.window_epoch;
      this.apply(snapshot.policy);
    })();
    this.connection = connection;
    void connection.catch((error) => {
      if (this.connection === connection) {
        this.unlisten?.();
        this.unlisten = null;
        this.connection = null; // the next explicit Play retries setup
        if (this.current) this.finish(this.current, true);
        if (this.pending) this.finish(this.pending, false, error);
      }
    });
    return connection;
  }

  apply(snapshot: AudioPolicySnapshot): void {
    if (this.policy && snapshot.revision <= this.policy.revision) return;
    this.policy = snapshot;
    const current = this.current;
    if (
      current &&
      (snapshot.closed || snapshot.active_session_id !== current.id)
    )
      this.finish(current, true);
    const pending = this.pending;
    if (
      pending &&
      (snapshot.closed ||
        (pending.interruptionEpoch !== null &&
          pending.interruptionEpoch !== snapshot.interruption_epoch &&
          snapshot.active_session_id === null))
    ) {
      this.finish(pending, true);
    }
    // A render may already own native admission while its first response is
    // pending. A noninterrupting recording retains that owner. If another owner
    // is active, native intent validation/cancellation rejects the stale render;
    // its receipt must prove ownership before any web audio can start.
  }

  begin(
    onInterrupt: () => void,
    automaticAdmission = true,
  ): AudioPlaybackLease {
    // A rejected new action must not stop an allowed current player. Native
    // admission alone preempts that owner after accepting the replacement.
    const blocked = this.policy?.closed
      ? "Audio playback is shutting down."
      : this.policy?.recording
        ? "Stop recording before playing audio."
        : null;
    if (!blocked && this.pending) this.finish(this.pending, true);
    const lifecycle = this.lifecycle;
    const lease = new OwnedPlaybackLease(
      this.policy?.interruption_epoch ?? null,
      async (candidate) => {
        if (blocked) throw new Error(blocked);
        await this.connect();
        candidate.assertActive();
        if (this.policy?.recording)
          throw new Error("Stop recording before playing audio.");
        if (this.policy?.closed)
          throw new Error("Audio playback is shutting down.");
        candidate.interruptionEpoch ??= this.policy!.interruption_epoch;
        const intent = {
          window_epoch: this.windowEpoch!,
          request_sequence: ++this.requestSequence,
          interruption_epoch: candidate.interruptionEpoch,
        };
        candidate.setIntent(intent);
        if (automaticAdmission) void candidate.admit();
        let response: WebPlaybackSession;
        try {
          response = await candidate.receipt();
        } catch (error) {
          if (candidate.signal.aborted) throw playbackCancelled();
          throw error;
        }
        candidate.assertActive();
        return response.session_id;
      },
      (intent) => this.bridge.begin(intent),
      (candidate, session) => this.accept(candidate, session, lifecycle),
      onInterrupt,
      (ended, notify, error) => this.finish(ended, notify, error),
    );
    if (!blocked) this.pending = lease;
    return lease;
  }

  private accept(
    lease: OwnedPlaybackLease,
    session: WebPlaybackSession,
    lifecycle: number,
  ): void {
    if (lifecycle !== this.lifecycle || lease.signal.aborted) {
      this.end(lease);
      throw playbackCancelled();
    }
    if (lease.id !== null && lease.id !== session.session_id) {
      this.finish(lease, true);
      throw new Error("Audio playback received an invalid session.");
    }
    lease.id = session.session_id;
    this.apply(session.policy);
    if (this.policy?.active_session_id !== lease.id) this.finish(lease, true);
    lease.assertActive();
    if (this.pending === lease) this.pending = null;
    this.current = lease;
  }

  private end(lease: OwnedPlaybackLease): void {
    if (!lease.intent || lease.endSent) return;
    lease.endSent = true;
    const lifecycle = this.lifecycle;
    void this.bridge.end(lease.intent).catch((error) => {
      // A newer authoritative snapshot already proves supersession/stop. Stop
      // failure otherwise remains visible; never replay uncertain audio.
      if (
        lifecycle === this.lifecycle &&
        !this.policy?.closed &&
        (lease.id === null || this.policy?.active_session_id === lease.id)
      ) {
        this.bridge.releaseFailed?.(error);
        console.warn("Could not confirm audio playback stopped:", error);
      }
    });
  }

  private finish(
    lease: OwnedPlaybackLease,
    notify: boolean,
    error: unknown = playbackCancelled(),
  ): void {
    if (lease.signal.aborted) return;
    if (this.current === lease) this.current = null;
    if (this.pending === lease) this.pending = null;
    lease.controller.abort();
    lease.cancelPending(error);
    this.end(lease);
    if (notify) lease.onInterrupt();
  }

  dispose(): void {
    this.lifecycle += 1;
    if (this.current) this.finish(this.current, true);
    if (this.pending) this.finish(this.pending, true);
    this.unlisten?.();
    this.unlisten = null;
    this.connection = null;
    this.policy = null;
  }
}
