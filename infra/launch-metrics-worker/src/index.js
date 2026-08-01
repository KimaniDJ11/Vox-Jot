const ALLOWED_ORIGINS = new Set([
  "https://www.iriedinamik.org",
  "https://iriedinamik.org",
]);

const ALLOWED_EVENTS = new Set([
  "page_view",
  "download_click",
  "support_click",
  "source_click",
  "checksum_click",
]);

const ALLOWED_APP_EVENTS = new Set([
  "analytics_enabled",
  "app_launch",
  "first_dictation_success",
  "retained_week_1",
]);

const ALLOWED_CHANNELS = new Set([
  "direct",
  "github",
  "linkedin",
  "newsletter",
  "producthunt",
  "reddit",
  "x",
  "other",
]);

function corsHeaders(origin) {
  return {
    "Access-Control-Allow-Origin": origin,
    "Access-Control-Allow-Methods": "POST, OPTIONS",
    "Access-Control-Allow-Headers": "Content-Type",
    "Access-Control-Max-Age": "86400",
    Vary: "Origin",
  };
}

function response(status, body, origin = "") {
  const headers = origin ? corsHeaders(origin) : {};
  if (body) headers["Content-Type"] = "application/json; charset=utf-8";
  return new Response(body, { status, headers });
}

async function readPayload(request, origin = "") {
  const contentLength = Number(request.headers.get("Content-Length") || "0");
  if (contentLength > 256) return { error: response(413, "", origin) };

  try {
    const body = await request.text();
    if (body.length > 256) return { error: response(413, "", origin) };
    return { payload: JSON.parse(body) };
  } catch {
    return { error: response(400, "", origin) };
  }
}

function incrementEvent(env, ctx, event, channel) {
  const day = new Date().toISOString().slice(0, 10);
  ctx.waitUntil(
    env.METRICS.prepare(
      `INSERT INTO daily_events (day, event, channel, count)
       VALUES (?1, ?2, ?3, 1)
       ON CONFLICT(day, event, channel)
       DO UPDATE SET count = count + 1`,
    )
      .bind(day, event, channel)
      .run(),
  );
}

export default {
  async fetch(request, env, ctx) {
    const url = new URL(request.url);

    if (request.method === "GET" && url.pathname === "/health") {
      return response(200, JSON.stringify({ ok: true }));
    }

    if (url.pathname === "/app-event") {
      if (
        request.method !== "POST" ||
        request.headers.has("Origin") ||
        request.headers.get("X-Vox-Jot-Metrics") !== "1"
      ) {
        return response(403, "");
      }

      const { payload, error } = await readPayload(request);
      if (error) return error;
      const event = typeof payload?.event === "string" ? payload.event : "";
      if (!ALLOWED_APP_EVENTS.has(event)) return response(400, "");

      incrementEvent(env, ctx, event, "app");
      return response(204, "");
    }

    const origin = request.headers.get("Origin") || "";
    if (!ALLOWED_ORIGINS.has(origin)) return response(403, "");

    if (request.method === "OPTIONS") return response(204, "", origin);
    if (request.method !== "POST" || url.pathname !== "/event") {
      return response(404, "", origin);
    }

    const { payload, error } = await readPayload(request, origin);
    if (error) return error;

    const event = typeof payload?.event === "string" ? payload.event : "";
    const requestedChannel =
      typeof payload?.channel === "string" ? payload.channel : "direct";
    if (!ALLOWED_EVENTS.has(event)) return response(400, "", origin);

    const channel = ALLOWED_CHANNELS.has(requestedChannel)
      ? requestedChannel
      : "other";
    incrementEvent(env, ctx, event, channel);

    return response(204, "", origin);
  },

  scheduled(_controller, env, ctx) {
    ctx.waitUntil(
      env.METRICS.prepare(
        "DELETE FROM daily_events WHERE day < date('now', '-400 days')",
      ).run(),
    );
  },
};
