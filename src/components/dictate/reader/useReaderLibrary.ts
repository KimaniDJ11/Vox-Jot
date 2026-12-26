import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { listReaderDocuments } from "./readerCommands";
import type { ReaderLibraryItem } from "./readerLibrary";
import { readerErrorMessage } from "../file-workspace/errors";

/** A disposable native projection, never another writable document library. */
export function useReaderLibrary() {
  const [library, setLibrary] = useState<ReaderLibraryItem[]>([]);
  const [loading, setLoading] = useState(true);
  const [queryError, setQueryError] = useState("");
  const [subscriptionError, setSubscriptionError] = useState("");
  const [attempt, setAttempt] = useState(0);
  const alive = useRef(false);
  const wanted = useRef(0);
  const running = useRef(false);

  const refresh = useCallback(() => {
    wanted.current += 1;
    if (!alive.current || running.current) return;
    running.current = true;
    setLoading(true);
    void (async () => {
      try {
        while (alive.current) {
          const generation = wanted.current;
          try {
            const items = await listReaderDocuments();
            if (alive.current && generation === wanted.current) {
              setLibrary(items);
              setQueryError("");
            }
          } catch (error) {
            if (alive.current && generation === wanted.current) {
              setQueryError(
                readerErrorMessage(
                  error,
                  "Could not load the Reader library. Retry to refresh it.",
                ),
              );
            }
          }
          if (generation === wanted.current) break;
        }
      } finally {
        running.current = false;
        if (alive.current) setLoading(false);
      }
    })();
  }, []);

  useEffect(() => {
    alive.current = true;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    // Retire the old browser authority without ever reading/adopting its rows.
    try {
      window.localStorage.removeItem("voxjot:reader-document-library:v2");
    } catch {
      /* Disposable and ignored even when storage is unavailable. */
    }
    refresh();
    void listen("reader-library-changed", () => {
      if (!disposed) refresh();
    })
      .then((stop) => {
        if (disposed) stop();
        else {
          unlisten = stop;
          setSubscriptionError("");
          // Close the subscribe/list gap, coalescing with any pending query.
          refresh();
        }
      })
      .catch((error) => {
        if (!disposed)
          setSubscriptionError(
            readerErrorMessage(
              error,
              "Reader library updates are unavailable. Retry to reconnect.",
            ),
          );
      });
    return () => {
      disposed = true;
      alive.current = false;
      wanted.current += 1;
      try {
        unlisten?.();
      } catch (error) {
        console.warn("Reader library subscription cleanup failed:", error);
      }
    };
  }, [attempt, refresh]);

  const retry = useCallback(() => setAttempt((value) => value + 1), []);
  return {
    library,
    loading,
    error: queryError || subscriptionError,
    refresh,
    retry,
  };
}
