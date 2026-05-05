import React, { useCallback, useEffect, useRef } from "react";
import { createPortal } from "react-dom";
import { AnimatePresence, motion } from "framer-motion";
import { useTranslation } from "react-i18next";
import { AlertTriangle } from "lucide-react";

import { Button } from "@/components/ui/Button";
import { modal } from "@/motion/springs";

export interface ConfirmDialogProps {
  open: boolean;
  title: string;
  description?: React.ReactNode;
  confirmLabel?: string;
  cancelLabel?: string;
  variant?: "danger" | "primary";
  busy?: boolean;
  onConfirm: () => void | Promise<void>;
  onCancel: () => void;
}

export const ConfirmDialog: React.FC<ConfirmDialogProps> = ({
  open,
  title,
  description,
  confirmLabel,
  cancelLabel,
  variant = "danger",
  busy = false,
  onConfirm,
  onCancel,
}) => {
  const { t } = useTranslation();
  const dialogRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const handler = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onCancel();
      } else if (e.key === "Enter") {
        e.preventDefault();
        if (!busy) void onConfirm();
      }
    };
    window.addEventListener("keydown", handler);
    return () => window.removeEventListener("keydown", handler);
  }, [open, onCancel, onConfirm, busy]);

  useEffect(() => {
    if (!open) return;
    const id = window.requestAnimationFrame(() => {
      const node = dialogRef.current;
      if (!node) return;
      const focusTarget = node.querySelector<HTMLElement>(
        "[data-confirm-focus]",
      );
      focusTarget?.focus();
    });
    return () => window.cancelAnimationFrame(id);
  }, [open]);

  const handleConfirm = useCallback(() => {
    if (busy) return;
    void onConfirm();
  }, [busy, onConfirm]);

  if (typeof document === "undefined") return null;

  const resolvedConfirmLabel =
    confirmLabel ??
    (variant === "danger" ? t("common.delete") : t("common.confirm"));
  const resolvedCancelLabel = cancelLabel ?? t("common.cancel");

  return createPortal(
    <AnimatePresence>
      {open && (
        <motion.div
          className="fixed inset-0 z-[120] flex items-center justify-center px-4"
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
          transition={{ duration: 0.12 }}
          onClick={() => {
            if (!busy) onCancel();
          }}
          role="presentation"
        >
          <div
            className="absolute inset-0 bg-black/45 backdrop-blur-[2px]"
            aria-hidden
          />
          <motion.div
            ref={dialogRef}
            role="alertdialog"
            aria-modal="true"
            aria-labelledby="confirm-dialog-title"
            aria-describedby={
              description ? "confirm-dialog-description" : undefined
            }
            className="card-linear--elevated relative w-full max-w-[440px] overflow-hidden rounded-2xl border border-[var(--ring-hairline)] bg-[var(--surface-elevated,var(--card))] shadow-[0_24px_64px_rgba(0,0,0,0.45)]"
            initial={{ opacity: 0, y: 8, scale: 0.97 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            exit={{ opacity: 0, y: 4, scale: 0.98 }}
            transition={modal}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex gap-3 px-5 pt-5">
              {variant === "danger" && (
                <span
                  className="mt-0.5 inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-full bg-[var(--danger-soft)] text-[var(--danger)]"
                  aria-hidden
                >
                  <AlertTriangle className="h-[18px] w-[18px]" />
                </span>
              )}
              <div className="min-w-0 flex-1">
                <h2
                  id="confirm-dialog-title"
                  className="text-base font-semibold text-[var(--text)]"
                >
                  {title}
                </h2>
                {description && (
                  <div
                    id="confirm-dialog-description"
                    className="mt-1.5 text-sm leading-5 text-[var(--muted)]"
                  >
                    {description}
                  </div>
                )}
              </div>
            </div>
            <div className="mt-5 flex items-center justify-end gap-2 border-t border-[var(--ring-hairline)] bg-[var(--panel-bg)]/40 px-5 py-3">
              <Button
                type="button"
                variant="secondary"
                size="sm"
                onClick={onCancel}
                disabled={busy}
              >
                {resolvedCancelLabel}
              </Button>
              <Button
                type="button"
                variant={variant === "danger" ? "danger" : "primary"}
                size="sm"
                onClick={handleConfirm}
                disabled={busy}
                data-confirm-focus
              >
                {busy ? t("common.loading") : resolvedConfirmLabel}
              </Button>
            </div>
          </motion.div>
        </motion.div>
      )}
    </AnimatePresence>,
    document.body,
  );
};
