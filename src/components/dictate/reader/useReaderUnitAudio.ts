import type { AudioPlaybackLease } from "@/lib/audioPlayback";
import { useCallback, useEffect, useMemo } from "react";
import { readFile } from "@tauri-apps/plugin-fs";
import { ReaderAudioCache } from "./ReaderAudioCache";
import { synthesizeReaderUnit } from "./readerCommands";
import type { ReadingUnit } from "./readerReadingUnits";

export function useReaderUnitAudio({
  documentId,
  playbackRate,
  language,
  onRendered,
}: {
  documentId: string | null;
  playbackRate: number;
  language: string | null;
  onRendered: () => Promise<unknown>;
}) {
  const cache = useMemo(() => new ReaderAudioCache(), [documentId]);
  useEffect(() => () => cache.clear(), [cache]);

  const loadUnit = useCallback(
    (unit: ReadingUnit, lease: AudioPlaybackLease, audible = true) => {
      lease.assertActive();
      if (!documentId) return Promise.reject(new Error("No document is open."));
      const key = JSON.stringify([
        unit.id,
        unit.text,
        unit.presetId,
        playbackRate,
        language,
      ]);
      const cached = cache.cached(key);
      if (cached)
        return audible
          ? lease.admit().then(() => {
              lease.assertActive();
              return cached;
            })
          : Promise.resolve(cached);
      return cache.load(
        key,
        async () => {
          const intent = await lease.intentReady;
          lease.assertActive();
          const { render, session } = await synthesizeReaderUnit(
            documentId,
            intent,
            { id: unit.id, text: unit.text, preset_id: unit.presetId },
            playbackRate,
            language,
          );
          lease.accept(session);
          await lease.ready;
          lease.assertActive();
          const bytes = await readFile(render.path);
          lease.assertActive();
          const value = {
            src: URL.createObjectURL(
              new Blob([new Uint8Array(bytes)], { type: "audio/wav" }),
            ),
            durationMs: render.duration_ms,
            words: render.words.map((word) => ({
              text: word.text,
              startMs: word.start_ms,
              endMs: word.end_ms,
            })),
          };
          if (!render.cache_hit) void onRendered();
          return value;
        },
        lease.signal,
      );
    },
    [cache, documentId, playbackRate, language, onRendered],
  );

  const prefetchUnit = useCallback(
    (unit: ReadingUnit | undefined, lease: AudioPlaybackLease) => {
      if (!unit?.text.trim()) return;
      // Playback retries a failed speculative load and reports its error there.
      void loadUnit(unit, lease, false).catch(() => {});
    },
    [loadUnit],
  );

  return { loadUnit, prefetchUnit };
}
