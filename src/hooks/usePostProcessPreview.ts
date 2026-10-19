import { useCallback, useEffect, useRef, useState } from "react";
import { commands, type PostProcessPreviewPayload } from "@/bindings";
import { listen } from "@/lib/tauriEvents";

type PreviewState = {
  request: PostProcessPreviewPayload;
  draft: string;
  resolving: boolean;
};

/** One visible request; completion and closure can only change that request. */
export function usePostProcessPreview(onError: (message: string) => void) {
  const [state, setState] = useState<PreviewState | null>(null);
  const resolving = useRef(new Set<string>());
  const activeId = useRef<string | null>(null);

  useEffect(() => {
    let disposed = false;
    const requested = listen<PostProcessPreviewPayload>(
      "post-process-preview-request",
      ({ payload }) => {
        if (!disposed) {
          activeId.current = payload.request_id;
          setState({
            request: payload,
            draft: payload.preview_text,
            resolving: false,
          });
        }
      },
    );
    const closed = listen<string>(
      "post-process-preview-closed",
      ({ payload }) => {
        if (!disposed && activeId.current === payload) {
          activeId.current = null;
          setState((current) =>
            current?.request.request_id === payload ? null : current,
          );
        }
      },
    );
    return () => {
      disposed = true;
      activeId.current = null;
      void requested.then((unlisten) => unlisten());
      void closed.then((unlisten) => unlisten());
    };
  }, []);

  const setPreviewDraft = useCallback((draft: string) => {
    setState((current) => (current ? { ...current, draft } : current));
  }, []);

  const resolvePreview = useCallback(
    async (accepted: boolean) => {
      if (
        !state ||
        activeId.current !== state.request.request_id ||
        resolving.current.has(state.request.request_id)
      )
        return;
      const id = state.request.request_id;
      resolving.current.add(id);
      setState((current) =>
        current?.request.request_id === id
          ? { ...current, resolving: true }
          : current,
      );
      try {
        const result = await commands.resolvePostProcessPreview(
          id,
          accepted,
          accepted ? state.draft : null,
        );
        if (result.status !== "ok") {
          if (activeId.current === id) onError(result.error);
          return;
        }
        if (activeId.current === id) activeId.current = null;
        setState((current) =>
          current?.request.request_id === id ? null : current,
        );
      } catch (error) {
        if (activeId.current === id)
          onError(error instanceof Error ? error.message : String(error));
      } finally {
        resolving.current.delete(id);
        setState((current) =>
          current?.request.request_id === id
            ? { ...current, resolving: false }
            : current,
        );
      }
    },
    [onError, state],
  );

  return {
    pendingPreview: state?.request ?? null,
    previewDraft: state?.draft ?? "",
    isResolvingPreview: state?.resolving ?? false,
    setPreviewDraft,
    resolvePreview,
  };
}
