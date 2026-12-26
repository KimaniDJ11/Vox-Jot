import { memo } from "react";
import { Toaster } from "sonner";

/** Each independent webview owns its notifications with the same readable UI. */
export const AppToaster = memo(function AppToaster() {
  return (
    <Toaster
      theme="system"
      toastOptions={{
        unstyled: true,
        classNames: {
          toast:
            "flat-card rounded-xl px-4 py-3 flex items-center gap-3 text-sm text-[var(--text)]",
          title: "font-semibold",
          description: "text-[var(--muted)]",
        },
      }}
    />
  );
});
