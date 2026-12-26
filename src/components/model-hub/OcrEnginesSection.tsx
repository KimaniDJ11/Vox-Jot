import React, {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import {
  AlertTriangle,
  Check,
  Download,
  FolderOpen,
  Globe,
  HardDrive,
  Languages,
  Loader2,
  ScanSearch,
  X,
} from "lucide-react";
import { createPortal } from "react-dom";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { openUrl } from "@tauri-apps/plugin-opener";

import {
  commands,
  type OcrModelCatalog,
  type OcrModelDescriptor,
  type OcrPreparationKind,
  type OcrPreparationProgress,
  type ScreenContextOcrEngine,
} from "@/bindings";
import HubModelCard, {
  type HubTrailing,
} from "@/components/model-hub/HubModelCard";
import {
  buildModelIdentityChips,
  inferArchitectureLabel,
  inferParameterClass,
  inferRuntimeFormat,
  mergeSizeWithIdentityChips,
} from "@/components/model-hub/modelIdentityChips";
import { Button } from "@/components/ui/Button";
import { ActionIconButton } from "@/components/ui/ActionIconButton";
import { useSettingsSlice, useUpdateSetting } from "@/hooks/useSettings";
import { usePortalTarget } from "@/hooks/usePortalTarget";
import { useTauriEvent } from "@/hooks/useTauriEvent";
import type { CompactBadgeItem } from "@/components/ui/CompactOverflow";
import { resolveModelProviderId } from "@/components/ui/ProviderIcon";
import ModelListControls from "@/components/model-hub/ModelListControls";
import LicenseAcknowledgementDialog, {
  type LicenseAcknowledgementGate,
} from "@/components/model-hub/LicenseAcknowledgementDialog";
import { downloadingModelFilesLabel } from "@/components/model-hub/downloadStatusLabels";
import {
  buildHubDownloadState,
  isDownloadActive,
  isDownloadCancelled,
  isDownloadFailed,
} from "@/components/model-hub/hubDownloadState";
import type { ModelHubControlState } from "@/components/model-hub/modelHubControls";
import {
  DEFAULT_MODEL_SORT_OPTIONS,
  orderModelList,
  TEST_SCORE_MODEL_SORT_OPTION,
  type ModelSortMode,
} from "@/lib/modelListOrdering";
import { storageLocationChip } from "@/components/model-hub/storageLocationChip";
import { getScreenOcrEvaluationResult } from "@/lib/screenOcrEvaluationResults";

type OcrProviderFilterValue = "all" | "system" | "neural" | "tesseract";

const OCR_LICENSE_ACKNOWLEDGEMENT_GATES: Record<
  string,
  LicenseAcknowledgementGate
> = {
  "chandra-ocr-2": {
    kind: "custom_review",
    licenseLabel: "Modified OpenRAIL-M",
    termsUrl: "https://huggingface.co/datalab-to/chandra-ocr-2",
    note: "Review the publisher's use restrictions before using this model outside personal, research, or covered startup use.",
  },
  "qwen2.5-vl-3b": {
    kind: "non_commercial",
    licenseLabel: "Qwen Research License",
    termsUrl:
      "https://huggingface.co/Qwen/Qwen2.5-VL-3B-Instruct/blob/main/LICENSE",
  },
  "nanonets-ocr2-3b-mlx": {
    kind: "non_commercial",
    licenseLabel: "Qwen Research License",
    termsUrl:
      "https://huggingface.co/Qwen/Qwen2.5-VL-3B-Instruct/blob/main/LICENSE",
  },
  "jina-ocr-v1": {
    kind: "non_commercial",
    licenseLabel: "CC BY-NC 4.0",
    termsUrl: "https://huggingface.co/jinaai/jina-ocr-v1",
  },
};

const ocrLicenseGate = (
  model: OcrModelDescriptor,
): LicenseAcknowledgementGate | null =>
  OCR_LICENSE_ACKNOWLEDGEMENT_GATES[model.id] ?? null;

type OcrDownloadProgressPayload = OcrPreparationProgress;

interface SystemPolicyOption {
  value: ScreenContextOcrEngine;
  titleKey: string;
  defaultTitle: string;
  descriptionKey: string;
  defaultDescription: string;
}

const SYSTEM_POLICY_OPTIONS: SystemPolicyOption[] = [
  {
    value: "native_then_backup",
    titleKey: "modelHub.ocr.options.nativeThenBackup.title",
    defaultTitle: "Smart (default)",
    descriptionKey: "modelHub.ocr.options.nativeThenBackup.description",
    defaultDescription:
      "Use the OS-native OCR first, fall back to Tesseract on failure or empty results.",
  },
  {
    value: "native_only",
    titleKey: "modelHub.ocr.options.nativeOnly.title",
    defaultTitle: "System OCR only",
    descriptionKey: "modelHub.ocr.options.nativeOnly.description",
    defaultDescription:
      "Use the operating system's built-in OCR only — Apple Vision on macOS, Windows.Media.Ocr on Windows.",
  },
  {
    value: "backup_only",
    titleKey: "modelHub.ocr.options.backupOnly.title",
    defaultTitle: "Tesseract only",
    descriptionKey: "modelHub.ocr.options.backupOnly.description",
    defaultDescription:
      "Always use the bundled Tesseract engine. Useful for parity testing or when system OCR underperforms.",
  },
  {
    value: "auto",
    titleKey: "modelHub.ocr.options.auto.title",
    defaultTitle: "Auto",
    descriptionKey: "modelHub.ocr.options.auto.description",
    defaultDescription:
      "Let Vox Jot pick the best engine for your platform and current language coverage.",
  },
];

interface OcrEnginesSectionProps {
  titleActionTargetId?: string;
  hubSearchQuery?: string;
  modelHubControls?: ModelHubControlState;
  hubFilterLabels?: boolean;
}

function detectPlatform(): "mac" | "windows" | "linux" | "unknown" {
  if (typeof navigator === "undefined") return "unknown";
  const ua = navigator.userAgent.toLowerCase();
  if (ua.includes("mac")) return "mac";
  if (ua.includes("win")) return "windows";
  if (ua.includes("linux")) return "linux";
  return "unknown";
}

function systemVendorLabel(
  platform: ReturnType<typeof detectPlatform>,
  translate: TFunction,
): string {
  if (platform === "mac") {
    return translate("modelHub.ocr.vendor.appleVision", {
      defaultValue: "Apple Vision + Tesseract",
    });
  }
  if (platform === "windows") {
    return translate("modelHub.ocr.vendor.windowsMediaOcr", {
      defaultValue: "Windows.Media.Ocr + Tesseract",
    });
  }
  return translate("modelHub.ocr.vendor.linuxSystem", {
    defaultValue: "Tesseract (system)",
  });
}

function ocrBackendLabel(model: OcrModelDescriptor, translate: TFunction) {
  switch (model.backend) {
    case "paddle_det_rec":
      return translate("modelHub.ocr.backends.paddleDetRec", {
        defaultValue: "Detector + recognizer",
      });
    case "paddle_vl":
      return translate("modelHub.ocr.backends.paddleVl", {
        defaultValue: "Vision-language",
      });
    case "transformers_vl":
      return translate("modelHub.ocr.backends.transformersVl", {
        defaultValue: "VL transformer",
      });
    case "mlx_vl":
      return translate("modelHub.ocr.backends.mlxVl", {
        defaultValue: "MLX VL",
      });
    case "tessdata_pack":
      return translate("modelHub.ocr.backends.tessdata", {
        defaultValue: "Tessdata pack",
      });
    default:
      return translate("modelHub.ocr.backends.ocrRuntime", {
        defaultValue: "OCR runtime",
      });
  }
}

const OcrEnginesSection: React.FC<OcrEnginesSectionProps> = ({
  titleActionTargetId,
  hubSearchQuery,
  modelHubControls,
  hubFilterLabels = false,
}) => {
  const { t } = useTranslation();
  const updateSetting = useUpdateSetting();
  const {
    screen_context_ocr_engine: engineValue,
    screen_context_ocr_neural_model_id: neuralModelId,
  } = useSettingsSlice([
    "screen_context_ocr_engine",
    "screen_context_ocr_neural_model_id",
  ] as const);
  const currentEngine: ScreenContextOcrEngine =
    (engineValue as ScreenContextOcrEngine | undefined) ?? "native_then_backup";
  const currentNeural = (neuralModelId as string | undefined | null) ?? null;

  const [localProviderFilter, setLocalProviderFilter] =
    useState<OcrProviderFilterValue>("all");
  const [localSortMode, setLocalSortMode] =
    useState<ModelSortMode>("best_match");
  const providerFilter = (modelHubControls?.providerFilter ??
    localProviderFilter) as OcrProviderFilterValue;
  const sortMode = modelHubControls?.sortMode ?? localSortMode;
  const setProviderFilter = useCallback(
    (value: OcrProviderFilterValue) => {
      if (modelHubControls) {
        modelHubControls.setProviderFilter(value);
        return;
      }
      setLocalProviderFilter(value);
    },
    [modelHubControls],
  );
  const setSortMode = modelHubControls?.setSortMode ?? setLocalSortMode;
  const [catalog, setCatalog] = useState<OcrModelCatalog | null>(null);
  const [operationError, setOperationError] = useState<string | null>(null);
  const [catalogLoadError, setCatalogLoadError] = useState<string | null>(null);
  const catalogError = operationError ?? catalogLoadError;
  const [busyId, setBusyId] = useState<string | null>(null);
  const [confirmingDeleteId, setConfirmingDeleteId] = useState<string | null>(
    null,
  );
  const [confirmingReplace, setConfirmingReplace] = useState<{
    id: string;
    source: string;
  } | null>(null);
  const [licenseGateDownloadModel, setLicenseGateDownloadModel] =
    useState<OcrModelDescriptor | null>(null);
  const [downloadProgress, setDownloadProgress] = useState<
    Record<
      string,
      Pick<OcrDownloadProgressPayload, "stage" | "percentage"> &
        Partial<
          Pick<OcrDownloadProgressPayload, "file" | "error" | "operation">
        >
    >
  >({});

  const [cancellingDownloads, setCancellingDownloads] = useState<Set<string>>(
    new Set(),
  );

  const operations = useRef(new Map<string, symbol>());
  const previousPreparations = useRef(
    new Map<
      string,
      { kind: OcrPreparationKind; source?: string; replaceExisting?: boolean }
    >(),
  );
  const catalogRequest = useRef(0);
  const live = useRef(true);
  useEffect(() => {
    live.current = true;
    return () => {
      live.current = false;
      catalogRequest.current += 1;
      operations.current.clear();
    };
  }, []);
  const pendingCancellations = useRef(new Map<string, symbol>());
  const finishCancellation = useCallback((modelId: string) => {
    pendingCancellations.current.delete(modelId);
    setCancellingDownloads((current) => {
      if (!current.has(modelId)) return current;
      const next = new Set(current);
      next.delete(modelId);
      return next;
    });
  }, []);

  const headerActionPortal = usePortalTarget(titleActionTargetId ?? null);
  const platform = useMemo(() => detectPlatform(), []);

  const refreshCatalog = useCallback(async () => {
    const request = ++catalogRequest.current;
    try {
      const result = await commands.getOcrModelCatalog();
      if (!live.current || request !== catalogRequest.current) return;
      if (result.status === "ok") {
        setCatalog(result.data);
        setCatalogLoadError(null);
      } else setCatalogLoadError(result.error);
    } catch (error) {
      if (live.current && request === catalogRequest.current)
        setCatalogLoadError(
          error instanceof Error ? error.message : String(error),
        );
    }
  }, []);

  useEffect(() => {
    void refreshCatalog();
  }, [refreshCatalog]);

  useTauriEvent("external-model-storage-changed", () => {
    void refreshCatalog();
  });

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      try {
        const activeDownloadIds = await commands.getActiveOcrDownloads();
        if (cancelled || activeDownloadIds.length === 0) return;

        setDownloadProgress((prev) => {
          const next = { ...prev };
          for (const id of activeDownloadIds) {
            next[id] ??= {
              stage: "preparing",
              percentage: 0,
            };
          }
          return next;
        });
      } catch (err) {
        if (!cancelled) {
          console.warn("Failed to rehydrate active OCR downloads:", err);
        }
      }
    })();

    return () => {
      cancelled = true;
    };
  }, []);

  useTauriEvent<OcrDownloadProgressPayload>(
    "ocr-download-progress",
    (event) => {
      const payload = event.payload;
      const id = payload.catalog_id;
      if (!id) return;
      const terminal = ["complete", "cancelled", "failed"].includes(
        payload.stage,
      );
      if (terminal && operations.current.has(id)) return;
      if (payload.operation) {
        const prior = previousPreparations.current.get(id);
        previousPreparations.current.set(id, {
          kind: payload.operation,
          ...(payload.operation === "import" && prior?.source
            ? { source: prior.source, replaceExisting: prior.replaceExisting }
            : {}),
        });
      }
      setDownloadProgress((prev) => ({
        ...prev,
        [id]: {
          stage: payload.stage,
          percentage: payload.percentage,
          file: payload.file,
          error: payload.error,
          operation:
            payload.operation ??
            previousPreparations.current.get(id)?.kind ??
            null,
        },
      }));
      if (terminal) {
        finishCancellation(id);
        void refreshCatalog();
      }
    },
  );
  const observingPreparation = Object.entries(downloadProgress).some(
    ([id, p]) => !operations.current.has(id) && isDownloadActive(p),
  );
  useEffect(() => {
    if (!observingPreparation) return;
    let disposed = false;
    const observers = Object.entries(downloadProgress)
      .filter(([id, p]) => !operations.current.has(id) && isDownloadActive(p))
      .map(([id]) => id);
    const poll = window.setInterval(() => {
      void (async () => {
        try {
          const ids = await commands.getActiveOcrDownloads();
          if (disposed || !live.current) return;
          const drained = observers.filter(
            (id) => !ids.includes(id) && !operations.current.has(id),
          );
          if (!drained.length) return;
          for (const id of drained) finishCancellation(id);
          setDownloadProgress((previous) => {
            const next = { ...previous };
            for (const id of drained) {
              if (!operations.current.has(id) && isDownloadActive(next[id]))
                delete next[id];
            }
            return next;
          });
          void refreshCatalog();
        } catch {
          /* A later poll or terminal result can reconcile an unavailable native projection. */
        }
      })();
    }, 1000);
    return () => {
      disposed = true;
      window.clearInterval(poll);
    };
  }, [
    observingPreparation,
    downloadProgress,
    finishCancellation,
    refreshCatalog,
  ]);

  const onSelectSystemPolicy = async (engine: ScreenContextOcrEngine) => {
    if (currentNeural) {
      const res = await commands.setOcrModelSelection(null);
      if (res.status === "error") {
        setOperationError(res.error);
        return;
      }
      await refreshCatalog();
    }
    if (engine !== currentEngine) {
      await updateSetting("screen_context_ocr_engine", engine as never);
    }
  };

  const onSelectNeural = async (model: OcrModelDescriptor) => {
    if (!model.installed) return;
    catalogRequest.current += 1;
    setOperationError(null);
    setBusyId(model.id);
    try {
      const res = await commands.setOcrModelSelection(model.id);
      if (res.status === "error") {
        setOperationError(res.error);
        await refreshCatalog();
        return;
      }
      setOperationError(null);
      await refreshCatalog();
    } catch (error) {
      if (live.current) {
        setOperationError(
          error instanceof Error ? error.message : String(error),
        );
        void refreshCatalog();
      }
    } finally {
      if (live.current)
        setBusyId((current) => (current === model.id ? null : current));
    }
  };

  const onDownloadNeuralHf = async (model: OcrModelDescriptor) => {
    if (!model.installed && ocrLicenseGate(model)) {
      setLicenseGateDownloadModel(model);
      return;
    }
    await downloadNeuralHf(model);
  };

  const runPreparation = async (
    model: OcrModelDescriptor,
    kind: OcrPreparationKind,
    source?: string,
    replaceExisting = false,
  ) => {
    if (!live.current || operations.current.has(model.id)) return;
    const token = Symbol(model.id);
    operations.current.set(model.id, token);
    previousPreparations.current.set(model.id, {
      kind,
      source,
      replaceExisting,
    });
    catalogRequest.current += 1;
    setBusyId(model.id);
    setOperationError(null);
    setDownloadProgress((previous) => ({
      ...previous,
      [model.id]: {
        stage: "preparing",
        percentage: 0,
        file: model.hf_repo_id,
        error: null,
        operation: kind,
      },
    }));
    const owns = () =>
      live.current && operations.current.get(model.id) === token;
    const fail = (detail: string) => {
      if (!owns()) return;
      setOperationError(detail);
      setDownloadProgress((previous) => ({
        ...previous,
        [model.id]: {
          stage: detail === "Download cancelled." ? "cancelled" : "failed",
          percentage: 0,
          file: model.hf_repo_id,
          error: detail,
          operation: kind,
        },
      }));
    };
    try {
      const result =
        kind === "import"
          ? await commands.importOcrModelFromDisk(
              model.id,
              source!,
              replaceExisting,
            )
          : kind === "runtime"
            ? await commands.prepareOcrRuntime(model.id)
            : await commands.downloadOcrModel(model.id);
      if (!owns()) return;
      if (result.status === "error") {
        fail(result.error);
        void refreshCatalog();
        return;
      }
      setOperationError(null);
      setDownloadProgress((previous) => {
        const next = { ...previous };
        delete next[model.id];
        return next;
      });
      await refreshCatalog();
    } catch (error) {
      fail(error instanceof Error ? error.message : String(error));
      void refreshCatalog();
    } finally {
      if (owns()) {
        operations.current.delete(model.id);
        finishCancellation(model.id);
        setBusyId((current) => (current === model.id ? null : current));
      }
    }
  };
  const downloadNeuralHf = (model: OcrModelDescriptor) =>
    runPreparation(model, "download");
  const prepareOcrRuntime = (model: OcrModelDescriptor) =>
    runPreparation(model, "runtime");

  const clearOcrDownloadProgress = useCallback((modelId: string) => {
    setDownloadProgress((prev) => {
      const next = { ...prev };
      delete next[modelId];
      return next;
    });
  }, []);

  const cancelOcrDownload = useCallback(
    async (modelId: string) => {
      const request = Symbol(modelId);
      pendingCancellations.current.set(modelId, request);
      setCancellingDownloads((current) => new Set(current).add(modelId));
      try {
        const result = await commands.cancelArtifactDownload("ocr", modelId);
        if (pendingCancellations.current.get(modelId) !== request) return;
        if (result.status === "error") {
          setOperationError(result.error);
          finishCancellation(modelId);
        }
        // Acknowledgment only requests cancellation. Retain visible status until
        // the native terminal event or owning command actually finishes.
      } catch (error) {
        if (pendingCancellations.current.get(modelId) !== request) return;
        setOperationError(
          error instanceof Error ? error.message : String(error),
        );
        finishCancellation(modelId);
      }
    },
    [finishCancellation],
  );

  const closeLicenseGateDownload = useCallback(() => {
    if (busyId) return;
    setLicenseGateDownloadModel(null);
  }, [busyId]);

  const confirmLicenseGateDownload = useCallback(() => {
    if (!licenseGateDownloadModel || busyId) return;
    const model = licenseGateDownloadModel;
    setLicenseGateDownloadModel(null);
    void downloadNeuralHf(model);
  }, [busyId, licenseGateDownloadModel]);

  const onImportNeural = async (model: OcrModelDescriptor) => {
    let picked: string | null = null;
    try {
      const dialogState = await commands.setModelHubNativeDialogActive(true);
      if (dialogState.status === "error") {
        throw new Error(dialogState.error);
      }
      const result = await openDialog({
        directory: true,
        multiple: false,
        title: t("modelHub.ocr.actions.pickCopyFolderTitle", {
          modelName: model.title,
          defaultValue: `Pick ${model.title} files to copy into Vox Jot model storage`,
        }),
      });
      picked = typeof result === "string" ? result : null;
    } catch (err) {
      setOperationError(err instanceof Error ? err.message : String(err));
      return;
    } finally {
      try {
        await commands.setModelHubNativeDialogActive(false);
      } catch (err) {
        console.warn("Failed to clear Model Hub native dialog state:", err);
      }
    }
    if (!picked) return;

    if (!live.current) return;
    if (model.installed) {
      setConfirmingReplace({ id: model.id, source: picked });
      return;
    }
    await runPreparation(model, "import", picked);
  };

  const onDeleteNeural = async (model: OcrModelDescriptor) => {
    catalogRequest.current += 1;
    setOperationError(null);
    setBusyId(model.id);
    try {
      const res = await commands.deleteOcrModel(model.id);
      if (res.status === "error") {
        setOperationError(res.error);
        return;
      }
      setConfirmingDeleteId(null);
      await refreshCatalog();
    } catch (error) {
      if (live.current) {
        setOperationError(
          error instanceof Error ? error.message : String(error),
        );
        void refreshCatalog();
      }
    } finally {
      if (live.current)
        setBusyId((current) => (current === model.id ? null : current));
    }
  };

  const providerSelectOptions = useMemo(() => {
    const idle = hubFilterLabels
      ? t("modelHub.ocr.filters.providerIdle", { defaultValue: "Provider" })
      : t("modelHub.ocr.filters.allProviders", {
          defaultValue: "All providers",
        });
    return [
      { value: "all" as const, label: idle },
      {
        value: "system" as const,
        label: t("modelHub.ocr.filters.system", { defaultValue: "System OCR" }),
      },
      {
        value: "neural" as const,
        label: t("modelHub.ocr.filters.neural", {
          defaultValue: "Neural OCR",
        }),
      },
      {
        value: "tesseract" as const,
        label: t("modelHub.ocr.filters.tesseract", {
          defaultValue: "Tesseract",
        }),
      },
    ];
  }, [hubFilterLabels, t]);
  const selectedProviderLabel = useMemo(() => {
    const idle = hubFilterLabels
      ? t("modelHub.ocr.filters.providerIdle", { defaultValue: "Provider" })
      : t("modelHub.ocr.filters.allProviders", {
          defaultValue: "All providers",
        });
    if (providerFilter === "all") {
      return idle;
    }
    return (
      providerSelectOptions.find((option) => option.value === providerFilter)
        ?.label ??
      providerFilter ??
      idle
    );
  }, [hubFilterLabels, providerFilter, providerSelectOptions, t]);

  useEffect(() => {
    if (modelHubControls) return;
    if (
      providerFilter !== "all" &&
      !providerSelectOptions.some((option) => option.value === providerFilter)
    ) {
      setProviderFilter("all");
    }
  }, [
    modelHubControls,
    providerFilter,
    providerSelectOptions,
    setProviderFilter,
  ]);

  const sortOptions = useMemo(
    () => [...DEFAULT_MODEL_SORT_OPTIONS, TEST_SCORE_MODEL_SORT_OPTION],
    [],
  );
  const selectedSortLabel = useMemo(
    () =>
      sortOptions.find((option) => option.value === sortMode)?.label ??
      "Best Match",
    [sortMode, sortOptions],
  );

  const showSystemCard = useMemo(() => {
    if (providerFilter === "neural" || providerFilter === "tesseract")
      return false;
    const q = (hubSearchQuery ?? "").trim().toLowerCase();
    if (!q) return true;
    const haystack = [
      t("modelHub.ocr.systemCard.title", { defaultValue: "System OCR" }),
      systemVendorLabel(platform, t),
      ...SYSTEM_POLICY_OPTIONS.map((option) =>
        [
          t(option.titleKey, { defaultValue: option.defaultTitle }),
          t(option.descriptionKey, {
            defaultValue: option.defaultDescription,
          }),
        ].join(" "),
      ),
    ]
      .join(" ")
      .toLowerCase();
    return haystack.includes(q);
  }, [hubSearchQuery, platform, providerFilter, t]);

  const filteredCatalogModels = useMemo(() => {
    if (!catalog) return [];
    let models = catalog.models;
    if (providerFilter === "neural") {
      models = models.filter((model) => model.backend !== "tessdata_pack");
    } else if (providerFilter === "tesseract") {
      models = models.filter((model) => model.backend === "tessdata_pack");
    } else if (providerFilter === "system") {
      return [];
    }

    const q = (hubSearchQuery ?? "").trim().toLowerCase();
    if (!q) return models;
    return models.filter((model) => {
      const haystack = [
        model.title,
        model.vendor,
        model.description,
        model.languages_label,
      ]
        .join(" ")
        .toLowerCase();
      return haystack.includes(q);
    });
  }, [catalog, hubSearchQuery, providerFilter]);

  const installedCatalogModels = useMemo(() => {
    return orderModelList(
      filteredCatalogModels.filter((model) => model.installed),
      "downloaded",
      sortMode,
      {
        label: (model) => model.title,
        active: (model) => model.id === currentNeural,
        installed: (model) => model.installed,
        runnable: (model) => model.runnable,
        rank: (model) => getScreenOcrEvaluationResult(model.id)?.rank,
        latencyMs: (model) =>
          getScreenOcrEvaluationResult(model.id)?.averageLatencyMs,
        providerRank: (model) =>
          model.backend === "tessdata_pack"
            ? 0
            : model.backend === "paddle_det_rec"
              ? 1
              : 2,
      },
    );
  }, [currentNeural, filteredCatalogModels, sortMode]);

  const downloadableCatalogModels = useMemo(
    () =>
      orderModelList(
        filteredCatalogModels.filter((model) => !model.installed),
        "available",
        sortMode,
        {
          label: (model) => model.title,
          active: (model) => model.id === currentNeural,
          installed: (model) => model.installed,
          runnable: (model) => model.runnable,
          gated: (model) => Boolean(ocrLicenseGate(model)),
          rank: (model) => getScreenOcrEvaluationResult(model.id)?.rank,
          latencyMs: (model) =>
            getScreenOcrEvaluationResult(model.id)?.averageLatencyMs,
          providerRank: (model) =>
            model.backend === "tessdata_pack"
              ? 0
              : model.backend === "paddle_det_rec"
                ? 1
                : 2,
        },
      ),
    [currentNeural, filteredCatalogModels, sortMode],
  );

  const providerLanguageFilters = hubFilterLabels ? (
    <ModelListControls
      provider={{
        value: providerFilter,
        options: providerSelectOptions,
        onChange: (value) => setProviderFilter(value as OcrProviderFilterValue),
        label: selectedProviderLabel,
        show: true,
      }}
      sort={{
        value: sortMode,
        options: sortOptions,
        onChange: setSortMode,
        label: selectedSortLabel,
      }}
    />
  ) : null;

  const headerContent =
    headerActionPortal && providerLanguageFilters
      ? createPortal(providerLanguageFilters, headerActionPortal)
      : null;

  const systemActive = currentNeural === null;
  const systemVendor = systemVendorLabel(platform, t);

  // Top-right reserved for status only — vendor moved to subline.
  const systemHeaderBadges: CompactBadgeItem[] = [
    systemActive
      ? {
          id: "active",
          label: t("modelHub.ocr.badges.active", { defaultValue: "Active" }),
          variant: "primary",
          icon: <Check className="h-3.5 w-3.5" aria-hidden />,
          detail: t("modelHub.ocr.badges.activeDetail", {
            defaultValue: "Currently selected screen OCR engine.",
          }),
        }
      : null,
  ].filter(Boolean) as CompactBadgeItem[];

  const systemCardProviderId =
    platform === "mac"
      ? "apple_intelligence"
      : platform === "windows"
        ? "microsoft"
        : "system_builtin";

  const systemCard = (
    <HubModelCard
      key="system-ocr"
      title={t("modelHub.ocr.systemCard.title", { defaultValue: "System OCR" })}
      providerId={systemCardProviderId}
      subline={systemVendor}
      headerBadges={systemHeaderBadges}
      headerBadgesMaxVisible={2}
      description={t("modelHub.ocr.systemCard.description", {
        defaultValue:
          "Built-in routing across Apple Vision / Windows.Media.Ocr and the bundled Tesseract fallback.",
      })}
      capabilityChips={[
        ...buildModelIdentityChips({
          params: inferParameterClass(["System OCR", systemVendor]),
          arch: inferArchitectureLabel(
            ["System OCR", systemVendor],
            systemVendor,
          ),
          format: inferRuntimeFormat(
            [systemVendor, currentEngine],
            t("modelHub.ocr.meta.osBuiltIn", { defaultValue: "OS built-in" }),
          ),
        }),
        {
          id: "capability-coverage",
          label: t("modelHub.ocr.meta.osBuiltIn", {
            defaultValue: "OS built-in",
          }),
          variant: "secondary",
          icon: <Languages className="h-3 w-3" />,
          detail: t("modelHub.ocr.languages.nativeOnly", {
            defaultValue:
              "Follows your OS language and regional text recognition settings.",
          }),
        },
        {
          id: "capability-backend",
          label: t("modelHub.ocr.meta.adaptive", { defaultValue: "Adaptive" }),
          variant: "secondary",
          icon: <ScanSearch className="h-3 w-3" />,
          detail: t("modelHub.ocr.options.nativeThenBackup.description", {
            defaultValue:
              "Use the OS-native OCR first, fall back to Tesseract on failure or empty results.",
          }),
        },
      ]}
      footerMetaItems={[
        t("modelHub.ocr.meta.balanced", { defaultValue: "Balanced" }),
        t("modelHub.ocr.meta.fastest", { defaultValue: "Fastest path" }),
        t("modelHub.ocr.meta.osBuiltIn", { defaultValue: "OS built-in" }),
      ]}
      footerMetaIcon={<Globe className="h-3.5 w-3.5" aria-hidden />}
      footerOverflowLabel={t("modelHub.ocr.systemCard.title", {
        defaultValue: "System OCR",
      })}
      active={systemActive}
      footerExtra={
        <div className="flex flex-col gap-2 rounded-lg border border-[var(--border)] bg-[var(--panel-bg)] p-3">
          <p className="text-xs font-semibold uppercase tracking-widest text-[var(--muted)]">
            {t("modelHub.ocr.systemCard.routingLabel", {
              defaultValue: "Routing",
            })}
          </p>
          <div className="flex flex-wrap gap-2">
            {SYSTEM_POLICY_OPTIONS.map((option) => {
              const isActive = systemActive && option.value === currentEngine;
              return (
                <button
                  key={option.value}
                  type="button"
                  onClick={(event) => {
                    event.stopPropagation();
                    void onSelectSystemPolicy(option.value);
                  }}
                  className={`rounded-full border px-3 py-1 text-xs font-semibold transition-colors ${
                    isActive
                      ? "border-[var(--accent)] bg-logo-primary text-[var(--logo-primary-foreground)]"
                      : "border-[var(--border)] bg-[var(--card)] text-[var(--text)] hover:border-[var(--accent)]"
                  }`}
                  title={t(option.descriptionKey, {
                    defaultValue: option.defaultDescription,
                  })}
                >
                  {t(option.titleKey, { defaultValue: option.defaultTitle })}
                </button>
              );
            })}
          </div>
        </div>
      }
    />
  );

  const renderNeuralCard = (model: OcrModelDescriptor) => {
    const isActive = currentNeural === model.id;
    const isBusy = busyId === model.id;
    const isConfirmingDelete = confirmingDeleteId === model.id;
    const replacement =
      confirmingReplace?.id === model.id ? confirmingReplace : null;
    const isConfirming = Boolean(isConfirmingDelete || replacement);

    // Top-right reserved for status only — vendor moves to subline.
    const headerBadges: CompactBadgeItem[] = [
      isActive
        ? {
            id: "active",
            label: t("modelHub.ocr.badges.active", { defaultValue: "Active" }),
            variant: "primary",
            icon: <Check className="h-3.5 w-3.5" aria-hidden />,
            detail: t("modelHub.ocr.badges.activeDetail", {
              defaultValue: "Currently selected screen OCR engine.",
            }),
          }
        : null,
      model.installed && !model.runnable
        ? {
            id: "runtime-needed",
            label: t("modelHub.ocr.badges.runtimeNeeded", {
              defaultValue: "Runtime needed",
            }),
            variant: "secondary",
            icon: <AlertTriangle className="h-3.5 w-3.5" aria-hidden />,
            detail: t("modelHub.ocr.badges.runtimeNeededDetail", {
              defaultValue:
                "The model files are present, but the managed OCR runtime is not installed or verified yet.",
            }),
          }
        : null,
    ].filter(Boolean) as CompactBadgeItem[];
    const titleBadges: CompactBadgeItem[] = [
      ocrLicenseGate(model)
        ? {
            id: "license-gate",
            label: t("modelHub.licenseGate.badge", {
              defaultValue: "Restricted license",
            }),
            variant: "secondary",
            icon: <AlertTriangle className="h-3 w-3" />,
            detail: t("modelHub.licenseGate.badgeDetail", {
              defaultValue:
                "Requires acknowledging publisher license restrictions before download.",
            }),
          }
        : null,
    ].filter(Boolean) as CompactBadgeItem[];

    const backendLabel = ocrBackendLabel(model, t);
    const identityChips = buildModelIdentityChips({
      params: inferParameterClass([
        model.title,
        model.id,
        model.vendor,
        backendLabel,
      ]),
      arch: inferArchitectureLabel(
        [model.title, model.id, model.vendor, backendLabel],
        model.vendor,
      ),
      format: inferRuntimeFormat(
        [backendLabel, model.backend, model.source_kind, model.hf_repo_id],
        backendLabel,
      ),
    });
    const sizeChip: CompactBadgeItem = {
      id: "capability-size",
      label: model.size_hint_label,
      variant: "secondary",
      icon: <HardDrive className="h-3 w-3" />,
      detail: t("modelSelector.sizeDetail", {
        defaultValue: "Approximate disk size after download.",
      }),
    };
    const capabilityChips: CompactBadgeItem[] = [
      ...mergeSizeWithIdentityChips(identityChips, sizeChip),
      storageLocationChip(t, model.installed, model.storage_location),
      {
        id: "capability-languages",
        label: model.languages_label,
        variant: "secondary",
        icon: <Languages className="h-3 w-3" />,
        detail: t("modelHub.ocr.languages.tesseract", {
          defaultValue:
            "Depends on installed tessdata packs (often English-first unless you add more).",
        }),
      },
      {
        id: "capability-backend",
        label: backendLabel,
        variant: "secondary",
        icon: <ScanSearch className="h-3 w-3" />,
        detail: t("modelHub.ocr.badges.vendorDetail", {
          defaultValue: "Screen OCR runtime used for this mode.",
        }),
      },
      model.backend !== "tessdata_pack"
        ? {
            id: "capability-runtime",
            label: t("modelHub.ocr.meta.managedRuntime", {
              defaultValue: "Managed runtime",
            }),
            variant: "secondary",
            icon: <Download className="h-3 w-3" />,
            detail: t("modelHub.ocr.meta.managedRuntimeDetail", {
              defaultValue:
                "Download installs the model and the Vox Jot OCR runtime when needed.",
            }),
          }
        : null,
    ].filter(Boolean) as CompactBadgeItem[];
    const footerMetaItems = [
      backendLabel,
      model.license_label,
      model.hf_repo_id,
    ].filter(Boolean) as string[];

    let trailing: HubTrailing = null;
    const dl = downloadProgress[model.id];
    const downloadActive =
      operations.current.has(model.id) || isDownloadActive(dl);
    const downloadCancelled = isDownloadCancelled(dl);
    const downloadFailed = isDownloadFailed(dl);
    const downloadRecoverable = downloadFailed || downloadCancelled;
    const needsRuntimeSetup = model.installed && !model.runnable;

    if (!model.installed && !downloadActive && !downloadRecoverable) {
      trailing = {
        kind: "acquire",
        label: t("modelHub.ocr.actions.downloadFromHub", {
          modelName: model.title,
          repoId: model.hf_repo_id,
          defaultValue:
            "Download {{modelName}} from Hugging Face ({{repoId}}). Neural OCR downloads also install the Vox Jot OCR runtime when needed.",
        }),
        disabled: isBusy && busyId === model.id,
        busy: isBusy && busyId === model.id,
        onClick: () => void onDownloadNeuralHf(model),
      };
    } else if (needsRuntimeSetup && !downloadActive && !downloadRecoverable) {
      trailing = {
        kind: "acquire",
        label: t("modelHub.ocr.actions.setUpRuntime", {
          modelName: model.title,
          defaultValue: "Set up OCR runtime for {{modelName}}",
        }),
        disabled: isBusy && busyId === model.id,
        busy: isBusy && busyId === model.id,
        onClick: () => void prepareOcrRuntime(model),
      };
    } else if (!isConfirmingDelete && model.storage_location !== "external") {
      trailing = {
        kind: "remove",
        busy: isBusy,
        label: t("modelHub.ocr.actions.remove", {
          modelName: model.title,
          defaultValue: `Remove ${model.title}`,
        }),
        onClick: () => setConfirmingDeleteId(model.id),
      };
    }

    const dlPercentage =
      dl && typeof dl.percentage === "number" && Number.isFinite(dl.percentage)
        ? Math.min(downloadActive ? 99 : 100, Math.round(dl.percentage))
        : null;
    const activeDownloadLabel = cancellingDownloads.has(model.id)
      ? t("modelHub.download.cancelling", {
          defaultValue: "Cancelling download...",
        })
      : dl?.stage === "importing"
        ? t("modelHub.ocr.download.importing", {
            defaultValue: "Importing model files...",
          })
        : dl?.stage === "installing"
          ? t("modelHub.ocr.download.verifying", {
              defaultValue: "Verifying model files...",
            })
          : dl?.stage === "preparing"
            ? downloadingModelFilesLabel(t)
            : dl?.stage === "runtime-downloading"
              ? t("modelHub.ocr.download.runtimeDownloading", {
                  defaultValue: "Downloading OCR runtime...",
                })
              : dl?.stage === "runtime-installing"
                ? t("modelHub.ocr.download.runtimeInstalling", {
                    defaultValue: "Installing OCR runtime...",
                  })
                : downloadingModelFilesLabel(t);
    const downloadState = buildHubDownloadState({
      t,
      progress: dl,
      activeLabel: activeDownloadLabel,
      failedLabel: t("modelHub.ocr.download.failed", {
        defaultValue: "OCR download failed",
      }),
      progressPct: dlPercentage,
      indeterminate:
        dlPercentage === null ||
        dl?.stage === "preparing" ||
        dl?.stage === "installing" ||
        dl?.stage === "runtime-installing",
      cancelling: cancellingDownloads.has(model.id),
      onCancel: downloadActive
        ? () => void cancelOcrDownload(model.id)
        : undefined,
      onRetry: downloadRecoverable
        ? () => {
            const previous = previousPreparations.current.get(model.id);
            if (previous?.kind === "import" || dl?.operation === "import") {
              if (previous?.source) {
                if (model.installed && !previous.replaceExisting)
                  setConfirmingReplace({
                    id: model.id,
                    source: previous.source,
                  });
                else
                  void runPreparation(
                    model,
                    "import",
                    previous.source,
                    previous.replaceExisting,
                  );
              } else void onImportNeural(model);
            } else
              void (needsRuntimeSetup
                ? prepareOcrRuntime(model)
                : onDownloadNeuralHf(model));
          }
        : undefined,
      onDismiss: downloadRecoverable
        ? () => clearOcrDownloadProgress(model.id)
        : undefined,
    });

    const footerExtra = isConfirming ? (
      <div
        className="flex flex-col gap-2 rounded-lg border border-[var(--border)] bg-[var(--panel-bg)] p-3"
        onClick={(event) => event.stopPropagation()}
        onKeyDown={(event) => event.stopPropagation()}
      >
        <div className="flex items-start gap-2 text-sm text-[var(--text)]">
          <AlertTriangle
            className="mt-0.5 h-4 w-4 shrink-0 text-[var(--accent)]"
            aria-hidden
          />
          <p className="min-w-0 flex-1 leading-snug">
            {replacement
              ? t("modelHub.ocr.confirmReplace", {
                  modelName: model.title,
                  defaultValue:
                    "Replace {{modelName}} with a copy from the selected folder? The current model stays available until verification succeeds.",
                })
              : t("modelHub.ocr.confirmRemove", {
                  modelName: model.title,
                  defaultValue:
                    "Remove {{modelName}}? Files will be deleted from the app's OCR cache.",
                })}
          </p>
        </div>
        <div className="flex items-center justify-end gap-2">
          <Button
            variant="ghost"
            size="sm"
            disabled={isBusy}
            onClick={(event) => {
              event.preventDefault();
              event.stopPropagation();
              setConfirmingDeleteId(null);
              setConfirmingReplace(null);
            }}
          >
            {t("common.cancel", { defaultValue: "Cancel" })}
          </Button>
          <Button
            variant="danger"
            size="sm"
            disabled={isBusy}
            onClick={(event) => {
              event.preventDefault();
              event.stopPropagation();
              if (replacement) {
                setConfirmingReplace(null);
                void runPreparation(model, "import", replacement.source, true);
              } else void onDeleteNeural(model);
            }}
          >
            {isBusy ? (
              <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden />
            ) : replacement ? (
              t("modelHub.ocr.replace", { defaultValue: "Replace" })
            ) : (
              t("modelSelector.confirmDelete", { defaultValue: "Delete" })
            )}
          </Button>
        </div>
      </div>
    ) : null;

    const handleClick = () => {
      if (isConfirming) return;
      if (isBusy || dl) return;
      if (!model.installed) {
        void onDownloadNeuralHf(model);
        return;
      }
      if (!model.runnable) {
        void prepareOcrRuntime(model);
        return;
      }
      void onSelectNeural(model);
    };

    return (
      <HubModelCard
        key={model.id}
        title={model.title}
        providerId={resolveModelProviderId(
          `${model.vendor} ${model.title} ${model.id}`,
          model.backend === "tessdata_pack" ? "tesseract" : "generic",
        )}
        subline={model.vendor}
        titleBadges={titleBadges}
        headerBadges={headerBadges}
        headerBadgesMaxVisible={2}
        description={model.description}
        capabilityChips={capabilityChips}
        footerMetaItems={footerMetaItems}
        footerMetaLeadingActions={
          !dl && !isConfirming ? (
            <>
              <ActionIconButton
                title={t(
                  model.installed
                    ? "modelHub.ocr.actions.replaceFromDisk"
                    : "modelHub.ocr.actions.importFromDisk",
                  {
                    defaultValue: model.installed
                      ? "Replace from folder"
                      : "Import from folder",
                  },
                )}
                aria-label={t(
                  model.installed
                    ? "modelHub.ocr.actions.replaceFromDisk"
                    : "modelHub.ocr.actions.importFromDisk",
                  {
                    defaultValue: model.installed
                      ? "Replace from folder"
                      : "Import from folder",
                  },
                )}
                disabled={Boolean(busyId)}
                onClick={(event) => {
                  event.preventDefault();
                  event.stopPropagation();
                  void onImportNeural(model);
                }}
              >
                <FolderOpen aria-hidden />
              </ActionIconButton>
              {model.installed && model.runnable && !isActive && (
                <Button
                  variant="ghost"
                  size="sm"
                  disabled={Boolean(busyId)}
                  aria-label={t("modelHub.ocr.useModel", {
                    modelName: model.title,
                    defaultValue: "Use {{modelName}}",
                  })}
                  onClick={(event) => {
                    event.preventDefault();
                    event.stopPropagation();
                    void onSelectNeural(model);
                  }}
                >
                  {t("common.use", { defaultValue: "Use" })}
                </Button>
              )}
            </>
          ) : undefined
        }
        footerMetaLinks={[
          {
            label: t("modelHub.sourceLink", {
              defaultValue: "Open model source",
            }),
            url: model.upstream_url || model.hf_repo_url,
          },
        ]}
        footerMetaIcon={<Globe className="h-3.5 w-3.5" aria-hidden />}
        footerMetaMaxVisible={4}
        footerOverflowLabel={`${model.title} details`}
        active={isActive}
        trailing={trailing}
        downloadState={isConfirming ? undefined : downloadState}
        footerExtra={footerExtra}
        onClick={handleClick}
      />
    );
  };

  const isCatalogEmpty =
    catalog !== null &&
    !showSystemCard &&
    installedCatalogModels.length === 0 &&
    downloadableCatalogModels.length === 0;
  const showCatalogGroups =
    catalog !== null && filteredCatalogModels.length > 0;

  const renderModelGroup = (
    title: string,
    models: OcrModelDescriptor[],
    emptyMessage: string,
    showHeader: boolean,
  ) => (
    <div className="space-y-3">
      {showHeader ? (
        <div className="flex items-center gap-2 px-1">
          <h2 className="text-sm font-bold uppercase tracking-widest text-[var(--text)]">
            {title}
          </h2>
          <span className="rounded-full bg-[var(--accent-soft)] px-2.5 py-1 text-[11px] font-semibold text-[var(--accent)]">
            {models.length}
          </span>
        </div>
      ) : null}
      {models.length > 0 ? (
        <div className="flex flex-col gap-3">
          {models.map(renderNeuralCard)}
        </div>
      ) : showHeader ? (
        <div className="rounded-2xl border border-dashed border-[var(--border)] bg-[var(--panel-bg)] px-5 py-5 text-sm text-[var(--muted)]">
          {emptyMessage}
        </div>
      ) : null}
    </div>
  );

  return (
    <div className="space-y-4">
      {headerContent}

      {catalogError ? (
        <div
          role="alert"
          className="flex items-start gap-2 rounded-lg border border-[var(--border)] bg-[var(--panel-bg)] p-3 text-sm text-[var(--text)]"
        >
          <AlertTriangle
            className="mt-0.5 h-4 w-4 shrink-0 text-[var(--accent)]"
            aria-hidden
          />
          <p className="min-w-0 flex-1 leading-snug">{catalogError}</p>
          <ActionIconButton
            onClick={() =>
              operationError
                ? setOperationError(null)
                : setCatalogLoadError(null)
            }
            aria-label={t("common.dismiss", { defaultValue: "Dismiss" })}
            title={t("common.dismiss", { defaultValue: "Dismiss" })}
          >
            <X aria-hidden />
          </ActionIconButton>
        </div>
      ) : null}

      <div className="flex flex-col gap-3">
        {showSystemCard ? systemCard : null}
        {showCatalogGroups ? (
          <>
            {renderModelGroup(
              t("modelHub.ocr.sections.downloaded", {
                defaultValue: "Downloaded Models",
              }),
              installedCatalogModels,
              t("modelHub.ocr.sections.downloadedEmpty", {
                defaultValue:
                  "No downloaded OCR models match the current filters.",
              }),
              false,
            )}
            <div className="border-t border-[var(--border)] pt-4">
              {renderModelGroup(
                t("modelHub.ocr.sections.available", {
                  defaultValue: "Available to Download",
                }),
                downloadableCatalogModels,
                t("modelHub.ocr.sections.availableEmpty", {
                  defaultValue:
                    "Every matching OCR model is already downloaded.",
                }),
                true,
              )}
            </div>
          </>
        ) : null}
        {isCatalogEmpty ? (
          <div className="rounded-2xl border border-dashed border-[var(--border)] bg-[var(--panel-bg)] px-5 py-5 text-sm text-[var(--muted)]">
            {t("modelHub.ocr.empty", {
              defaultValue: "No OCR engines match the current filters.",
            })}
          </div>
        ) : null}
      </div>
      <LicenseAcknowledgementDialog
        open={Boolean(licenseGateDownloadModel)}
        modelName={licenseGateDownloadModel?.title ?? ""}
        acknowledgementId={
          licenseGateDownloadModel
            ? `ocr.${licenseGateDownloadModel.id}`
            : "ocr.unknown"
        }
        gate={
          licenseGateDownloadModel
            ? ocrLicenseGate(licenseGateDownloadModel)
            : null
        }
        busy={Boolean(busyId)}
        onOpenTerms={async () => {
          if (!licenseGateDownloadModel) return;
          const gate = ocrLicenseGate(licenseGateDownloadModel);
          if (!gate) return;
          await openUrl(gate.termsUrl);
        }}
        onCancel={closeLicenseGateDownload}
        onConfirm={confirmLicenseGateDownload}
      />
    </div>
  );
};

export default OcrEnginesSection;
