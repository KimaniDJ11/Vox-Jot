import { act } from "react";
import { createRoot } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";
import type {
  AppSettings,
  PostProcessConfigurationInput,
  PostProcessProviderConfiguration,
} from "@/bindings";

const native = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: native.invoke }));
vi.mock("@/i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("@/lib/settingsEvents", () => ({
  subscribeSettingsSnapshots: () => () => {},
}));
import { useSettingsStore } from "@/stores/settingsStore";
import { useProviderConfiguration } from "./useProviderConfiguration";

function settings(id: string): AppSettings {
  return {
    post_process_providers: [
      {
        id,
        label: id,
        base_url: "http://localhost:4000/v1",
        allow_base_url_edit: true,
      },
    ],
    post_process_models: { [id]: "a" },
    post_process_api_key_status: { [id]: false },
    post_process_api_keys: { [id]: "NON_SENSITIVE_TEST_FIXTURE" },
    local_privacy_mode: false,
  } as unknown as AppSettings;
}
function result(
  input: PostProcessConfigurationInput,
): PostProcessProviderConfiguration[] {
  return input.providers.map((provider) => ({
    provider_id: provider.id,
    model_id: input.models[provider.id],
    default_model_id: "",
    builtin_system: false,
    local_only: true,
    requires_api_key: false,
    missing_api_key: false,
    can_list_models: true,
    listing_issues: [],
    can_select: true,
    readiness: { state: "installed", issues: [], active: false },
  }));
}

async function renderHook(
  hook: () => ReturnType<typeof useProviderConfiguration>,
) {
  let current!: ReturnType<typeof useProviderConfiguration>;
  function Probe() {
    current = hook();
    return null;
  }
  const container = document.createElement("div");
  const root = createRoot(container);
  await act(async () => root.render(<Probe />));
  return {
    result: {
      get current() {
        return current;
      },
    },
    rerender: async () => {
      await act(async () => root.render(<Probe />));
    },
    unmount: async () => {
      await act(async () => root.unmount());
      container.remove();
    },
  };
}

describe("shared provider configuration hook", () => {
  it("deduplicates consumers, excludes secrets and ignores unrelated UI/settings load", async () => {
    native.invoke
      .mockReset()
      .mockImplementation(async (_command, args) => result(args.input));
    const configured = settings("hook-shared");
    useSettingsStore.setState({ settings: configured });
    const first = await renderHook(() => useProviderConfiguration());
    const second = await renderHook(() => useProviderConfiguration());
    expect(first.result.current.loading).toBe(false);
    expect(second.result.current.loading).toBe(false);
    expect(native.invoke).toHaveBeenCalledTimes(1);
    const payload = native.invoke.mock.calls[0][1].input;
    expect(JSON.stringify(payload)).not.toContain("NON_SENSITIVE_TEST_FIXTURE");
    await act(async () => {
      for (let i = 0; i < 1_000; i++)
        useSettingsStore.setState({
          settings: { ...configured, debug_mode: i % 2 === 0 },
        });
    });
    await first.rerender();
    await second.rerender();
    expect(native.invoke).toHaveBeenCalledTimes(1);
    await act(async () =>
      useSettingsStore.setState({
        settings: {
          ...configured,
          post_process_models: { "hook-shared": "b" },
        },
      }),
    );
    expect(first.result.current.configurations?.[0].model_id).toBe("b");
    expect(native.invoke).toHaveBeenCalledTimes(2);
    expect(second.result.current.configurations?.[0].model_id).toBe("b");
    await first.unmount();
    await second.unmount();
  });

  it("exposes a retryable native error without a repeated automatic request", async () => {
    native.invoke
      .mockReset()
      .mockRejectedValueOnce(new Error("status fixture failed"))
      .mockImplementation(async (_command, args) => result(args.input));
    useSettingsStore.setState({ settings: settings("hook-retry") });
    const hook = await renderHook(() => useProviderConfiguration());
    expect(hook.result.current.error).toBe("status fixture failed");
    await hook.rerender();
    expect(native.invoke).toHaveBeenCalledTimes(1);
    await act(() => hook.result.current.refresh());
    expect(hook.result.current.error).toBeNull();
    expect(hook.result.current.configurations?.[0].model_id).toBe("a");
    await hook.unmount();
  });
});
