import type { VoiceInfo } from "@/bindings";
import {
  connectVoiceInventory,
  getTtsVoicesForSelection,
} from "@/lib/ttsVoiceInventory";

export type VoiceSelection = { providerId: string; modelId: string | null };
export const voiceModelKey = (providerId: string, modelId: string | null) =>
  `${providerId}::${modelId ?? ""}`;
type Resource = {
  selection: VoiceSelection;
  generation: number;
  attempts: number;
  refresh: boolean;
  running: boolean;
  queued: boolean;
  listeners: Set<() => void>;
  state: {
    status: "idle" | "loading" | "ready" | "failed";
    voices?: VoiceInfo[];
    error?: string;
  };
};
export type VoiceInventorySnapshot = {
  voicesByModelKey: Map<string, VoiceInfo[]>;
  errorsByModelKey: Map<string, string>;
  failedKeys: Set<string>;
  loadingKeys: Set<string>;
};

/** One webview owner for voice enumeration. Slots belong to actual invokes,
 * including obsolete requests, until they settle. No audio/recording work is
 * scheduled here. Unsubscribed queued requests never invoke native code. */
export class VoiceInventoryStore {
  private readonly resources = new Map<string, Resource>();
  private readonly queue = new Set<Resource>();
  private active = 0;
  private scheduled = false;
  private disposed = false;
  private connected = false;
  private disconnect?: () => void;

  constructor(
    private readonly load: (
      selection: VoiceSelection,
      refresh: boolean,
    ) => Promise<VoiceInfo[]>,
    private readonly connect?: (owner: VoiceInventoryStore) => () => void,
    private readonly inactiveLimit = 64,
  ) {}

  private resource(selection: VoiceSelection): Resource {
    const key = voiceModelKey(selection.providerId, selection.modelId);
    let resource = this.resources.get(key);
    if (!resource) {
      resource = {
        selection,
        generation: 0,
        attempts: 0,
        refresh: false,
        running: false,
        queued: false,
        listeners: new Set(),
        state: { status: "idle" },
      };
      this.resources.set(key, resource);
    }
    return resource;
  }

  private publish(resource: Resource, state: Resource["state"]) {
    resource.state = state;
    for (const listener of resource.listeners) listener();
  }

  private prune() {
    const inactive = [...this.resources].filter(
      ([, resource]) =>
        !resource.listeners.size && !resource.running && !resource.queued,
    );
    for (const [key] of inactive.slice(
      0,
      Math.max(0, inactive.length - this.inactiveLimit),
    ))
      this.resources.delete(key);
  }

  private enqueue(resource: Resource) {
    if (this.disposed || !resource.listeners.size) return;
    resource.queued = true;
    this.queue.add(resource);
    if (!this.scheduled) {
      this.scheduled = true;
      // Coalesce subscriptions within the commit, including development remounts.
      queueMicrotask(() => {
        this.scheduled = false;
        this.pump();
      });
    }
  }

  private pump() {
    if (this.disposed) return;
    for (const resource of this.queue) {
      if (this.active >= 2) break;
      if (resource.running) continue;
      this.queue.delete(resource);
      resource.queued = false;
      if (!resource.listeners.size || resource.state.status !== "loading")
        continue;
      resource.running = true;
      this.active += 1;
      const generation = resource.generation;
      const refresh = resource.refresh;
      resource.refresh = false;
      void Promise.resolve()
        .then(() => this.load(resource.selection, refresh))
        .then(
          (voices) => {
            if (this.disposed || resource.generation !== generation) return;
            resource.attempts = 0;
            this.publish(resource, { status: "ready", voices });
          },
          (error: unknown) => {
            if (this.disposed || resource.generation !== generation) return;
            resource.attempts += 1;
            if (resource.attempts < 2 && resource.listeners.size)
              this.enqueue(resource);
            else
              this.publish(resource, {
                status: "failed",
                error: error instanceof Error ? error.message : String(error),
              });
          },
        )
        .finally(() => {
          resource.running = false;
          this.active -= 1;
          if (!resource.listeners.size && resource.state.status === "loading") {
            this.queue.delete(resource);
            resource.queued = false;
            resource.state = { status: "idle" };
          }
          this.prune();
          this.pump();
        });
    }
  }

  observe(selections: readonly VoiceSelection[]) {
    const unique = [
      ...new Map(
        selections.map((selection) => [
          voiceModelKey(selection.providerId, selection.modelId),
          selection,
        ]),
      ).values(),
    ];
    let previous: Resource["state"][] = [];
    let snapshot: VoiceInventorySnapshot;
    const getSnapshot = () => {
      const resources = unique.map((selection) => this.resource(selection));
      if (
        snapshot &&
        resources.every((resource, index) => resource.state === previous[index])
      )
        return snapshot;
      previous = resources.map((resource) => resource.state);
      snapshot = {
        voicesByModelKey: new Map(),
        errorsByModelKey: new Map(),
        failedKeys: new Set(),
        loadingKeys: new Set(),
      };
      for (const resource of resources) {
        const key = voiceModelKey(
          resource.selection.providerId,
          resource.selection.modelId,
        );
        if (resource.state.voices)
          snapshot.voicesByModelKey.set(key, resource.state.voices);
        if (resource.state.error !== undefined) {
          snapshot.errorsByModelKey.set(key, resource.state.error);
          snapshot.failedKeys.add(key);
        }
        if (
          resource.state.status === "idle" ||
          resource.state.status === "loading"
        )
          snapshot.loadingKeys.add(key);
      }
      return snapshot;
    };
    const subscribe = (listener: () => void) => {
      if (this.disposed) return () => {};
      if (!this.connected) {
        this.connected = true;
        this.disconnect = this.connect?.(this);
      }
      const resources = unique.map((selection) => this.resource(selection));
      const notify = () => listener();
      for (const resource of resources) {
        resource.listeners.add(notify);
        // Touch the LRU only on subscription, never on cached snapshot reads.
        const key = voiceModelKey(
          resource.selection.providerId,
          resource.selection.modelId,
        );
        this.resources.delete(key);
        this.resources.set(key, resource);
        if (resource.state.status === "idle")
          this.publish(resource, { status: "loading" });
        if (resource.state.status === "loading") this.enqueue(resource);
      }
      return () => {
        for (const resource of resources) {
          resource.listeners.delete(notify);
          if (!resource.listeners.size && resource.queued) {
            this.queue.delete(resource);
            resource.queued = false;
            if (!resource.running) resource.state = { status: "idle" };
          }
        }
        this.prune();
      };
    };
    return {
      getSnapshot,
      subscribe,
      retryFailed: () => {
        for (const selection of unique) {
          const resource = this.resource(selection);
          if (resource.state.status === "failed")
            this.invalidate(resource, true);
        }
      },
      refresh: () => {
        for (const selection of unique)
          this.invalidate(this.resource(selection), true);
      },
    };
  }

  private invalidate(resource: Resource, refreshNative = false) {
    resource.generation += 1;
    resource.attempts = 0;
    resource.refresh ||= refreshNative;
    this.publish(resource, {
      status: resource.listeners.size ? "loading" : "idle",
    });
    this.enqueue(resource);
  }
  invalidateAll() {
    for (const resource of [...this.resources.values()])
      this.invalidate(resource);
    this.prune();
  }
  invalidateSelection(selection: VoiceSelection) {
    const resource = this.resources.get(
      voiceModelKey(selection.providerId, selection.modelId),
    );
    if (resource) this.invalidate(resource);
  }
  invalidateArtifact(artifactId: string) {
    for (const resource of [...this.resources.values()]) {
      if (
        `${resource.selection.providerId}:${resource.selection.modelId}` ===
        artifactId
      )
        this.invalidate(resource);
    }
  }
  retryFailed() {
    for (const resource of [...this.resources.values()])
      if (resource.listeners.size && resource.state.status === "failed")
        this.invalidate(resource, true);
  }
  dispose() {
    if (this.disposed) return;
    this.disposed = true;
    this.disconnect?.();
    this.queue.clear();
    for (const resource of this.resources.values()) {
      resource.generation += 1;
      resource.listeners.clear();
    }
    this.resources.clear();
  }
}

export const voiceInventoryStore = new VoiceInventoryStore(
  (selection, refresh) =>
    getTtsVoicesForSelection(selection.providerId, selection.modelId, refresh),
  connectVoiceInventory,
);
