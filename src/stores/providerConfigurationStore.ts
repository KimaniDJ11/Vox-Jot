import { createStore } from "zustand/vanilla";
import {
  commands,
  type PostProcessConfigurationInput,
  type PostProcessProviderConfiguration,
} from "@/bindings";
import { unwrapCommandResult } from "@/lib/commandResult";

export type ProviderConfigurationState = {
  key: string | null;
  data: PostProcessProviderConfiguration[] | null;
  loading: boolean;
  error: string | null;
  request: (
    input: PostProcessConfigurationInput,
    force?: boolean,
  ) => Promise<void>;
};

/** Configuration identity, not provider policy. Order follows the native settings
 * provider list; unrelated settings and unavailable credentials are excluded. */
export function providerConfigurationKey(
  input: PostProcessConfigurationInput,
): string {
  return JSON.stringify(input);
}

export function createProviderConfigurationStore(
  load: (
    input: PostProcessConfigurationInput,
  ) => Promise<PostProcessProviderConfiguration[]> = (input) =>
    unwrapCommandResult(commands.getPostProcessConfiguration(input)),
) {
  let generation = 0;
  const pending = new Map<
    string,
    Promise<PostProcessProviderConfiguration[]>
  >();
  const cache = new Map<string, PostProcessProviderConfiguration[]>();
  let currentTask: Promise<void> | null = null;
  return createStore<ProviderConfigurationState>()((set, get) => ({
    key: null,
    data: null,
    loading: false,
    error: null,
    request(input, force = false) {
      const key = providerConfigurationKey(input);
      if (get().key === key && get().loading && currentTask) return currentTask;
      if (!force && get().key === key && get().data) return Promise.resolve();
      const request = ++generation;
      const cached = !force ? cache.get(key) : undefined;
      if (cached) {
        set({ key, data: cached, loading: false, error: null });
        return Promise.resolve();
      }
      cache.delete(key);
      set({ key, data: null, loading: true, error: null });
      let work = pending.get(key);
      if (!work) {
        work = Promise.resolve().then(() => load(input));
        pending.set(key, work);
        const release = () => {
          if (pending.get(key) === work) pending.delete(key);
        };
        void work.then(release, release);
      }
      currentTask = work
        .then((data) => {
          // A result must cover exactly the configured providers. Never treat a
          // partial/foreign response as a default success for the omitted row.
          const ids = new Set(data.map((row) => row.provider_id));
          if (
            ids.size !== input.providers.length ||
            data.length !== input.providers.length ||
            input.providers.some((provider) => !ids.has(provider.id))
          ) {
            throw new Error(
              "Provider status is incomplete. Retry provider status.",
            );
          }
          if (request !== generation) return;
          cache.set(key, data);
          while (cache.size > 32) cache.delete(cache.keys().next().value!);
          set({ key, data, loading: false, error: null });
        })
        .catch((error: unknown) => {
          if (request !== generation) return;
          set({
            key,
            data: null,
            loading: false,
            error: error instanceof Error ? error.message : String(error),
          });
        });
      return currentTask;
    },
  }));
}

export const providerConfigurationStore = createProviderConfigurationStore();
