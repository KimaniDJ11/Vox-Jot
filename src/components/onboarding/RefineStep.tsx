import React, { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Check, Loader2, Sparkles } from "lucide-react";
import { toast } from "sonner";
import { useOllamaStore } from "@/stores/ollamaStore";
import { commands } from "@/bindings";
import { interactiveFocusRingClass } from "@/lib/interactiveFocus";
import OnboardingLayout from "./OnboardingLayout";

const FALLBACK_REFINE_MODEL_ID = "smollm2:135m";

interface RefineStepProps {
  onComplete: () => void;
  onBack?: () => void;
}

type Phase = "checking" | "idle" | "installing" | "pulling" | "ready";

const RefineStep: React.FC<RefineStepProps> = ({ onComplete, onBack }) => {
  const { t } = useTranslation();
  const {
    status,
    isChecking,
    pullProgress,
    pullStages,
    pullingModels,
    cancellingModels,
    checkStatus,
    pullModel,
    cancelPull,
    loadRecommendedModels,
    recommendedModels,
  } = useOllamaStore();
  const [error, setError] = useState<string | null>(null);
  const [activePullModelId, setActivePullModelId] = useState<string | null>(
    null,
  );
  const [confirmCancel, setConfirmCancel] = useState(false);
  const cancelButtonRef = useRef<HTMLButtonElement>(null);
  const keepDownloadRef = useRef<HTMLButtonElement>(null);
  const setupButtonRef = useRef<HTMLButtonElement>(null);
  const restoreCancelFocusRef = useRef(false);
  const autoFinishedRef = useRef(false);
  const installInFlightRef = useRef(false);
  const refineEyebrow = t("onboarding.refine.eyebrow", {
    defaultValue: "Optional text cleanup",
  });

  useEffect(() => {
    checkStatus().then(() => loadRecommendedModels());
  }, []);

  const installedModels = status?.models ?? [];
  const preferredRefineModelId = useMemo(
    () =>
      recommendedModels.find((model) => model.id === FALLBACK_REFINE_MODEL_ID)
        ?.id ??
      recommendedModels[0]?.id ??
      FALLBACK_REFINE_MODEL_ID,
    [recommendedModels],
  );
  const installedRefineModelId = installedModels[0] ?? null;
  const refineModelId =
    activePullModelId ?? installedRefineModelId ?? preferredRefineModelId;
  const hasRefineModel = installedModels.length > 0;
  const isPullingRefineModel = pullingModels.has(refineModelId);
  const isCancelling = cancellingModels.has(refineModelId);
  const refinePullPercent = pullProgress[refineModelId] ?? 0;
  const isInstalling =
    isPullingRefineModel &&
    ["downloading_runtime", "installing_runtime", "starting_runtime"].includes(
      pullStages[refineModelId],
    );
  const installProgress =
    pullStages[refineModelId] === "starting_runtime"
      ? "Starting the local runtime…"
      : "Preparing the app-managed local runtime…";

  const phase: Phase = useMemo(() => {
    if (isPullingRefineModel) return isInstalling ? "installing" : "pulling";
    if (!status || isChecking) return "checking";
    if (status?.installed && status.running && hasRefineModel) return "ready";
    return "idle";
  }, [status, isChecking, isInstalling, isPullingRefineModel, hasRefineModel]);

  // The footer actions only apply to the idle/ready states; while checking,
  // installing, or pulling the panel shows progress instead.
  const showFooterActions =
    phase !== "checking" && phase !== "installing" && phase !== "pulling";

  useEffect(() => {
    if (confirmCancel) keepDownloadRef.current?.focus();
    else if (
      restoreCancelFocusRef.current ||
      (error && isPullingRefineModel && !isCancelling)
    ) {
      restoreCancelFocusRef.current = false;
      cancelButtonRef.current?.focus();
    } else if (error && showFooterActions) setupButtonRef.current?.focus();
  }, [
    confirmCancel,
    error,
    showFooterActions,
    isPullingRefineModel,
    isCancelling,
  ]);

  const dismissCancel = () => {
    restoreCancelFocusRef.current = true;
    setConfirmCancel(false);
  };

  const handleCancel = async () => {
    const revision = useOllamaStore.getState().pullRevisions[refineModelId];
    setConfirmCancel(false);
    setError(null);
    try {
      await cancelPull(refineModelId);
    } catch {
      const current = useOllamaStore.getState();
      if (
        current.pullRevisions[refineModelId] !== revision ||
        !current.pullingModels.has(refineModelId)
      )
        return;
      setError(
        "Could not request cancellation. The download is still running; retry Cancel.",
      );
      cancelButtonRef.current?.focus();
    }
  };

  const finalizeAndContinue = async (modelId: string) => {
    if (autoFinishedRef.current) return;
    autoFinishedRef.current = true;
    try {
      const selected = await commands.setRefineModelSelection(
        "ollama",
        modelId,
      );
      if (selected.status === "error") {
        autoFinishedRef.current = false;
        setError(selected.error);
        return;
      }
    } catch (error) {
      autoFinishedRef.current = false;
      throw error;
    }
    onComplete();
  };

  const handleInstall = async () => {
    if (installInFlightRef.current) return;
    installInFlightRef.current = true;
    setError(null);
    try {
      const latest = await checkStatus();
      if (!latest.running && !latest.can_install && !latest.can_start) {
        setError(
          latest.issue || "Check the configured Ollama server and retry.",
        );
        return;
      }
      await loadRecommendedModels();

      const refreshed = await checkStatus();
      const installedModelId = refreshed.models[0] ?? null;
      if (installedModelId) {
        await finalizeAndContinue(installedModelId);
        return;
      }

      setActivePullModelId(refineModelId);
      const pulled = await pullModel(refineModelId, "refine");
      if (pulled !== "succeeded") {
        setError(
          pulled === "cancelled"
            ? "Refine setup cancelled. Your previous selection is unchanged. You can retry or continue without Refine."
            : t("onboarding.refine.errors.pullFailed"),
        );
        return;
      }
      // The native installation command includes its guarded selection. Keep
      // the original endpoint/settings intent through that actual result.
      if (!autoFinishedRef.current) {
        autoFinishedRef.current = true;
        onComplete();
      }
    } catch (e) {
      console.error("Refine onboarding install failed:", e);
      toast.error(t("onboarding.refine.errors.installFailed"));
      setError(t("onboarding.refine.errors.installFailed"));
    } finally {
      setActivePullModelId(null);
      setConfirmCancel(false);
      installInFlightRef.current = false;
    }
  };

  const handleSkip = () => {
    onComplete();
  };

  // When the user enters the step with Ollama already installed + running +
  // the default model already pulled, just continue. Don't auto-write the
  // provider in that case — they may already have a different one set up.
  useEffect(() => {
    if (
      phase === "ready" &&
      !installInFlightRef.current &&
      !error &&
      !autoFinishedRef.current
    ) {
      autoFinishedRef.current = true;
      onComplete();
    }
  }, [phase, onComplete, error]);

  // ─── Left content ──────────────────────────────────────────────────────────

  let leftContent: React.ReactNode;

  if (phase === "checking") {
    leftContent = (
      <>
        <p className="ob-eyebrow">{refineEyebrow}</p>
        <h1 className="ob-heading">{t("onboarding.refine.title")}</h1>
        <p className="ob-subtext" role="status" aria-live="polite">
          {t("onboarding.refine.checking")}
        </p>
      </>
    );
  } else if (phase === "pulling" || phase === "installing") {
    leftContent = (
      <>
        <p className="ob-eyebrow">{refineEyebrow}</p>
        <h1 className="ob-heading">
          {isInstalling
            ? t("onboarding.refine.installing.title")
            : t("onboarding.refine.pulling.title")}
        </h1>
        <p className="ob-subtext">
          {isInstalling
            ? installProgress
            : t("onboarding.refine.pulling.description", {
                model: refineModelId,
              })}
        </p>
        <div className="mt-4">
          <div
            className="h-2 w-full overflow-hidden rounded-full bg-[var(--ob-track)]"
            role="progressbar"
            aria-label={t("onboarding.refine.pulling.progressLabel", {
              defaultValue: "Refine model download progress",
            })}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={refinePullPercent}
          >
            <div
              className="h-full rounded-full bg-[var(--ob-primary)] transition-all"
              style={{ width: `${refinePullPercent}%` }}
            />
          </div>
          <p className="ob-footnote mt-2" role="status" aria-live="polite">
            {isCancelling
              ? "Cancelling Refine setup…"
              : `${refinePullPercent}%`}
          </p>
        </div>
        {confirmCancel ? (
          <div
            className="mt-4"
            role="group"
            aria-label="Cancel Refine setup?"
            onKeyDown={(event) => {
              if (event.key === "Escape") {
                event.preventDefault();
                dismissCancel();
              }
            }}
          >
            <p className="ob-subtext">
              {t("onboarding.refine.confirmCancel", {
                defaultValue: "Cancel Refine setup?",
              })}
            </p>
            <div className="mt-2 flex flex-wrap gap-2">
              <button
                type="button"
                ref={keepDownloadRef}
                onClick={dismissCancel}
                className={`min-h-11 rounded-md border border-[var(--ob-border)] px-3 py-2 text-sm font-semibold text-[var(--ob-text)] ${interactiveFocusRingClass}`}
              >
                {t("onboarding.refine.keepDownloading", {
                  defaultValue: "Keep downloading",
                })}
              </button>
              <button
                type="button"
                onClick={() => void handleCancel()}
                className={`min-h-11 rounded-md border border-[var(--ob-border)] px-3 py-2 text-sm font-semibold text-[var(--ob-text)] ${interactiveFocusRingClass}`}
              >
                {t("onboarding.refine.confirmCancelAction", {
                  defaultValue: "Confirm cancel",
                })}
              </button>
            </div>
          </div>
        ) : (
          <button
            type="button"
            ref={cancelButtonRef}
            disabled={isCancelling}
            onClick={() => setConfirmCancel(true)}
            className={`mt-4 min-h-11 rounded-md border border-[var(--ob-border)] px-3 py-2 text-sm font-semibold text-[var(--ob-text)] ${interactiveFocusRingClass}`}
          >
            {isCancelling ? "Cancelling…" : "Cancel Refine setup"}
          </button>
        )}
        {error && (
          <p role="alert" className="mt-4 text-sm text-[var(--ob-text)]">
            {error}
          </p>
        )}
      </>
    );
  } else {
    leftContent = (
      <>
        <p className="ob-eyebrow">{refineEyebrow}</p>
        <h1 className="ob-heading">{t("onboarding.refine.title")}</h1>
        <p className="ob-subtext">{t("onboarding.refine.description")}</p>

        <ul className="ob-step-list mt-2">
          <li className="ob-step-item">
            <span className="ob-step-number">1</span>
            <span>{t("onboarding.refine.bullets.local")}</span>
          </li>
          <li className="ob-step-item">
            <span className="ob-step-number">2</span>
            <span>{t("onboarding.refine.bullets.tiny")}</span>
          </li>
          <li className="ob-step-item">
            <span className="ob-step-number">3</span>
            <span>{t("onboarding.refine.bullets.optional")}</span>
          </li>
        </ul>

        {(error || status?.issue) && (
          <p
            role="alert"
            className="mt-4 rounded-xl bg-[var(--danger-soft)] px-4 py-2 text-sm text-[var(--danger)]"
          >
            {error || status?.issue}
          </p>
        )}

        {Boolean(status?.setup_download_bytes) && (
          <p className="ob-footnote">
            {t("onboarding.refine.runtimeFootprint", {
              defaultValue:
                "Local runtime download: {{size}} MiB. The model downloads separately.",
              size: ((status?.setup_download_bytes ?? 0) / 1024 / 1024).toFixed(
                0,
              ),
            })}
          </p>
        )}
        <p className="ob-footnote">{t("onboarding.refine.footnote")}</p>
      </>
    );
  }

  // ─── Right visual ──────────────────────────────────────────────────────────

  let rightVisual: React.ReactNode;

  if (phase === "installing" || phase === "pulling" || phase === "checking") {
    rightVisual = (
      <div className="ob-visual-card ob-visual-center ob-visual-stack">
        <Loader2
          size={48}
          className="ob-spinner mx-auto mb-4"
          color="var(--ob-primary)"
        />
        <h3 className="ob-card-title">
          {phase === "pulling"
            ? t("onboarding.refine.pulling.title")
            : phase === "installing"
              ? t("onboarding.refine.installing.title")
              : t("onboarding.refine.checking")}
        </h3>
        <p className="ob-card-copy">
          {phase === "pulling"
            ? t("onboarding.refine.pulling.description", {
                model: refineModelId,
              })
            : phase === "installing"
              ? installProgress || t("onboarding.refine.installing.description")
              : t("onboarding.refine.checkingDescription")}
        </p>
      </div>
    );
  } else if (phase === "ready") {
    rightVisual = (
      <div className="ob-visual-card ob-visual-center ob-visual-stack">
        <div className="ob-hero-badge ob-hero-badge-sm">
          <Check size={28} color="var(--ob-primary)" />
        </div>
        <h3 className="ob-card-title">{t("onboarding.refine.ready.title")}</h3>
        <p className="ob-card-copy">
          {t("onboarding.refine.ready.description")}
        </p>
      </div>
    );
  } else {
    rightVisual = (
      <div className="ob-visual-card ob-visual-center ob-visual-stack">
        <div className="ob-hero-badge ob-hero-badge-sm">
          <Sparkles size={28} color="var(--ob-primary)" />
        </div>
        <h3 className="ob-card-title">{t("onboarding.refine.cardTitle")}</h3>
        <p className="ob-card-copy">{t("onboarding.refine.cardDescription")}</p>
      </div>
    );
  }

  return (
    <OnboardingLayout
      currentStep="refine"
      onBack={isInstalling || isPullingRefineModel ? undefined : onBack}
      footerActions={
        showFooterActions ? (
          <>
            <button
              type="button"
              ref={setupButtonRef}
              onClick={handleInstall}
              disabled={isInstalling}
              className={`inline-flex min-h-11 min-w-11 items-center justify-center rounded-md border border-[var(--ob-border)] bg-transparent px-3 py-2 text-sm font-semibold text-[var(--ob-text)] transition-colors hover:bg-[var(--ob-primary-light)] ${interactiveFocusRingClass}`}
            >
              {status?.running
                ? t("onboarding.refine.prepareCta", {
                    defaultValue: "Set up Refine model",
                  })
                : status?.can_install || status?.can_start
                  ? t("onboarding.refine.installCta")
                  : t("common.retry", { defaultValue: "Retry" })}
            </button>
            <button
              type="button"
              className="ob-btn-primary"
              onClick={handleSkip}
            >
              {t("onboarding.refine.skipCta")}
            </button>
          </>
        ) : undefined
      }
      leftContent={leftContent}
      rightContent={rightVisual}
    />
  );
};

export default RefineStep;
