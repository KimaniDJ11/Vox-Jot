import { commands, type ModelPlatformOverview } from "@/bindings";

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

export async function setTtsPlatformSelection(
  providerId: string,
  modelId?: string | null,
): Promise<void> {
  const result = await commands.setTtsPlatformSelection(
    providerId,
    modelId ?? null,
  );
  if (result.status === "error") throw new Error(result.error);
}
