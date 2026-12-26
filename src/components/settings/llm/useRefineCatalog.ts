import { useCallback, useEffect, useRef, useState } from "react";
import {
  commands,
  type RefineModelCatalog,
  type RefineReadinessSnapshot,
} from "@/bindings";

type StatusResult = {
  generation: number;
  data: RefineReadinessSnapshot | null;
};
const message = (error: unknown) =>
  error instanceof Error ? error.message : String(error);

function clearStatus(catalog: RefineModelCatalog): RefineModelCatalog {
  return {
    ...catalog,
    models: catalog.models.map((model) =>
      model.can_prepare
        ? { ...model, readiness_status: null, readiness_issues: [] }
        : model,
    ),
  };
}

function mergeStatus(
  catalog: RefineModelCatalog,
  snapshot: RefineReadinessSnapshot,
): RefineModelCatalog {
  return {
    ...catalog,
    models: catalog.models.map((model) => {
      const status = snapshot.models[model.id];
      return {
        ...model,
        selected:
          status?.selected ??
          (model.runtime_provider_id === snapshot.selected_provider_id &&
            model.runtime_model_id === snapshot.selected_model_id),
        ...(model.can_prepare && status
          ? {
              readiness_status: status.readiness.state,
              readiness_issues: status.readiness.issues,
            }
          : {}),
      };
    }),
  };
}

/** Metadata discovery and cached runtime observation have separate requests and
 * errors. Worker events never repeat filesystem, HF or provider discovery. */
export function useRefineCatalog() {
  const [catalog, setCatalog] = useState<RefineModelCatalog | null>(null);
  const [isLoading, setIsLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [readinessError, setReadinessError] = useState<string | null>(null);
  const current = useRef<RefineModelCatalog | null>(null);
  const catalogRequest = useRef(0);
  const statusRequest = useRef(0);
  const catalogLoading = useRef(false);
  const pendingStatus = useRef(false);
  const latestStatus = useRef<StatusResult | null>(null);
  const publish = useCallback((next: RefineModelCatalog | null) => {
    current.current = next;
    setCatalog(next);
  }, []);

  const refreshReadiness = useCallback(async () => {
    const request = ++statusRequest.current;
    if (catalogLoading.current || !current.current)
      pendingStatus.current = true;
    if (!current.current) return;
    const queries = current.current.models
      .filter((model) => model.can_prepare)
      .map((model) => ({
        id: model.id,
        provider_id: model.runtime_provider_id,
        model_id: model.runtime_model_id,
        listed: model.installed,
      }));
    try {
      const result = await commands.getRefineModelReadiness(queries);
      if (request !== statusRequest.current) return;
      if (result.status === "error") throw new Error(result.error);
      if (queries.some(({ id }) => !result.data.models[id])) {
        throw new Error(
          "The native model status snapshot is incomplete. Retry model status.",
        );
      }
      latestStatus.current = { generation: request, data: result.data };
      setReadinessError(null);
      if (current.current) publish(mergeStatus(current.current, result.data));
    } catch (error) {
      if (request !== statusRequest.current) return;
      latestStatus.current = { generation: request, data: null };
      setReadinessError(message(error));
      if (current.current) publish(clearStatus(current.current));
    }
  }, [publish]);

  const loadCatalog = useCallback(
    async (options?: { silent?: boolean }) => {
      const request = ++catalogRequest.current;
      const statusAtStart = ++statusRequest.current;
      catalogLoading.current = true;
      pendingStatus.current = false;
      if (!options?.silent) setIsLoading(true);
      setError(null);
      try {
        const result = await commands.getRefineModelCatalog();
        if (request !== catalogRequest.current) return;
        if (result.status === "error") throw new Error(result.error);
        const status = latestStatus.current;
        if (status && status.generation > statusAtStart) {
          publish(
            status.data
              ? mergeStatus(result.data, status.data)
              : clearStatus(result.data),
          );
        } else if (statusRequest.current > statusAtStart) {
          publish(clearStatus(result.data));
        } else {
          publish(
            latestStatus.current && !latestStatus.current.data
              ? clearStatus(result.data)
              : result.data,
          );
        }
      } catch (error) {
        if (request !== catalogRequest.current) return;
        setError(message(error));
        if (
          !latestStatus.current?.data ||
          latestStatus.current.generation <= statusAtStart
        ) {
          if (current.current) publish(clearStatus(current.current));
        }
      } finally {
        if (request === catalogRequest.current) {
          catalogLoading.current = false;
          setIsLoading(false);
          if (pendingStatus.current && current.current) {
            pendingStatus.current = false;
            void refreshReadiness();
          }
        }
      }
    },
    [publish, refreshReadiness],
  );

  useEffect(
    () => () => {
      catalogRequest.current += 1;
      statusRequest.current += 1;
    },
    [],
  );

  return {
    catalog,
    isLoading,
    error,
    readinessError,
    loadCatalog,
    refreshReadiness,
  };
}
