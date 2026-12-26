import { useCallback, useEffect, useRef, useState } from "react";
import { commands } from "@/bindings";
import { voiceSampleIdentity } from "@/lib/voiceSampleIdentity";

type Phase = "idle" | "starting" | "recording" | "stopping";
type Recording = { id: string; phase: Exclude<Phase, "idle"> };
type View = {
  disposed: boolean;
  active: Recording | null;
  latest: Recording | null;
};

const cancelNative = (id: string) => {
  void commands.voiceSampleCancel(id).catch(() => undefined);
};

export function useVoiceSampleRecording() {
  const viewRef = useRef<View | null>(null);
  const [phase, setPhase] = useState<Phase>("idle");
  useEffect(() => {
    const view: View = { disposed: false, active: null, latest: null };
    viewRef.current = view;
    return () => {
      view.disposed = true;
      if (view.active) cancelNative(view.active.id);
    };
  }, []);

  const start = useCallback(async (): Promise<boolean> => {
    const view = viewRef.current;
    if (!view || view.disposed || view.active) return false;
    const operation: Recording = {
      id: voiceSampleIdentity.next(),
      phase: "starting",
    };
    view.active = view.latest = operation;
    setPhase("starting");
    try {
      const result = await commands.voiceSampleStart(operation.id);
      if (view.disposed || view.active !== operation) {
        cancelNative(operation.id);
        return false;
      }
      if (result.status === "error") throw new Error(result.error);
      operation.phase = "recording";
      setPhase("recording");
      return true;
    } catch (error) {
      if (view.disposed || view.active !== operation) return false;
      cancelNative(operation.id);
      view.active = null;
      setPhase("idle");
      throw error;
    }
  }, []);

  const cancel = useCallback(() => {
    const view = viewRef.current;
    if (!view || view.disposed || !view.active) return;
    cancelNative(view.active.id);
    view.active = null;
    view.latest = null;
    setPhase("idle");
  }, []);

  const stop = useCallback(async () => {
    const view = viewRef.current;
    const operation = view?.active;
    if (!view || view.disposed || !operation || operation.phase === "stopping")
      return null;
    if (operation.phase === "starting") {
      cancel();
      return null;
    }
    operation.phase = "stopping";
    setPhase("stopping");
    const isCurrent = () => !view.disposed && view.latest === operation;
    try {
      const result = await commands.voiceSampleStop(operation.id);
      if (!isCurrent()) return null;
      if (result.status === "error") throw new Error(result.error);
      return { wavBytes: result.data, isCurrent };
    } catch (error) {
      if (!isCurrent()) return null;
      cancelNative(operation.id);
      throw error;
    } finally {
      if (view.active === operation) {
        view.active = null;
        if (!view.disposed) setPhase("idle");
      }
    }
  }, [cancel]);

  return { phase, isActive: phase !== "idle", start, stop, cancel };
}
