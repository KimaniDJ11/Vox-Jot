import { isTauri } from "@tauri-apps/api/core";
import { commands } from "../bindings";

/** Native copies participate in the same ownership as paste/restore. */
export async function copyTextOutput(text: string): Promise<void> {
  if (!isTauri()) {
    await navigator.clipboard.writeText(text);
    return;
  }
  const result = await commands.copyTextOutput(text);
  if (result.status === "error") throw new Error(result.error);
  if (result.data.outcome !== "copied" || !result.data.copied) {
    throw new Error(result.data.message ?? "The text could not be copied.");
  }
}
