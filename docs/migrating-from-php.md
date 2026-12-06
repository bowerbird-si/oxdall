# Rehearsing a Heimdall cutover

1. Stop Heimdall's app and workers before taking a copy of the database.
2. Run `oxdall inspect-db` against the copy. Verify that the migration ledger,
   user and tile counts, and pending jobs match the intended source.
3. Rehearse changes against the copy, not the live instance. A tile title edit
   does not parse or rewrite the enhanced connector's saved configuration.
   Private catalog rows and duplicate item/tag edges are left in place.
4. Sign in, check profile and tile visibility, and confirm any needed connector is supported before cutting over.

## qBittorrent routes

| Route | Oxdall behaviour |
| --- | --- |
| `GET /health` | Counts profiles and live app tiles. |
| `POST /appload` | Takes `app` and optional `item_id`. Returns catalog metadata. Includes saved `appvalue` only for an authorized editor of a matching live tile. |
| `GET /view/qBittorrent` | Returns the allowlisted configuration fragment. |
| `POST /test_config` | Takes `appid`, `url`, `username`, `password`, and optional `item_id`. Accepts the legacy nested `data` form. An omitted or empty password may use saved credentials only for the same authorized tile, app ID, and original origin. |
| `GET /get_stats/{id}` | Logs in to qBittorrent with a private cookie jar and renders escaped stats. Completed-only torrents are inactive. Unported apps return inactive with empty HTML. |

Connector URLs can include a reverse-proxy subpath. The connector uses the
Web UI v2 API and verifies HTTPS certificates. Redirects and cloud metadata
destinations are blocked. Explicitly enable `ALLOW_INTERNAL_REQUESTS` to poll
loopback endpoints, for example when running the connector and qBittorrent on
the same host.
