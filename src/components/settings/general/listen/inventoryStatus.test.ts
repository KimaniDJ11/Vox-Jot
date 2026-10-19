import { describe, expect, it } from "vitest";
import {
  applyListenInventoryError,
  firstListenInventoryError,
} from "./inventoryStatus";

describe("Listen inventory errors", () => {
  it("keeps a profile failure when voice loading succeeds", () => {
    const failed = applyListenInventoryError(
      {},
      "profiles",
      "Could not load voice clones",
    );
    const afterVoices = applyListenInventoryError(failed, "voices", null);
    expect(afterVoices).toEqual({
      profiles: "Could not load voice clones",
    });
    expect(firstListenInventoryError(afterVoices)).toBe(
      "Could not load voice clones",
    );
  });

  it("clears only the inventory that recovered", () => {
    const errors = applyListenInventoryError(
      applyListenInventoryError({}, "voices", "Voices failed"),
      "presets",
      "Presets failed",
    );
    expect(
      firstListenInventoryError(
        applyListenInventoryError(errors, "voices", null),
      ),
    ).toBe("Presets failed");
  });
});
