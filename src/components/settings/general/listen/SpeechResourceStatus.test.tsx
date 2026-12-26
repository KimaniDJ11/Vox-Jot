import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { SpeechResourceStatus } from "./SpeechResourceStatus";

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (_: string, options: { defaultValue: string }) => options.defaultValue,
  }),
}));

it("keeps independent errors visible and exposes focused targeted retry", () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const catalog = vi.fn(async () => {}),
    profiles = vi.fn(async () => {});
  const issues = [
    {
      key: "catalog",
      label: "Speech models",
      error: "Catalog failed",
      retry: catalog,
    },
    {
      key: "profiles",
      label: "Voice profiles",
      error: "Profile load failed",
      retry: profiles,
    },
  ];
  const container = document.createElement("div");
  document.body.append(container);
  const root = createRoot(container);
  try {
    act(() => root.render(<SpeechResourceStatus issues={issues} />));
    expect(container.querySelector('[role="status"]')?.textContent).toContain(
      "Catalog failed",
    );
    const retry = [...container.querySelectorAll("button")].find(
      (button) => button.textContent === "Try again — Voice profiles",
    )!;
    retry.focus();
    expect(document.activeElement).toBe(retry);
    act(() => retry.click());
    expect(profiles).toHaveBeenCalledTimes(1);
    expect(catalog).not.toHaveBeenCalled();
    act(() =>
      root.render(
        <SpeechResourceStatus
          issues={[{ ...issues[0], error: null }, issues[1]]}
        />,
      ),
    );
    expect(container.textContent).not.toContain("Catalog failed");
    expect(container.querySelector('[role="status"]')?.textContent).toContain(
      "Profile load failed",
    );
    act(() =>
      root.render(
        <SpeechResourceStatus issues={[{ ...issues[1], error: "   " }]} />,
      ),
    );
    expect(container.textContent).toContain(
      "Could not load this resource. Try again.",
    );
    expect(container.querySelector("button")?.textContent).toBe(
      "Try again — Voice profiles",
    );
  } finally {
    act(() => root.unmount());
    container.remove();
    vi.unstubAllGlobals();
  }
});
