import {
  commands,
  type DomainCatalog,
  type ModelDomain,
  type ModelPlatformOverview,
  type CatalogModelDescriptor,
  type TtsVoiceSnapshot,
} from "@/bindings";

/** A native execution lease and permission to prepare one are separate facts.
 * Installed, retryable models remain usable through their managed prepare path.
 */
export function canPrepareTtsModel(model: CatalogModelDescriptor): boolean {
  if (model.domain !== "tts") return false;
  if (
    model.readiness_status === "blocked" ||
    model.readiness_status === "missing"
  ) {
    return false;
  }
  return (
    (!model.downloadable || model.installed) &&
    (model.runnable ||
      (model.installed &&
        model.capabilities.loadable &&
        (model.readiness_status === "installed" ||
          model.readiness_status === "preparing" ||
          model.readiness_status === "failed")))
  );
}

// Rust/Specta owns the catalog contract, including option/default nullability.
export type {
  CapabilityFlags,
  CatalogModelDescriptor,
  CatalogSourceKind,
  DomainCatalog,
  ModelDomain,
  ModelPlatformOverview,
  ModelPlatformSelectionState,
  ProviderDescriptor,
  RuntimeRequirement,
  TtsAdvancedControlDescriptor,
  TtsAdvancedControlKind,
  TtsAdvancedControlOption,
  TtsControlGroup,
  TtsControlDefaultValue,
  TtsDeliverySupport,
  TtsExpressivenessMode,
} from "@/bindings";

export async function getModelPlatformOverview(): Promise<ModelPlatformOverview> {
  const result = await commands.getModelPlatformOverview();
  if (result.status === "error") throw new Error(result.error);
  return result.data;
}

export async function getModelCatalog(
  domain: ModelDomain,
): Promise<DomainCatalog> {
  const result = await commands.getModelCatalog(domain);
  if (result.status === "error") throw new Error(result.error);
  return result.data;
}

export async function setTtsPlatformSelection(
  providerId: string,
  modelId?: string | null,
): Promise<TtsVoiceSnapshot> {
  const result = await commands.setTtsPlatformSelection(
    providerId,
    modelId ?? null,
  );
  if (result.status === "error") throw new Error(result.error);
  return result.data;
}
