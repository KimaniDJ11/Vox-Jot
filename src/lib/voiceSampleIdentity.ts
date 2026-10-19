/** Identity issuer only; native code exclusively owns recording admission.
 * Performance time origins order document reloads without wall-clock changes.
 * There is no storage read or native handshake on microphone activation. */
export class VoiceSampleIdentity {
  private sequence = 0;
  constructor(private readonly origin: number) {}
  next(): string {
    if (
      !Number.isFinite(this.origin) ||
      this.origin <= 0 ||
      this.sequence >= Number.MAX_SAFE_INTEGER
    ) {
      throw new Error(
        "The recording window needs to be reopened. Please retry.",
      );
    }
    return `${this.origin}:${++this.sequence}`;
  }
}
export const voiceSampleIdentity = new VoiceSampleIdentity(
  performance.timeOrigin,
);
