import React, { useState } from "react";
import { useTranslation } from "react-i18next";
import { toast } from "sonner";
import { useSettings } from "../../hooks/useSettings";
import { Input } from "../ui/Input";
import { Button } from "../ui/Button";
import { ConfirmDialog } from "../ui/ConfirmDialog";
import { SettingContainer } from "../ui/SettingContainer";

interface CustomWordsProps {
  descriptionMode?: "inline" | "tooltip";
  grouped?: boolean;
  title?: string;
  description?: string;
  placeholder?: string;
  addLabel?: string;
  formatDuplicateMessage?: (word: string) => string;
  formatRemoveLabel?: (word: string) => string;
}

export const CustomWords: React.FC<CustomWordsProps> = React.memo(
  ({
    descriptionMode = "tooltip",
    grouped = false,
    title,
    description,
    placeholder,
    addLabel,
    formatDuplicateMessage,
    formatRemoveLabel,
  }) => {
    const { t } = useTranslation();
    const { getSetting, updateSetting, isUpdating } = useSettings();
    const [newWord, setNewWord] = useState("");
    const [confirmRemove, setConfirmRemove] = useState<string | null>(null);
    const customWords = getSetting("custom_words") || [];

    const handleAddWord = () => {
      const trimmedWord = newWord.trim();
      const sanitizedWord = trimmedWord.replace(/[<>"'&]/g, "");
      if (
        sanitizedWord &&
        !sanitizedWord.includes(" ") &&
        sanitizedWord.length <= 50
      ) {
        if (customWords.includes(sanitizedWord)) {
          toast.error(
            formatDuplicateMessage
              ? formatDuplicateMessage(sanitizedWord)
              : t("settings.advanced.customWords.duplicate", {
                  word: sanitizedWord,
                }),
          );
          return;
        }
        updateSetting("custom_words", [...customWords, sanitizedWord]);
        setNewWord("");
      }
    };

    const handleRemoveWord = (wordToRemove: string) => {
      updateSetting(
        "custom_words",
        customWords.filter((word) => word !== wordToRemove),
      );
      setConfirmRemove(null);
    };

    const handleKeyPress = (e: React.KeyboardEvent) => {
      if (e.key === "Enter") {
        e.preventDefault();
        handleAddWord();
      }
    };

    return (
      <>
        <SettingContainer
          title={title ?? t("settings.advanced.customWords.title")}
          description={
            description ?? t("settings.advanced.customWords.description")
          }
          descriptionMode={descriptionMode}
          grouped={grouped}
        >
          <div className="flex items-center gap-2">
            <Input
              type="text"
              className="max-w-40 min-h-[44px]"
              value={newWord}
              onChange={(e) => setNewWord(e.target.value)}
              onKeyDown={handleKeyPress}
              placeholder={
                placeholder ?? t("settings.advanced.customWords.placeholder")
              }
              disabled={isUpdating("custom_words")}
            />
            <Button
              onClick={handleAddWord}
              disabled={
                !newWord.trim() ||
                newWord.includes(" ") ||
                newWord.trim().length > 50 ||
                isUpdating("custom_words")
              }
              variant="primary"
              size="md"
            >
              {addLabel ?? t("settings.advanced.customWords.add")}
            </Button>
          </div>
        </SettingContainer>
        {customWords.length > 0 && (
          <div
            className={`px-4 p-2 ${grouped ? "" : "rounded-2xl border border-mid-gray/20 bg-[var(--card)] shadow-[var(--shadow-sm)]"} flex flex-wrap gap-1`}
          >
            {customWords.map((word) => (
              <Button
                key={word}
                onClick={() => setConfirmRemove(word)}
                disabled={isUpdating("custom_words")}
                variant="secondary"
                size="sm"
                className="inline-flex items-center gap-1 cursor-pointer"
                aria-label={
                  formatRemoveLabel
                    ? formatRemoveLabel(word)
                    : t("settings.advanced.customWords.remove", { word })
                }
              >
                <span>{word}</span>
                <svg
                  className="w-3 h-3"
                  fill="none"
                  stroke="currentColor"
                  viewBox="0 0 24 24"
                >
                  <path
                    strokeLinecap="round"
                    strokeLinejoin="round"
                    strokeWidth={2}
                    d="M6 18L18 6M6 6l12 12"
                  />
                </svg>
              </Button>
            ))}
          </div>
        )}
        <ConfirmDialog
          open={confirmRemove !== null}
          title={t("common.confirmDelete.customWord.title")}
          description={t("common.confirmDelete.customWord.description", {
            word: confirmRemove ?? "",
          })}
          confirmLabel={t("common.remove")}
          busy={isUpdating("custom_words")}
          onConfirm={() => {
            if (confirmRemove) handleRemoveWord(confirmRemove);
          }}
          onCancel={() => setConfirmRemove(null)}
        />
      </>
    );
  },
);
