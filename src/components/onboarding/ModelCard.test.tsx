import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { describe, expect, it, vi } from "vitest";
import type { ModelInfo, ModelReadinessState } from "@/bindings";

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (
      _key: string,
      options?: { defaultValue?: string; modelName?: string },
    ) =>
      options?.defaultValue?.replace(
        "{{modelName}}",
        options.modelName ?? "",
      ) ?? "",
  }),
}));

import ModelCard from "./ModelCard";

const createModel = (overrides: Partial<ModelInfo> = {}): ModelInfo =>
  ({
    id: "small",
    name: "Small",
    description: "Small speech model",
    filename: "ggml-small.bin",
    url: "https://example.com/ggml-small.bin",
    sha256: null,
    size_mb: 466,
    is_downloaded: false,
    is_downloading: false,
    is_directory: false,
    engine_type: "Whisper",
    accuracy_score: 0.8,
    speed_score: 0.8,
    supports_translation: false,
    is_recommended: false,
    supported_languages: ["en"],
    is_custom: false,
    ...overrides,
  }) as ModelInfo;

async function render(node: React.ReactNode) {
  const container = document.createElement("div");
  document.body.appendChild(container);
  let root: Root | null = null;

  await act(async () => {
    root = createRoot(container);
    root.render(node);
  });

  return {
    container,
    async rerender(node: React.ReactNode) {
      await act(async () => {
        root?.render(node);
      });
    },
    async cleanup() {
      await act(async () => {
        root?.unmount();
      });
      container.remove();
    },
  };
}

describe("ModelCard", () => {
  it("retains keyboard focus and prevents repeat selection while the model prepares", async () => {
    const onSelect = vi.fn();
    const model = createModel({ is_downloaded: true });
    const view = await render(
      <ModelCard model={model} status="active" onSelect={onSelect} />,
    );
    const button = view.container.querySelector(
      'button[aria-label="Select Small"]',
    ) as HTMLButtonElement;
    button.focus();
    await view.rerender(
      <ModelCard model={model} status="switching" onSelect={onSelect} />,
    );
    expect(document.activeElement).toBe(button);
    expect(button.getAttribute("aria-disabled")).toBe("true");
    await act(async () => {
      button.click();
    });
    expect(onSelect).not.toHaveBeenCalled();
    await view.rerender(
      <ModelCard model={model} status="active" onSelect={onSelect} />,
    );
    expect(document.activeElement).toBe(button);
    await act(async () => {
      button.click();
    });
    expect(onSelect).toHaveBeenCalledOnce();
    await view.cleanup();
  });
  it.each([
    ["missing", "Needs download"],
    ["installed", "Downloaded"],
    ["preparing", "Preparing"],
    ["ready", "Ready"],
    ["blocked", "Blocked"],
    ["failed", "Error"],
  ] as [ModelReadinessState, string][])(
    "shows native %s independently of the selected setting",
    async (state, label) => {
      const onSelect = vi.fn();
      const view = await render(
        <ModelCard
          model={createModel({ is_downloaded: true })}
          status="active"
          readiness={{
            readiness_status: state,
            readiness_issues: [],
            active: false,
          }}
          onSelect={onSelect}
        />,
      );
      expect(view.container.textContent).toContain(label);
      expect(view.container.textContent).toContain("Selected");
      expect(view.container.textContent).not.toContain("Active");
      // Selecting/retrying remains available for installed or failed models.
      const card = view.container.firstElementChild as HTMLElement;
      await act(async () => {
        card.click();
      });
      expect(onSelect).toHaveBeenCalledWith("small");
      await view.cleanup();
    },
  );

  it("shows resident activity even after another model was selected", async () => {
    const view = await render(
      <ModelCard
        model={createModel({ is_downloaded: true })}
        status="available"
        readiness={{
          readiness_status: "ready",
          readiness_issues: [],
          active: true,
        }}
        onSelect={vi.fn()}
      />,
    );
    expect(view.container.textContent).toContain("Ready");
    expect(view.container.textContent).toContain("Active");
    await view.cleanup();
  });

  it("keeps preparation failure readable inline and the retry keyboard accessible", async () => {
    const onSelect = vi.fn();
    const view = await render(
      <ModelCard
        model={createModel({ is_downloaded: true })}
        status="active"
        readiness={{
          readiness_status: "failed",
          readiness_issues: ["Owned worker ended. Select the model to retry."],
          active: false,
        }}
        onSelect={onSelect}
      />,
    );
    const alert = view.container.querySelector('[role="alert"]');
    expect(alert?.textContent).toContain("Owned worker ended");
    expect(alert?.className).toContain("text-[var(--text)]");
    const select = view.container.querySelector(
      'button[aria-label="Select Small"]',
    ) as HTMLButtonElement;
    select.focus();
    expect(document.activeElement).toBe(select);
    await act(async () => {
      select.click();
    });
    expect(onSelect).toHaveBeenCalledWith("small");
    await view.cleanup();
  });

  it("does not invent activity when onboarding has no native readiness", async () => {
    const view = await render(
      <ModelCard
        model={createModel({ is_downloaded: true })}
        status="active"
        onSelect={vi.fn()}
      />,
    );
    expect(view.container.textContent).toContain("Selected");
    expect(view.container.textContent).not.toContain("Active");
    await view.cleanup();
  });

  it("uses the explicit icon as the only download trigger", async () => {
    const onDownload = vi.fn();
    const onSelect = vi.fn();
    const view = await render(
      <ModelCard
        model={createModel()}
        status="downloadable"
        onDownload={onDownload}
        onSelect={onSelect}
      />,
    );

    const card = view.container.firstElementChild as HTMLElement | null;
    expect(card).not.toBeNull();
    expect(card?.getAttribute("role")).toBeNull();

    await act(async () => {
      card?.click();
    });
    expect(onDownload).not.toHaveBeenCalled();
    expect(onSelect).not.toHaveBeenCalled();

    const downloadButton = view.container.querySelector(
      'button[aria-label="Download Small"]',
    ) as HTMLButtonElement | null;
    expect(downloadButton).not.toBeNull();

    await act(async () => {
      downloadButton?.click();
    });
    expect(onDownload).toHaveBeenCalledTimes(1);
    expect(onDownload).toHaveBeenCalledWith("small");
    expect(onSelect).not.toHaveBeenCalled();

    await view.cleanup();
  });
});
