import { Button } from "@/components/ui/Button";
import { useTranslation } from "react-i18next";

export type SpeechResourceIssue = {
  key: string;
  label: string;
  error: string | null;
  retry: () => Promise<void>;
};

/** Each resource keeps its own failure and retry. Existing usable data stays
 * visible during reloads and errors; success elsewhere cannot erase a failure. */
export function SpeechResourceStatus({
  issues,
}: {
  issues: readonly SpeechResourceIssue[];
}) {
  const { t } = useTranslation();
  const failed = issues.filter((issue) => issue.error !== null);
  if (!failed.length) return null;
  return (
    <div
      role="status"
      className="space-y-2 px-3 py-2 text-sm text-[var(--text)]"
    >
      {failed.map((issue) => (
        <div key={issue.key} className="space-y-1">
          <p>
            {issue.label}:{" "}
            {issue.error?.trim() ||
              t("listen.createVoices.resourceLoadFailed", {
                defaultValue: "Could not load this resource. Try again.",
              })}
          </p>
          <Button
            variant="secondary"
            onClick={() => {
              void issue.retry();
            }}
          >
            {t("listen.createVoices.retryVoiceLoad", {
              defaultValue: "Try again",
            })}{" "}
            — {issue.label}
          </Button>
        </div>
      ))}
    </div>
  );
}
