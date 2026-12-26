import { useCallback, useEffect, useMemo, useState } from "react";
import { platform } from "@tauri-apps/plugin-os";
import { useTranslation } from "react-i18next";
import {
  checkAccessibilityPermission,
  checkInputMonitoringPermission,
  checkMicrophonePermission,
} from "tauri-plugin-macos-permissions-api";

import { commands, type PostProcessProviderConfiguration } from "@/bindings";
import { useSettings } from "@/hooks/useSettings";
import { useProviderConfiguration } from "@/hooks/useProviderConfiguration";

/** Render native configuration results; never infer credential or runtime policy. */
export function postProcessingGate(
  configuration: PostProcessProviderConfiguration | undefined,
  loading: boolean,
  error: string | null,
): Pick<DictationReadinessGate, "detail" | "state"> {
  if (loading)
    return { state: "warning", detail: "Checking provider configuration…" };
  if (error || !configuration)
    return {
      state: "warning",
      detail: error || "Provider status unavailable. Retry provider status.",
    };
  const issues = [
    ...new Set([
      ...configuration.readiness.issues,
      ...configuration.listing_issues,
    ]),
  ];
  if (issues.length) return { state: "warning", detail: issues.join(" ") };
  if (configuration.readiness.state === "ready")
    return { state: "ready", detail: "System model available." };
  if (configuration.readiness.state === "installed")
    return {
      state: "warning",
      detail:
        "Configured. Provider availability is checked when a request runs.",
    };
  return {
    state: "warning",
    detail: "Provider is not ready. Check Models & AI settings.",
  };
}

export type DictationReadinessGateId =
  | "microphone"
  | "accessibility"
  | "input_monitoring"
  | "stt_model"
  | "paste_method"
  | "post_processing"
  | "screen_context";

export type DictationReadinessState = "ready" | "warning" | "blocked";

export interface DictationReadinessGate {
  id: DictationReadinessGateId;
  label: string;
  detail: string;
  state: DictationReadinessState;
}

export interface DictationReadiness {
  overall: DictationReadinessState;
  blockingReason?: string;
  gates: DictationReadinessGate[];
  updatedAt: number;
  providerStatusError: string | null;
  retryProviderStatus: () => Promise<void>;
}

type PermissionSnapshot = {
  microphone: boolean | null;
  accessibility: boolean | null;
  inputMonitoring: boolean | null;
};

export function useDictationReadiness(): DictationReadiness {
  const { t } = useTranslation();
  const { settings, audioDevices } = useSettings();
  const providerStatus = useProviderConfiguration();
  const [permissions, setPermissions] = useState<PermissionSnapshot>({
    microphone: null,
    accessibility: null,
    inputMonitoring: null,
  });
  const [loadedModel, setLoadedModel] = useState<string | null>(null);
  const [checkedAt, setCheckedAt] = useState(() => Date.now());

  // `isCancelled` lets an unmount stop this mid-flight so the permission and
  // model IPC results are dropped instead of landing on a dead component.
  const refresh = useCallback(
    async (isCancelled: () => boolean = () => false) => {
      const os = platform();
      if (os === "macos") {
        const [microphone, accessibility, inputMonitoring] = await Promise.all([
          checkMicrophonePermission().catch(() => false),
          checkAccessibilityPermission().catch(() => false),
          checkInputMonitoringPermission().catch(() => false),
        ]);
        if (isCancelled()) return;
        setPermissions({ microphone, accessibility, inputMonitoring });
      } else if (os === "windows") {
        const status = await commands
          .getWindowsMicrophonePermissionStatus()
          .catch(() => null);
        if (isCancelled()) return;
        setPermissions({
          microphone: status ? status.overall_access !== "denied" : false,
          accessibility: true,
          inputMonitoring: true,
        });
      } else {
        setPermissions({
          microphone: true,
          accessibility: true,
          inputMonitoring: true,
        });
      }

      const modelStatus = await commands
        .getTranscriptionModelStatus()
        .catch(() => ({ status: "error" as const, error: "model status" }));
      if (isCancelled()) return;
      setLoadedModel(modelStatus.status === "ok" ? modelStatus.data : null);
      setCheckedAt(Date.now());
    },
    [],
  );

  useEffect(() => {
    let cancelled = false;
    const isCancelled = () => cancelled;
    void refresh(isCancelled);
    const id = window.setInterval(() => void refresh(isCancelled), 30_000);
    return () => {
      cancelled = true;
      window.clearInterval(id);
    };
  }, [refresh]);

  return useMemo(() => {
    const selectedModel = settings?.selected_model ?? "";
    const pasteMethod = settings?.paste_method ?? "ctrl_v";
    const clipboardHandling = settings?.clipboard_handling ?? "dont_modify";
    const clipboardOnlyEnabled =
      pasteMethod === "none" && clipboardHandling === "copy_to_clipboard";
    const postProcessingEnabled = settings?.post_process_enabled ?? false;
    const cleanupLevel = settings?.post_process_cleanup_level ?? "light";
    const postProvider = settings?.post_process_provider_id ?? "";
    const postConfiguration = providerStatus.configurations?.find(
      (row) => row.provider_id === postProvider,
    );
    const postGate = postProcessingGate(
      postConfiguration,
      providerStatus.loading,
      providerStatus.error,
    );
    const screenContextEnabled = settings?.screen_context_enabled ?? true;

    const gates: DictationReadinessGate[] = [
      {
        id: "microphone",
        label: t("appSections.readiness.gates.microphone.label"),
        detail:
          permissions.microphone === false
            ? t("appSections.readiness.gates.microphone.permissionBlocked")
            : audioDevices.length === 0
              ? t("appSections.readiness.gates.microphone.noDevice")
              : t("appSections.readiness.gates.microphone.ready"),
        state:
          permissions.microphone === false || audioDevices.length === 0
            ? "blocked"
            : "ready",
      },
      {
        id: "accessibility",
        label: t("appSections.readiness.gates.accessibility.label"),
        detail:
          permissions.accessibility === false
            ? t("appSections.readiness.gates.accessibility.blocked")
            : t("appSections.readiness.gates.accessibility.ready"),
        state:
          permissions.accessibility === false
            ? clipboardOnlyEnabled
              ? "warning"
              : "blocked"
            : "ready",
      },
      {
        id: "input_monitoring",
        label: t("appSections.readiness.gates.inputMonitoring.label"),
        detail:
          permissions.inputMonitoring === false
            ? t("appSections.readiness.gates.inputMonitoring.blocked")
            : t("appSections.readiness.gates.inputMonitoring.ready"),
        state: permissions.inputMonitoring === false ? "blocked" : "ready",
      },
      {
        id: "stt_model",
        label: t("appSections.readiness.gates.sttModel.label"),
        detail:
          selectedModel && loadedModel === selectedModel
            ? t("appSections.readiness.gates.sttModel.loaded", {
                model: selectedModel,
              })
            : selectedModel
              ? t("appSections.readiness.gates.sttModel.pending", {
                  model: selectedModel,
                })
              : t("appSections.readiness.gates.sttModel.missing"),
        state: selectedModel
          ? loadedModel === selectedModel
            ? "ready"
            : "warning"
          : "blocked",
      },
      {
        id: "paste_method",
        label: t("appSections.readiness.gates.pasteMethod.label"),
        detail:
          pasteMethod === "none"
            ? t("appSections.readiness.gates.pasteMethod.disabled")
            : pasteMethod === "direct"
              ? t("appSections.readiness.gates.pasteMethod.direct")
              : t("appSections.readiness.gates.pasteMethod.clipboard"),
        state:
          pasteMethod === "none" && !clipboardOnlyEnabled ? "warning" : "ready",
      },
      {
        id: "post_processing",
        label: t("appSections.readiness.gates.postProcessing.label"),
        ...(postProcessingEnabled && cleanupLevel !== "raw"
          ? postGate
          : {
              detail: t("appSections.readiness.gates.postProcessing.off"),
              state: "ready" as const,
            }),
      },
      {
        id: "screen_context",
        label: t("appSections.readiness.gates.screenContext.label"),
        detail: screenContextEnabled
          ? t("appSections.readiness.gates.screenContext.on")
          : t("appSections.readiness.gates.screenContext.off"),
        state: "ready",
      },
    ];

    const blockingGate = gates.find((gate) => gate.state === "blocked");
    const hasWarning = gates.some((gate) => gate.state === "warning");

    return {
      overall: blockingGate ? "blocked" : hasWarning ? "warning" : "ready",
      blockingReason: blockingGate?.detail,
      gates,
      updatedAt: checkedAt,
      providerStatusError: providerStatus.error,
      retryProviderStatus: providerStatus.refresh,
    };
  }, [
    audioDevices.length,
    checkedAt,
    loadedModel,
    permissions,
    settings,
    t,
    providerStatus.configurations,
    providerStatus.loading,
    providerStatus.error,
    providerStatus.refresh,
  ]);
}
