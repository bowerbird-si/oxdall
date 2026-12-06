# Rehearsing a Heimdall cutover

1. Stop Heimdall's app and workers before taking a copy of the database.
2. Run `oxdall inspect-db` against the copy. Verify that the migration ledger,
   user and tile counts, and pending jobs match the intended source.
3. Rehearse changes against the copy, not the live instance. A tile title edit
   does not parse or rewrite the enhanced connector's saved configuration.
   Private catalog rows and duplicate item/tag edges are left in place.
4. Sign in, check profile and tile visibility, and confirm any needed connector is supported before cutting over.

## Catalog and live statistics

Oxdall embeds metadata for 701 Heimdall applications and also lists private
entries from the database. It never writes to the applications table. No
third-party logos are bundled. Oxdall uses existing icons from `www/icons`
first and displays a generated monogram when an icon is missing. To allow
fetching missing catalog icons from `APP_SOURCE/<class>/<filename>`, set
`OXDALL_FETCH_CATALOG_ICONS=true`. The fetch uses a public HTTP(S) destination,
sends no connector credentials and never writes to the volume.

Sonarr, Radarr, Prowlarr, Bazarr, Plex, Jellyfin, Tautulli, Seerr,
Jellyseerr, Overseerr, qBittorrent, SABnzbd, Transmission, Pi-hole,
AdGuard Home, Portainer and Immich have built-in connectors. Other enhanced
apps remain clickable launcher tiles. Editing the launcher does not rewrite
their saved settings.

| Route | Oxdall behaviour |
| --- | --- |
| `POST /appload` | With no app specified, lists embedded and private apps. With `app`, returns metadata for that identity. Includes saved `appvalue` only for an authorized editor of a matching supported item. |
| `GET /view/{name}` | Returns the configuration form only for built-in connector names, with an optional `.config` suffix. |
| `POST /test_config` | Takes `appid`, `url`, connector fields, and optional `item_id`. Accepts the legacy nested `data` form. An omitted or empty secret can reuse a saved value only for the same authorized tile, app ID, and original origin. |
| `GET /get_stats/{id}` | Returns the polling status plus escaped HTML and text pairs. Some connectors return populated statistics while inactive. Unported apps return `{"status":"inactive","html":""}`. |

Connectors can poll private LAN addresses. When a service runs on the same host,
set `ALLOW_INTERNAL_REQUESTS=true` to allow polling loopback. Link-local and
cloud metadata addresses are always blocked. Each redirect is checked and DNS
pinned before connecting. Cross-origin redirects do not carry credentials.
TLS certificates are verified unless the item or global setting opts out.
Most connector URLs can include a reverse-proxy subpath. Plex uses the host
root and defaults to port 32400 if no port is supplied.
