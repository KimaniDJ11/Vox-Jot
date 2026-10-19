import { useCallback, useEffect, useRef, useState } from "react";
import { commands, type SettingsCoachReply } from "@/bindings";

type CoachView = {
  disposed: boolean;
  busy: boolean;
  session: Promise<string> | null;
};

/** A native session belongs to this mounted view, including pending opens. */
export function useSettingsCoach(failureMessage: string) {
  const viewRef = useRef<CoachView | null>(null);
  const [reply, setReply] = useState<SettingsCoachReply | null>(null);
  const [error, setError] = useState("");
  const [isSending, setIsSending] = useState(false);

  useEffect(() => {
    const view: CoachView = { disposed: false, busy: false, session: null };
    viewRef.current = view;
    return () => {
      view.disposed = true;
      void view.session
        ?.then(
          (id) => commands.settingsCoachClose(id),
          () => undefined,
        )
        .catch(() => undefined);
    };
  }, []);

  const ask = useCallback(
    async (question: string): Promise<boolean> => {
      const view = viewRef.current;
      const text = question.trim();
      if (!view || view.disposed || view.busy || !text) return false;
      view.busy = true;
      setIsSending(true);
      setError("");
      try {
        if (!view.session) {
          view.session = commands
            .settingsCoachOpen()
            .then((result) => {
              if (result.status === "error") throw new Error(result.error);
              return result.data;
            })
            .catch((error: unknown) => {
              view.session = null;
              throw error;
            });
        }
        const id = await view.session;
        if (view.disposed) return false;
        const result = await commands.settingsCoachAsk(id, text);
        if (view.disposed) return false;
        if (result.status === "error") throw new Error(result.error);
        setReply(result.data);
        return true;
      } catch (error) {
        if (!view.disposed) {
          setError(error instanceof Error ? error.message : failureMessage);
        }
        return false;
      } finally {
        view.busy = false;
        if (!view.disposed) setIsSending(false);
      }
    },
    [failureMessage],
  );

  return {
    ask,
    answer: reply?.answer ?? "",
    actions: reply?.actions ?? [],
    error,
    isSending,
  };
}
