import { describe, expect, it } from "vitest";
import type { VoiceInfo } from "@/bindings";
import {
  clearVoiceLoadFailures,
  nextVoiceLoadAttempt,
  rememberVoiceLoad,
  rememberVoiceLoadFailure,
} from "./voiceInventory";

const voice = { id: "heart", label: "Heart" } as VoiceInfo;

describe("voice inventory settlement", () => {
  it("retries a failed enumeration once, then keeps the failure", () => {
    expect(nextVoiceLoadAttempt(0)).toBe("retry");
    expect(nextVoiceLoadAttempt(1)).toBe("failed");
  });

  it("stores a successful empty voice list and keeps failures out of that list", () => {
    const ready = rememberVoiceLoad(new Map(), "kokoro::model", []);
    expect(ready.get("kokoro::model")).toEqual([]);
    const withVoice = rememberVoiceLoad(ready, "kokoro::model", [voice]);
    expect(withVoice.get("kokoro::model")).toEqual([voice]);
    const failed = rememberVoiceLoadFailure(new Set(), "kokoro::model");
    expect(failed.has("kokoro::model")).toBe(true);
    expect(withVoice.has("missing")).toBe(false);
    expect(clearVoiceLoadFailures(failed)).toEqual(new Set());
    expect(clearVoiceLoadFailures(new Set())).toBeNull();
  });
});
