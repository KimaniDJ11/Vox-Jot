import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { commands, type ShutdownPhase } from "@/bindings";
import { listen } from "@/lib/tauriEvents";

export function AppShutdownStatus() {
  const { t } = useTranslation();
  const [phase, setPhase] = useState<ShutdownPhase>("running");

  useEffect(() => {
    let active = true;
    let generation = 0;
    const refresh = async () => {
      const request = ++generation;
      try {
        const snapshot = await commands.getAppShutdownStatus();
        if (active && request === generation) setPhase(snapshot);
      } catch (error) {
        if (active && request === generation) {
          console.warn("Could not read app shutdown status:", error);
        }
      }
    };
    const subscription = listen("app-shutdown-changed", () => void refresh());
    // Subscribe before reading the owner's cached snapshot so mounting cannot
    // miss a quit that has already begun. Events only invalidate this view.
    void subscription.then(() => {
      if (active) void refresh();
    });
    return () => {
      active = false;
      void subscription.then((unlisten) => unlisten());
    };
  }, []);

  if (phase !== "draining") return null;

  return (
    <aside
      className="pointer-events-none fixed inset-x-4 top-12 z-50 flex justify-center"
      role="status"
      aria-live="polite"
      data-testid="app-shutdown-status"
    >
      <span className="max-w-lg rounded-xl border border-[var(--border)] bg-[var(--panel-bg)] px-4 py-3 text-sm text-[var(--text)] shadow-[var(--floating-panel-shadow)]">
        {t("common.finishingBeforeQuit", {
          defaultValue: "Finishing current work before quitting…",
        })}
      </span>
    </aside>
  );
}
