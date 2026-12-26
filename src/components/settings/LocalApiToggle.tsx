import { copyTextOutput } from "../../lib/textOutput";
import { toast } from "sonner";
// Settings UI for the loopback HTTP API.
//
// What the user sees:
//   - A toggle "Enable local API". Off by default.
//   - When on, an inline pill shows the URL (`http://127.0.0.1:8978`)
//     plus a Copy button and a small "running" dot.
//   - A port input that triggers a server restart when the user blurs
//     the field.
//   - A short explainer about what this unlocks (CLI, scripts).
//
// Behind the scenes: each control calls a Tauri command that writes the
// preference and asks `HttpApiManager` to start/stop the server. We
// also subscribe to the `http-api-status` event so the indicator
// reflects the real bind state, not just the persisted toggle.

import React, { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@/lib/tauriEvents";
import { useTranslation } from "react-i18next";
import {
  Activity,
  AlertCircle,
  CheckCircle2,
  Copy,
  Loader2,
  RotateCcw,
  ShieldCheck,
} from "lucide-react";
import { commands } from "@/bindings";
import { Button } from "@/components/ui/Button";
import { Input } from "@/components/ui/Input";
import { ToggleSwitch } from "@/components/ui/ToggleSwitch";
import { confirmDestructiveAction } from "@/lib/confirmDestructiveAction";

const LOCAL_API_SECURITY_ACK_KEY = "vox-jot:local-api-security-acknowledged";

type StatusEvent = {
  running: boolean;
  port: number | null;
  error: string | null;
};

export const LocalApiToggle: React.FC<{ grouped?: boolean }> = ({
  grouped = true,
}) => {
  const { t } = useTranslation();
  const [enabled, setEnabled] = useState(false);
  const [port, setPort] = useState(8978);
  const [token, setToken] = useState("");
  const [running, setRunning] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [testStatus, setTestStatus] = useState<string | null>(null);
  const [isTestingConnection, setIsTestingConnection] = useState(false);
  const activeCheckIdRef = useRef(0);

  // Initial state from disk so refreshing the page shows the saved
  // toggle position immediately.
  useEffect(() => {
    void (async () => {
      const r = await commands.getHttpApiStatus();
      if (r.status === "ok") {
        setEnabled(r.data.enabled);
        setPort(r.data.port);
        setToken(r.data.token);
        setRunning(r.data.enabled); // optimistic; live event will correct
      }
    })();
  }, []);

  // Live status: backend emits this on bind success/failure and on stop.
  useEffect(() => {
    const promise = listen<StatusEvent>("http-api-status", (event) => {
      setRunning(event.payload.running);
      setError(event.payload.error);
    });
    return () => {
      void promise.then((fn) => fn());
    };
  }, []);

  const onToggle = useCallback(
    async (next: boolean) => {
      if (next) {
        let acknowledged = false;
        try {
          acknowledged =
            window.localStorage.getItem(LOCAL_API_SECURITY_ACK_KEY) === "1";
        } catch {
          acknowledged = false;
        }

        if (!acknowledged) {
          const confirmed = await confirmDestructiveAction(
            t("settings.diagnostics.localApi.enableConfirm", {
              defaultValue:
                "Enable the local HTTP API? Local tools on this Mac can control Vox Jot with the displayed token. Keep the token private.",
            }),
            { okLabel: t("common.enable", { defaultValue: "Enable" }) },
          );
          if (!confirmed) return;

          try {
            window.localStorage.setItem(LOCAL_API_SECURITY_ACK_KEY, "1");
          } catch {
            /* localStorage may be unavailable; the confirm still protected this enable. */
          }
        }
      }

      activeCheckIdRef.current += 1;
      setBusy(true);
      setError(null);
      setTestStatus(null);
      setEnabled(next);
      try {
        const r = await commands.setHttpApiEnabled(next);
        if (r.status === "error") {
          setError(r.error);
          setEnabled(!next);
        }
      } finally {
        setBusy(false);
      }
    },
    [t],
  );

  const onPortBlur = useCallback(async () => {
    if (port < 1024 || port > 65535) {
      setError(
        t("settings.diagnostics.localApi.portRangeError", {
          defaultValue: "Port must be between 1024 and 65535.",
        }),
      );
      return;
    }
    const r = await commands.setHttpApiPort(port);
    if (r.status === "error") setError(r.error);
  }, [port, t]);

  const url = `http://127.0.0.1:${port}`;
  const mcpUrl = `${url}/mcp`;
  const authHeader = `X-Vox-Jot-Api-Token: ${token}`;
  const displayedAuthHeader = token
    ? authHeader.replace(token, "<token>")
    : "X-Vox-Jot-Api-Token: <token>";
  const mcpConfig = JSON.stringify(
    {
      mcpServers: {
        "vox-jot": {
          url: mcpUrl,
          headers: {
            "x-vox-jot-api-token": "<token>",
          },
        },
      },
    },
    null,
    2,
  );

  const copyText = useCallback(
    async (text: string) => {
      try {
        await copyTextOutput(text);
      } catch {
        toast.error(
          t("common.copyFailed", {
            defaultValue: "Could not copy the text. Please try again.",
          }),
        );
      }
    },
    [t],
  );

  const copyUrl = useCallback(() => copyText(url), [copyText, url]);

  const testConnection = useCallback(async () => {
    const checkId = ++activeCheckIdRef.current;
    setIsTestingConnection(true);
    setTestStatus(null);
    try {
      const res = await commands.checkLocalApiHealth();
      if (activeCheckIdRef.current !== checkId) return;

      if (res.status === "ok") {
        if (res.data.ok) {
          setTestStatus(
            t("settings.diagnostics.localApi.connectedStatus", {
              defaultValue: "Connected ({{latency}}ms) — v{{version}}",
              latency: res.data.latency_ms,
              version: res.data.version,
            }),
          );
        } else {
          setTestStatus(
            t("settings.diagnostics.localApi.failedStatus", {
              defaultValue: "Failed: {{error}}",
              error: res.data.status,
            }),
          );
        }
      } else {
        setTestStatus(
          t("settings.diagnostics.localApi.failedStatus", {
            defaultValue: "Failed: {{error}}",
            error: res.error,
          }),
        );
      }
    } catch (err) {
      if (activeCheckIdRef.current !== checkId) return;
      setTestStatus(
        t("settings.diagnostics.localApi.failedStatus", {
          defaultValue: "Failed: {{error}}",
          error: err instanceof Error ? err.message : "Unreachable",
        }),
      );
    } finally {
      if (activeCheckIdRef.current === checkId) {
        setIsTestingConnection(false);
      }
    }
  }, [t]);

  const copyToken = useCallback(async () => {
    const tokenResult = await commands.revealHttpApiToken();
    if (tokenResult.status === "error") {
      setError(tokenResult.error);
      return;
    }
    await copyText(tokenResult.data);
  }, [copyText]);

  const copyMcpConfig = useCallback(
    () => copyText(mcpConfig),
    [copyText, mcpConfig],
  );

  const rotateToken = useCallback(async () => {
    setBusy(true);
    setError(null);
    try {
      const result = await commands.rotateHttpApiToken();
      if (result.status === "ok") {
        setToken(result.data.token);
      } else {
        setError(result.error);
      }
    } finally {
      setBusy(false);
    }
  }, []);

  return (
    <div className="space-y-2">
      <ToggleSwitch
        checked={enabled}
        onChange={(v) => void onToggle(v)}
        isUpdating={busy}
        label={t("settings.diagnostics.localApi.label", {
          defaultValue: "Enable local API",
        })}
        description={t("settings.diagnostics.localApi.description", {
          defaultValue:
            "Lets the vox-jot CLI and other local tools drive Vox Jot over HTTP. Loopback only — on this Mac only.",
        })}
        descriptionMode="inline"
        grouped={grouped}
      />

      {enabled && (
        <div className="space-y-3 rounded-xl border border-[var(--border)] bg-[var(--input)] p-3 text-xs">
          <div className="flex flex-wrap items-center gap-2">
            <span
              className={
                "inline-block size-2 shrink-0 rounded-full " +
                (running
                  ? "bg-[var(--accent)]"
                  : error
                    ? "bg-[var(--danger)]"
                    : "bg-[var(--muted)]")
              }
              aria-hidden="true"
            />
            <span className="font-mono-token text-[var(--text)]">{url}</span>
            <div className="ml-auto flex items-center gap-1.5">
              <Button
                variant="secondary"
                size="sm"
                onClick={() => void testConnection()}
                disabled={isTestingConnection || !running}
                className="gap-1"
              >
                {isTestingConnection ? (
                  <Loader2 size={12} className="animate-spin" />
                ) : (
                  <Activity size={12} />
                )}
                {t("settings.diagnostics.localApi.test", {
                  defaultValue: "Test",
                })}
              </Button>
              <Button
                variant="secondary"
                size="sm"
                onClick={() => void copyUrl()}
              >
                <Copy size={12} className="mr-1" />
                {t("settings.diagnostics.localApi.copyUrl", {
                  defaultValue: "Copy URL",
                })}
              </Button>
            </div>
          </div>

          {testStatus && (
            <div
              className={`flex items-center gap-1.5 font-mono-token text-[11px] ${
                testStatus.startsWith("Failed")
                  ? "text-[var(--danger)]"
                  : "text-[var(--accent)]"
              }`}
            >
              {testStatus.startsWith("Failed") ? (
                <AlertCircle size={12} className="shrink-0" />
              ) : (
                <CheckCircle2 size={12} className="shrink-0" />
              )}
              <span>{testStatus}</span>
            </div>
          )}

          <div className="flex flex-wrap items-center gap-2 border-t border-[var(--border)] pt-2">
            <span className="text-[var(--muted)]">
              {t("settings.diagnostics.localApi.token", {
                defaultValue: "Token",
              })}
            </span>
            <span className="max-w-[16rem] truncate font-mono-token text-[var(--text)]">
              {token}
            </span>
            <div className="ml-auto flex items-center gap-1.5">
              <Button
                variant="secondary"
                size="sm"
                onClick={() => void copyToken()}
              >
                <Copy size={12} className="mr-1" />
                {t("settings.diagnostics.localApi.copyToken")}
              </Button>
              <Button
                variant="secondary"
                size="sm"
                onClick={() => void rotateToken()}
                disabled={busy}
              >
                <RotateCcw size={12} className="mr-1" />
                {t("settings.diagnostics.localApi.rotateToken")}
              </Button>
            </div>
          </div>

          <div className="font-mono-token text-[11px] text-[var(--muted)]">
            {displayedAuthHeader}
          </div>

          {/* Short route cheat-sheet */}
          <div className="space-y-1.5 rounded-lg border border-[var(--border)] bg-[var(--panel-bg)] p-2.5">
            <div className="flex items-center gap-1.5 text-[11px] font-medium text-[var(--text)]">
              <ShieldCheck size={12} className="text-[var(--accent)]" />
              <span>
                {t("settings.diagnostics.localApi.macOnlyNotice", {
                  defaultValue: "On this Mac only: 127.0.0.1 Loopback API",
                })}
              </span>
            </div>
            <div className="grid grid-cols-1 gap-1 font-mono-token text-[11px] text-[var(--muted)] sm:grid-cols-2">
              {[
                { method: "GET", path: "/v1/health" },
                { method: "POST", path: "/v1/transcribe" },
                { method: "GET", path: "/v1/history" },
                { method: "POST", path: "/v1/dictation/start|stop" },
                { method: "POST", path: "/mcp" },
                { method: "POST", path: "/v1/audio/enhance" },
              ].map((route) => (
                <div key={route.path}>
                  <span className="font-semibold text-[var(--accent)]">
                    {route.method}
                  </span>{" "}
                  <span>{route.path}</span>
                </div>
              ))}
            </div>
          </div>

          <div className="space-y-2 rounded-lg border border-[var(--border)] bg-[var(--panel-bg)] p-3">
            <div className="flex items-center gap-2">
              <span className="text-[var(--muted)]">
                {t("settings.diagnostics.localApi.mcpEndpoint", {
                  defaultValue: "MCP",
                })}
              </span>
              <span className="min-w-0 truncate font-mono-token text-[var(--text)]">
                {mcpUrl}
              </span>
              <Button
                variant="secondary"
                size="sm"
                onClick={() => void copyMcpConfig()}
                className="ml-auto"
              >
                <Copy size={12} className="mr-1" />
                {t("settings.diagnostics.localApi.copyMcpConfig", {
                  defaultValue: "Copy MCP config",
                })}
              </Button>
            </div>
            <pre className="max-h-40 overflow-auto whitespace-pre-wrap rounded-md border border-[var(--border)] bg-[var(--input)] p-2 font-mono-token text-[11px] leading-5 text-[var(--muted)]">
              {mcpConfig}
            </pre>
          </div>

          <div className="flex items-center gap-2">
            <label
              className="text-[var(--muted)]"
              htmlFor="local-api-port-input"
            >
              {t("settings.diagnostics.localApi.port", {
                defaultValue: "Port",
              })}
            </label>
            <Input
              id="local-api-port-input"
              type="number"
              value={port}
              onChange={(e) => setPort(Number(e.target.value) || 0)}
              onBlur={onPortBlur}
              className="w-24"
              min={1024}
              max={65535}
            />
            <span className="text-[var(--muted)]">
              {t("settings.diagnostics.localApi.portHint", {
                defaultValue: "Restart applies on blur.",
              })}
            </span>
          </div>

          {error && (
            <div className="text-[var(--danger)]">
              {t("settings.diagnostics.localApi.errorPrefix", {
                defaultValue: "API error:",
              })}{" "}
              {error}
            </div>
          )}

          <div className="text-[var(--muted)]">
            {t("settings.diagnostics.localApi.cliHint", {
              defaultValue:
                "Try it: VOX_JOT_API_TOKEN=<token> vox-jot transcribe path/to/file.wav --format srt",
            })}
          </div>
        </div>
      )}
    </div>
  );
};
