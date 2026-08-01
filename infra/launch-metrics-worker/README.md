# Vox Jot launch metrics Worker

This is the auditable source contract for the Cloudflare Worker used by the Vox
Jot launch funnel. The production endpoint is:

`https://voxjot-launch-metrics.wpskbj7prw.workers.dev`

It stores only UTC date, an allowlisted event name, an allowlisted campaign
channel, and an aggregate count. It does not store request IP addresses, user
agents, cookies, account IDs, referrers, full URLs, browser fingerprints,
installation identifiers, transcripts, prompts, screen content, or audio in
D1. Cloudflare still processes ordinary request metadata to deliver and protect
the Worker under Cloudflare's own terms.

Website requests are accepted only from the production Irie Dinamik origins.
The installed app uses a separate `/app-event` route for four explicit,
off-by-default events:

- `analytics_enabled`
- `app_launch`
- `first_dictation_success`
- `retained_week_1`

The app sends only `{ "event": "<allowlisted-name>" }`. Its one-time week-one
return milestone is calculated from local-only settings, so no cohort date or
installation identifier is transmitted. The protocol is intentionally not a
billing or security control and counts can be spoofed; treat results as
directional product evidence.

## Deploy a separate instance

1. Create a D1 database and apply [`schema.sql`](schema.sql).
2. Copy [`wrangler.example.jsonc`](wrangler.example.jsonc) to `wrangler.jsonc`
   and replace the placeholder D1 database ID.
3. Review the allowed website origins in [`src/index.js`](src/index.js).
4. Run `wrangler deploy` from this directory.

Read aggregate counts with:

```bash
wrangler d1 execute voxjot-launch-metrics --remote --command \
  "SELECT day, event, channel, count FROM daily_events ORDER BY day DESC, event, channel"
```

Interpret `download_click` as intent, not a verified installer transfer. Use R2
object metrics for completed downloads, these separate opt-in app events for
activation and week-one retention, Gumroad sales for supporter conversion, and
GitHub traffic for source engagement.
