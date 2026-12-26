import { describe, expect, it, vi } from "vitest";
import type {
  PostProcessConfigurationInput,
  PostProcessProviderConfiguration,
} from "@/bindings";
import { createProviderConfigurationStore } from "./providerConfigurationStore";

const input = (model = "a"): PostProcessConfigurationInput => ({
  providers: [
    {
      id: "custom",
      label: "Custom",
      base_url: "https://example.invalid/v1",
      allow_base_url_edit: true,
      models_endpoint: "/models",
      supports_structured_output: true,
    },
  ],
  models: { custom: model },
  api_key_status: { custom: false },
  local_privacy_mode: false,
});
const row = (model = "a"): PostProcessProviderConfiguration => ({
  provider_id: "custom",
  model_id: model,
  default_model_id: "",
  builtin_system: false,
  local_only: false,
  requires_api_key: false,
  missing_api_key: false,
  can_list_models: true,
  listing_issues: [],
  can_select: true,
  readiness: { state: "installed", issues: [], active: false },
});
function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

describe("native provider configuration resource", () => {
  it("deduplicates consumers and reuses successful keyed metadata", async () => {
    const result = deferred<PostProcessProviderConfiguration[]>();
    const load = vi.fn(() => result.promise);
    const resource = createProviderConfigurationStore(load);
    const first = resource.getState().request(input());
    const second = resource.getState().request(input());
    expect(second).toBe(first);
    await Promise.resolve();
    expect(load).toHaveBeenCalledTimes(1);
    expect(resource.getState()).toMatchObject({ loading: true, data: null });
    result.resolve([row()]);
    await first;
    await resource.getState().request(input());
    expect(load).toHaveBeenCalledTimes(1);
    expect(resource.getState()).toMatchObject({
      loading: false,
      error: null,
      data: [row()],
    });
  });

  for (const outcome of ["success", "failure"] as const) {
    it(`rejects a superseded ${outcome} after an endpoint/model/key change`, async () => {
      const old = deferred<PostProcessProviderConfiguration[]>();
      const resource = createProviderConfigurationStore(
        vi
          .fn()
          .mockImplementationOnce(() => old.promise)
          .mockResolvedValueOnce([row("b")]),
      );
      const first = resource.getState().request(input());
      const changed = input("b");
      changed.providers[0].base_url = "http://localhost:4000/v1";
      changed.api_key_status.custom = true;
      await resource.getState().request(changed);
      if (outcome === "success") old.resolve([row()]);
      else old.reject(new Error("obsolete"));
      await first;
      expect(resource.getState()).toMatchObject({
        data: [row("b")],
        error: null,
        loading: false,
      });
    });
  }

  it("clears unverifiable data after refresh failure and permits explicit retry", async () => {
    const load = vi
      .fn()
      .mockResolvedValueOnce([row()])
      .mockRejectedValueOnce(new Error("Native status failed"))
      .mockResolvedValueOnce([row()]);
    const resource = createProviderConfigurationStore(load);
    await resource.getState().request(input());
    await resource.getState().request(input(), true);
    expect(resource.getState()).toMatchObject({
      data: null,
      loading: false,
      error: "Native status failed",
    });
    await resource.getState().request(input(), true);
    expect(resource.getState()).toMatchObject({ data: [row()], error: null });
  });

  it("fails visibly for a partial, foreign or duplicate provider response", async () => {
    for (const rows of [
      [],
      [{ ...row(), provider_id: "foreign" }],
      [row(), row()],
    ]) {
      const resource = createProviderConfigurationStore(async () => rows);
      await resource.getState().request(input());
      expect(resource.getState().data).toBeNull();
      expect(resource.getState().error).toContain("incomplete");
    }
  });

  it("bounds successful cached configurations and can return to an evicted key", async () => {
    const load = vi.fn(async (value: PostProcessConfigurationInput) => [
      row(value.models.custom),
    ]);
    const resource = createProviderConfigurationStore(load);
    for (let i = 0; i < 40; i++)
      await resource.getState().request(input(String(i)));
    await resource.getState().request(input("0"));
    expect(load).toHaveBeenCalledTimes(41);
    expect(resource.getState().data?.[0].model_id).toBe("0");
  });
});
