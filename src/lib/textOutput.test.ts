import { beforeEach, describe, expect, it, vi } from "vitest";
import { copyTextOutput } from "./textOutput";

const mock = vi.hoisted(() => ({
  native: false,
  copy: vi.fn(),
  browser: vi.fn(),
}));
vi.mock("@tauri-apps/api/core", () => ({ isTauri: () => mock.native }));
vi.mock("../bindings", () => ({ commands: { copyTextOutput: mock.copy } }));

describe("text output copy", () => {
  beforeEach(() => {
    mock.native = false;
    mock.copy.mockReset();
    mock.browser.mockReset().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: mock.browser },
    });
  });
  it("awaits browser writes and preserves a rejected copy", async () => {
    await copyTextOutput("draft");
    expect(mock.browser).toHaveBeenCalledWith("draft");
    mock.browser.mockRejectedValueOnce(new Error("permission"));
    await expect(copyTextOutput("draft")).rejects.toThrow("permission");
  });
  it("routes a native copy through the serialized owner", async () => {
    mock.native = true;
    mock.copy.mockResolvedValue({
      status: "ok",
      data: { outcome: "copied", copied: true },
    });
    await copyTextOutput("draft");
    expect(mock.copy).toHaveBeenCalledWith("draft");
    expect(mock.browser).not.toHaveBeenCalled();
  });
  it("does not report copied for a failed or uncertain native result", async () => {
    mock.native = true;
    mock.copy.mockResolvedValueOnce({ status: "error", error: "permission" });
    await expect(copyTextOutput("draft")).rejects.toThrow("permission");
    mock.copy.mockResolvedValueOnce({
      status: "ok",
      data: { outcome: "uncertain", copied: false, message: "check clipboard" },
    });
    await expect(copyTextOutput("draft")).rejects.toThrow("check clipboard");
  });
});
