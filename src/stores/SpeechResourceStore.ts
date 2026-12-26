export type ResourceState<T> = {
  status: "idle" | "loading" | "ready" | "failed";
  data?: T;
  error: string | null;
};

type Slot<T> = {
  state: ResourceState<T>;
  generation: number;
  listeners: Set<() => void>;
  flight?: Promise<void>;
};

/** Finite keyed metadata resources. Each actual invoke owns its slot until it
 * settles, including obsolete requests. Independent keys never wait for one
 * another. Reads and subscriptions do no recording or synthesis work. */
export class SpeechResourceStore<Resources extends object> {
  private readonly slots = new Map<
    keyof Resources,
    Slot<Resources[keyof Resources]>
  >();
  private connecting?: Promise<void>;
  private disconnect?: () => void;
  private disposed = false;

  constructor(
    private readonly loaders: {
      [K in keyof Resources]: () => Promise<Resources[K]>;
    },
    private readonly connect?: () => Promise<() => void>,
  ) {
    for (const key of Object.keys(loaders) as (keyof Resources)[])
      this.slots.set(key, {
        state: { status: "idle", error: null },
        generation: 0,
        listeners: new Set(),
      });
  }

  private slot<K extends keyof Resources>(key: K): Slot<Resources[K]> {
    return this.slots.get(key)! as Slot<Resources[K]>;
  }

  private publish<K extends keyof Resources>(
    slot: Slot<Resources[K]>,
    state: ResourceState<Resources[K]>,
  ) {
    slot.state = state;
    for (const notify of slot.listeners) notify();
  }

  private connected(): Promise<void> {
    if (this.disconnect || !this.connect) return Promise.resolve();
    if (!this.connecting) {
      const request = this.connect()
        .then((disconnect) => {
          if (this.disposed) disconnect();
          else this.disconnect = disconnect;
        })
        .finally(() => {
          if (this.connecting === request) this.connecting = undefined;
        });
      this.connecting = request;
    }
    return this.connecting;
  }

  private request<K extends keyof Resources>(key: K): Promise<void> {
    const slot = this.slot(key);
    if (this.disposed || !slot.listeners.size) return Promise.resolve();
    if (slot.flight) return slot.flight;
    const generation = slot.generation;
    const request = Promise.resolve()
      .then(async () => {
        if (this.disposed || !slot.listeners.size) return;
        try {
          // Install required invalidation listeners before the initial read. This
          // is cold UI metadata preparation; no hot path waits on this owner.
          await this.connected();
          if (
            this.disposed ||
            !slot.listeners.size ||
            slot.generation !== generation
          )
            return;
          const data = await this.loaders[key]();
          if (!this.disposed && slot.generation === generation)
            this.publish(slot, { status: "ready", data, error: null });
        } catch (error) {
          if (!this.disposed && slot.generation === generation)
            this.publish(slot, {
              ...slot.state,
              status: "failed",
              error: error instanceof Error ? error.message : String(error),
            });
        }
      })
      .finally(() => {
        if (slot.flight === request) slot.flight = undefined;
        if (!this.disposed && slot.state.status === "loading") {
          if (slot.listeners.size) void this.request(key);
          else this.publish(slot, { ...slot.state, status: "idle" });
        }
      });
    slot.flight = request;
    return request;
  }

  observe<K extends keyof Resources>(key: K) {
    const slot = this.slot(key);
    return {
      getSnapshot: () => slot.state,
      subscribe: (notify: () => void) => {
        if (this.disposed) return () => {};
        slot.listeners.add(notify);
        if (slot.state.status === "idle") {
          this.publish(slot, { ...slot.state, status: "loading" });
          void this.request(key);
        }
        return () => {
          slot.listeners.delete(notify);
          if (
            !slot.listeners.size &&
            slot.state.status === "loading" &&
            !slot.flight
          )
            this.publish(slot, { ...slot.state, status: "idle" });
        };
      },
      refresh: () => this.refresh(key),
    };
  }

  invalidate<K extends keyof Resources>(key: K) {
    if (this.disposed) return;
    const slot = this.slot(key);
    slot.generation += 1;
    this.publish(slot, {
      ...slot.state,
      status: slot.listeners.size ? "loading" : "idle",
    });
    if (slot.listeners.size) void this.request(key);
  }

  async refresh<K extends keyof Resources>(key: K): Promise<void> {
    if (this.disposed) return;
    const slot = this.slot(key);
    if (slot.state.status !== "loading") this.invalidate(key);
    while (
      !this.disposed &&
      slot.listeners.size &&
      slot.state.status === "loading"
    )
      await this.request(key);
  }

  dispose() {
    if (this.disposed) return;
    this.disposed = true;
    this.disconnect?.();
    for (const slot of this.slots.values()) {
      slot.generation += 1;
      slot.listeners.clear();
    }
  }
}
