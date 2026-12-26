import { describe, expect, it } from "vitest";
import { VoiceSampleIdentity } from "./voiceSampleIdentity";
describe("voice recording identities", () => {
  it("orders operations within a document and reloads without a storage or native read", () => {
    const current = new VoiceSampleIdentity(100.125);
    expect(current.next()).toBe("100.125:1");
    expect(current.next()).toBe("100.125:2");
    expect(new VoiceSampleIdentity(101).next()).toBe("101:1");
  });
  it("rejects invalid document identity instead of issuing a reusable recording ID", () => {
    for (const value of [0, -1, NaN, Infinity]) {
      expect(() => new VoiceSampleIdentity(value).next()).toThrow("reopened");
    }
  });
});
