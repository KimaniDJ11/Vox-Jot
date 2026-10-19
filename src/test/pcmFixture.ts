/** Small real PCM WAV for boundary/wiring checks; no provider quality claim. */
export function pcmFixture(): number[] {
  const frames = 1600;
  const bytes = new Uint8Array(44 + frames * 2);
  const view = new DataView(bytes.buffer);
  const text = (offset: number, value: string) => {
    for (let i = 0; i < value.length; i++)
      bytes[offset + i] = value.charCodeAt(i);
  };
  text(0, "RIFF");
  view.setUint32(4, bytes.length - 8, true);
  text(8, "WAVE");
  text(12, "fmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 1, true);
  view.setUint32(24, 16000, true);
  view.setUint32(28, 32000, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  text(36, "data");
  view.setUint32(40, frames * 2, true);
  for (let n = 0; n < frames; n++)
    view.setInt16(
      44 + n * 2,
      Math.round(Math.sin((n * Math.PI * 2 * 440) / 16000) * 8000),
      true,
    );
  return Array.from(bytes);
}
