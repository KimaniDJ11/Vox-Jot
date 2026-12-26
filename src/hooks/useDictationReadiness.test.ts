import { describe, expect, it } from "vitest";
import type { PostProcessProviderConfiguration } from "@/bindings";
import { postProcessingGate } from "./useDictationReadiness";

const configuration: PostProcessProviderConfiguration = {
  provider_id: "custom",
  model_id: "model",
  default_model_id: "",
  builtin_system: false,
  local_only: false,
  requires_api_key: false,
  missing_api_key: false,
  can_list_models: true,
  listing_issues: [],
  can_select: true,
  readiness: { state: "installed", active: false, issues: [] },
};
describe("native provider readiness presentation", () => {
  it("describes configuration without claiming execution readiness", () => {
    expect(postProcessingGate(configuration, false, null)).toMatchObject({
      state: "warning",
      detail: expect.stringContaining("Configured"),
    });
  });
  it("uses native system capability instead of guessing from a provider name", () => {
    expect(
      postProcessingGate(
        {
          ...configuration,
          readiness: { state: "ready", active: false, issues: [] },
        },
        false,
        null,
      ).state,
    ).toBe("ready");
  });
  it("keeps missing model and listing/credential issues visible without duplication", () => {
    const result = postProcessingGate(
      {
        ...configuration,
        listing_issues: ["Add a key"],
        readiness: {
          state: "missing",
          active: false,
          issues: ["Select a model", "Add a key"],
        },
      },
      false,
      null,
    );
    expect(result).toEqual({
      state: "warning",
      detail: "Select a model Add a key",
    });
  });
  it("does not advertise ready while loading, missing, failed or unknown", () => {
    expect(postProcessingGate(configuration, true, null).state).toBe("warning");
    expect(postProcessingGate(undefined, false, null).state).toBe("warning");
    expect(
      postProcessingGate(configuration, false, "Retry native status"),
    ).toEqual({ state: "warning", detail: "Retry native status" });
  });
});
