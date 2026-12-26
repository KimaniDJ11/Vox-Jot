import { copyTextOutput } from "../../../lib/textOutput";
import React, {
  useCallback,
  useId,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import {
  Check,
  ClipboardCopy,
  ListTodo,
  Loader2,
  NotebookPen,
  Sparkles,
  Volume2,
  Wand2,
  X,
} from "lucide-react";

import { Button } from "@/components/ui/Button";
import { commands } from "@/bindings";
import type { ReaderWorkIntent } from "@/bindings";
import type {
  ReaderDocumentSession,
  ReaderRequestScope,
} from "./ReaderDocumentSession";

type TransformTask = "summarize" | "cleanup" | "notes" | "action_items";

const TRANSFORM_TASKS: Array<{
  id: TransformTask;
  defaultLabel: string;
  Icon: typeof Sparkles;
}> = [
  { id: "summarize", defaultLabel: "Summarize", Icon: Sparkles },
  { id: "cleanup", defaultLabel: "Clean up", Icon: Wand2 },
  { id: "notes", defaultLabel: "Make notes", Icon: NotebookPen },
  { id: "action_items", defaultLabel: "Action items", Icon: ListTodo },
];

export type ReaderTransformToolsProps = {
  session: ReaderDocumentSession;
  scope: ReaderRequestScope | null;
  audioScope: ReaderRequestScope | null;
  documentText: string;
  onListen: (
    text: string,
    work: ReaderWorkIntent,
    document: string,
  ) => Promise<void>;
  /** Drop the inline border/heading when rendered inside a popup dialog. */
  embedded?: boolean;
};

export const ReaderTransformTools: React.FC<ReaderTransformToolsProps> = ({
  session,
  scope,
  audioScope,
  documentText,
  onListen,
  embedded = false,
}) => {
  const { t } = useTranslation();
  const [runningTask, setRunningTask] = useState<TransformTask | null>(null);
  const [result, setResult] = useState<{
    task: TransformTask;
    text: string;
  } | null>(null);
  const [error, setError] = useState("");
  const [copied, setCopied] = useState(false);
  const requestPrefix = `transform:${useId()}:`;
  const copyTimerRef = useRef<number | null>(null);
  useLayoutEffect(() => {
    setRunningTask(null);
    setResult(null);
    setError("");
    setCopied(false);
    return () => {
      session.invalidateRequests(requestPrefix);
      if (copyTimerRef.current !== null)
        window.clearTimeout(copyTimerRef.current);
    };
  }, [session, documentText, requestPrefix]);

  const hasText = documentText.trim().length > 0;

  const runTask = useCallback(
    async (task: TransformTask) => {
      if (!hasText || runningTask) return;
      const request = session.nativeRequest(
        scope,
        "transform",
        `${requestPrefix}run`,
      );
      if (!request) return;
      session.invalidateRequests(`${requestPrefix}listen`);
      session.invalidateRequests(`${requestPrefix}copy`);
      if (copyTimerRef.current !== null)
        window.clearTimeout(copyTimerRef.current);
      copyTimerRef.current = null;
      setCopied(false);
      setRunningTask(task);
      setError("");
      try {
        const result = await commands.readerTransformText(
          request.work,
          request.document,
          documentText,
          task,
        );
        if (!request.isCurrent()) return;
        if (result.status === "error") {
          throw new Error(result.error);
        }
        setResult({ task, text: result.data.trim() });
      } catch (err) {
        if (!request.isCurrent()) return;
        setError(
          err instanceof Error
            ? err.message
            : typeof err === "string"
              ? err
              : t("dictate.reader.transform.failed", {
                  defaultValue: "The AI transform failed.",
                }),
        );
      } finally {
        if (request.isCurrent()) setRunningTask(null);
        request.finish();
      }
    },
    [documentText, hasText, runningTask, session, scope, requestPrefix, t],
  );

  const listen = useCallback(async () => {
    if (!result) return;
    const request = session.nativeRequest(
      audioScope,
      "listen",
      `${requestPrefix}listen`,
    );
    if (!request) return;
    setError("");
    try {
      await onListen(result.text, request.work, request.document);
    } catch (error) {
      if (request.isCurrent())
        setError(error instanceof Error ? error.message : String(error));
    } finally {
      request.finish();
    }
  }, [result, session, audioScope, requestPrefix, onListen]);

  const copyResult = useCallback(async () => {
    if (!result) return;
    const request = session.request(scope, `${requestPrefix}copy`);
    if (!request) return;
    try {
      await copyTextOutput(result.text);
      if (!request.isCurrent()) return;
      setCopied(true);
      if (copyTimerRef.current !== null)
        window.clearTimeout(copyTimerRef.current);
      copyTimerRef.current = window.setTimeout(() => {
        if (request.isCurrent()) setCopied(false);
        copyTimerRef.current = null;
      }, 1600);
    } catch {
      if (!request.isCurrent()) return;
      setError(
        t("dictate.reader.transform.copyFailed", {
          defaultValue: "Failed to copy the result.",
        }),
      );
    }
  }, [result, session, scope, requestPrefix, t]);

  const taskLabel = (task: TransformTask): string => {
    const entry = TRANSFORM_TASKS.find((item) => item.id === task);
    return t(`dictate.reader.transform.${task}`, {
      defaultValue: entry?.defaultLabel ?? task,
    });
  };

  return (
    <div
      className={
        embedded
          ? "space-y-3"
          : "space-y-3 border-t border-[var(--border)] pt-4"
      }
    >
      <div className="flex flex-wrap items-center gap-2">
        {embedded ? null : (
          <span className="text-xs font-semibold uppercase tracking-[0.12em] text-[var(--muted)]">
            {t("dictate.reader.transform.title", { defaultValue: "Transform" })}
          </span>
        )}
        {TRANSFORM_TASKS.map(({ id, defaultLabel, Icon }) => (
          <Button
            key={id}
            type="button"
            size="sm"
            variant="secondary"
            disabled={!hasText || !scope?.isCurrent() || runningTask !== null}
            onClick={() => void runTask(id)}
            className="gap-1.5 text-xs"
          >
            {runningTask === id ? (
              <Loader2 size={13} className="animate-spin" aria-hidden="true" />
            ) : (
              <Icon size={13} aria-hidden="true" />
            )}
            {t(`dictate.reader.transform.${id}`, {
              defaultValue: defaultLabel,
            })}
          </Button>
        ))}
      </div>

      {error ? (
        <div
          className="rounded-lg bg-[color-mix(in_srgb,var(--danger),transparent_94%)] px-3 py-2 text-xs text-[var(--text)]"
          role="alert"
        >
          {error}
        </div>
      ) : null}

      {result ? (
        <div className="space-y-2 rounded-xl border border-[var(--border)] bg-[var(--bg)] p-3">
          <div className="flex items-center justify-between gap-2">
            <span className="text-xs font-semibold text-[var(--text)]">
              {taskLabel(result.task)}
            </span>
            <div className="flex items-center gap-1">
              <Button
                type="button"
                size="sm"
                variant="secondary"
                onClick={() => void listen()}
                className="gap-1.5 text-xs"
              >
                <Volume2 size={13} aria-hidden="true" />
                {t("dictate.reader.transform.listen", {
                  defaultValue: "Listen",
                })}
              </Button>
              <Button
                type="button"
                size="sm"
                variant="secondary"
                onClick={copyResult}
                className="gap-1.5 text-xs"
              >
                {copied ? (
                  <Check size={13} aria-hidden="true" />
                ) : (
                  <ClipboardCopy size={13} aria-hidden="true" />
                )}
                {copied
                  ? t("dictate.reader.copied", { defaultValue: "Copied" })
                  : t("dictate.reader.transform.copy", {
                      defaultValue: "Copy",
                    })}
              </Button>
              <Button
                type="button"
                size="sm"
                variant="secondary"
                onClick={() => {
                  session.invalidateRequests(requestPrefix);
                  if (copyTimerRef.current !== null)
                    window.clearTimeout(copyTimerRef.current);
                  copyTimerRef.current = null;
                  setCopied(false);
                  setResult(null);
                }}
                className="gap-1.5 text-xs"
                aria-label={t("dictate.reader.transform.clear", {
                  defaultValue: "Clear result",
                })}
                title={t("dictate.reader.transform.clear", {
                  defaultValue: "Clear result",
                })}
              >
                <X size={13} aria-hidden="true" />
              </Button>
            </div>
          </div>
          <p className="max-h-[260px] overflow-y-auto whitespace-pre-wrap break-words text-sm leading-6 text-[var(--text)]">
            {result.text}
          </p>
        </div>
      ) : null}
    </div>
  );
};
