import { useTranslation } from "react-i18next";
import type { VoiceInventoryModel } from "@/hooks/useVoiceInventory";
import { voiceModelKey } from "@/stores/voiceInventoryStore";
import { Button } from "@/components/ui/Button";

export function VoiceInventoryStatus({
  models,
  errors,
  onRetry,
}: {
  models: readonly VoiceInventoryModel[];
  errors: ReadonlyMap<string, string>;
  onRetry: () => void;
}) {
  const { t } = useTranslation();
  if (!errors.size) return null;
  return (
    <div
      role="status"
      className="space-y-2 px-3 py-2 text-sm text-[var(--text)]"
    >
      {models.map((model) => {
        const key = voiceModelKey(model.provider_id, model.id);
        const error = errors.get(key);
        return error === undefined ? null : (
          <p key={key}>
            {model.label ?? model.id ?? model.provider_id}: {error}
          </p>
        );
      })}
      <Button variant="secondary" onClick={onRetry}>
        {t("listen.createVoices.retryVoiceLoad", { defaultValue: "Try again" })}
      </Button>
    </div>
  );
}
