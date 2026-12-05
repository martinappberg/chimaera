# active-ping

The endpoint behind the Chimaera app's anonymous active-install count. What the app sends, and why it needs no identifier, is in [TELEMETRY.md](../../TELEMETRY.md); the sender is `crates/chimaera-app/src/telemetry.rs`.

This is a Cloudflare Worker. It accepts only `POST /v1/active` with a JSON body of exactly five keys (`v`, `os`, `arch`, `week`, `month`), checks each strictly, caps the body at 256 bytes, writes one Workers Analytics Engine data point and answers `204`. Anything else gets `400`, `404`, `405` or `413`.

It never reads or stores the IP address, the request headers or any identifier. The data point holds only the body's five fields: `blob1` = version, `blob2` = OS, `blob3` = architecture, `double1` = the week flag (1 or 0), `double2` = the month flag. Request logs are off (`observability.enabled = false` in `wrangler.toml`).

## Deploy

1. Install Wrangler and sign in: `npm install -g wrangler`, then `wrangler login`.
2. From this folder, deploy: `wrangler deploy`. The first deploy creates the `chimaera_active` Analytics Engine dataset.
3. The route: `wrangler.toml` binds the Worker to `ping.chimaera.sh` as a Custom Domain. The `chimaera.sh` zone must be on the same Cloudflare account; Cloudflare then creates the DNS record and the certificate. To bind it by hand instead, open Workers & Pages → `chimaera-active-ping` → Settings → Domains & Routes → Add → Custom domain, and enter `ping.chimaera.sh`.
4. Check it: `curl -i -X POST https://ping.chimaera.sh/v1/active -H 'Content-Type: application/json' -d '{"v":"0.0.0","os":"linux","arch":"x86_64","week":false,"month":false}'` answers `204`. That test ping counts as one daily active for version `0.0.0`; filter it out in queries.

## Queries

Run these with the [Analytics Engine SQL API](https://developers.cloudflare.com/analytics/analytics-engine/sql-api/) (`POST https://api.cloudflare.com/client/v4/accounts/<account id>/analytics_engine/sql` with an API token that has Account Analytics Read). Analytics Engine samples at high volume, so each query sums `_sample_interval` rather than counting rows.

Daily actives, the last 30 days:

```sql
SELECT toStartOfInterval(timestamp, INTERVAL '1' DAY) AS day, SUM(_sample_interval) AS daily_actives
FROM chimaera_active
WHERE timestamp > NOW() - INTERVAL '30' DAY
GROUP BY day
ORDER BY day
```

Weekly and monthly actives (pings flagged as the install's first of the ISO week, or of the month):

```sql
SELECT toStartOfWeek(timestamp, 1) AS week, SUM(_sample_interval * double1) AS weekly_actives
FROM chimaera_active
WHERE timestamp > NOW() - INTERVAL '90' DAY
GROUP BY week
ORDER BY week
```

```sql
SELECT toStartOfMonth(timestamp) AS month, SUM(_sample_interval * double2) AS monthly_actives
FROM chimaera_active
WHERE timestamp > NOW() - INTERVAL '90' DAY
GROUP BY month
ORDER BY month
```

Versions in use over the last 7 days, by OS:

```sql
SELECT blob1 AS version, blob2 AS os, SUM(_sample_interval) AS pings
FROM chimaera_active
WHERE timestamp > NOW() - INTERVAL '7' DAY
GROUP BY version, os
ORDER BY pings DESC
```

The week and month queries use the ClickHouse functions `toStartOfWeek` (mode 1: weeks start on Monday) and `toStartOfMonth`; if Analytics Engine's SQL does not offer one, group by `formatDateTime(timestamp, '%Y-%m')` for months instead. The app uses UTC dates for its day, week and month; Analytics Engine timestamps are UTC too. A week or month is complete only once it has ended.
