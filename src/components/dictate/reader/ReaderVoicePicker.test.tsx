import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { deferred } from "@/test/audioPlaybackFixture";
import {
  readerDocumentFixture,
  readerSessionBridgeFixture,
} from "@/test/readerDocumentFixture";
import type { CreateVoiceHubVoiceRow } from "@/components/settings/general/listen/createVoiceVoiceHub";
import { ReaderDocumentSession } from "./ReaderDocumentSession";
import { ReaderVoicePicker } from "./ReaderVoicePicker";

vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (_key: string, options: { defaultValue: string }) =>
      options.defaultValue,
  }),
}));
const voice: CreateVoiceHubVoiceRow = {
  id: "voice",
  providerId: "system",
  modelId: "default",
  modelLabel: "System",
  voiceId: "voice",
  voiceLabel: "Fixture voice",
  locale: "en-US",
  language: "English",
  accent: null,
  countryFlag: null,
  gender: null,
  description: "Voice fixture",
  avatarGradient: "var(--accent)",
  capabilities: { supportsExpressions: false, supportsPrompts: false },
  searchText: "fixture",
};
let root: Root;
let element: HTMLDivElement;
let session: ReaderDocumentSession;
let document: ReturnType<typeof readerDocumentFixture>;
let mounted: boolean;
const create = vi.fn<() => Promise<string>>();
const select = vi.fn();
const render = async (scoped = true) =>
  act(async () =>
    root.render(
      <ReaderVoicePicker
        key={session.getSnapshot().revision}
        scope={scoped ? session.scope(document) : undefined}
        value={null}
        presets={[]}
        presetVoices={[voice]}
        onSelectPreset={select}
        onSelectDefault={() => {}}
        onCreatePresetFromVoice={create}
      />,
    ),
  );
const choose = async () => {
  await act(async () => element.querySelector("button")!.click());
  await act(async () =>
    window.document
      .querySelector<HTMLButtonElement>('[role="option"]:last-child')!
      .click(),
  );
};
beforeEach(() => {
  (
    globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }
  ).IS_REACT_ACT_ENVIRONMENT = true;
  element = window.document.createElement("div");
  window.document.body.append(element);
  root = createRoot(element);
  mounted = true;
  session = new ReaderDocumentSession(readerSessionBridgeFixture());
  document = readerDocumentFixture();
  session.acceptOpen(session.beginOpen(document.path), document);
  create.mockReset();
  select.mockReset();
  create.mockResolvedValue("preset");
});
afterEach(async () => {
  if (mounted) await act(async () => root.unmount());
  element.remove();
});

it("preserves the normal selection path for Reader and the unscoped Story caller", async () => {
  await render();
  await choose();
  expect(select).toHaveBeenCalledWith("preset");
  select.mockClear();
  await render(false);
  await choose();
  expect(select).toHaveBeenCalledWith("preset");
});

it.each(["success", "failed"])(
  "ignores a pending voice creation %s after reopening the same stored book",
  async (outcome) => {
    const pending = deferred<string>();
    create.mockReturnValueOnce(pending.promise);
    await render();
    await choose();
    session.acceptOpen(session.beginOpen(document.path), document);
    await render();
    await act(async () =>
      outcome === "success"
        ? pending.resolve("obsolete")
        : pending.reject(new Error("Old failure")),
    );
    expect(select).not.toHaveBeenCalled();
    await choose();
    expect(select).toHaveBeenCalledWith("preset");
  },
);

it("ignores a completed voice creation after its menu unmounts", async () => {
  const pending = deferred<string>();
  create.mockReturnValueOnce(pending.promise);
  await render(false);
  await choose();
  await act(async () => root.unmount());
  mounted = false;
  await act(async () => pending.resolve("obsolete"));
  expect(select).not.toHaveBeenCalled();
});

it.each(["success", "failed"])(
  "closing a pending catalog choice retires its %s and lets a newer choice complete",
  async (outcome) => {
    const pending = deferred<string>();
    create.mockReturnValueOnce(pending.promise);
    await render(false);
    await choose();
    await act(async () =>
      window.document.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
      ),
    );
    await choose();
    expect(select).toHaveBeenCalledTimes(1);
    expect(select).toHaveBeenCalledWith("preset");
    await act(async () =>
      outcome === "success"
        ? pending.resolve("obsolete")
        : pending.reject(new Error("Old materialization failed")),
    );
    expect(select).toHaveBeenCalledTimes(1);
    expect(window.document.querySelector('[role="alert"]')).toBeNull();
  },
);

it("shows a failed materialization inline and retries through the normal picker", async () => {
  create.mockRejectedValueOnce(new Error("native transaction failed"));
  await render(false);
  await choose();
  expect(select).not.toHaveBeenCalled();
  expect(
    window.document.querySelector('[role="alert"]')?.textContent,
  ).toContain("Could not save that voice");
  await act(async () =>
    window.document
      .querySelector<HTMLButtonElement>('[role="option"]:last-child')!
      .click(),
  );
  expect(select).toHaveBeenCalledTimes(1);
  expect(select).toHaveBeenCalledWith("preset");
});
