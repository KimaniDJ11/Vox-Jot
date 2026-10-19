export type ListenInventoryKey = "platform" | "voices" | "profiles" | "presets";

export type ListenInventoryErrors = Partial<Record<ListenInventoryKey, string>>;

const INVENTORY_ORDER: readonly ListenInventoryKey[] = [
  "platform",
  "voices",
  "profiles",
  "presets",
];

/** A successful inventory replaces only its own error. */
export function applyListenInventoryError(
  current: ListenInventoryErrors,
  key: ListenInventoryKey,
  message: string | null,
): ListenInventoryErrors {
  if (message) {
    if (current[key] === message) return current;
    return { ...current, [key]: message };
  }
  if (current[key] == null) return current;
  const next = { ...current };
  delete next[key];
  return next;
}

export function firstListenInventoryError(
  errors: ListenInventoryErrors,
): string | null {
  for (const key of INVENTORY_ORDER) {
    const message = errors[key];
    if (message) return message;
  }
  return null;
}
