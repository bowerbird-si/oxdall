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

Oxdall has 35 verified enhanced-app identities. The original set covers
Sonarr, Radarr, Prowlarr, Bazarr, Plex, Jellyfin, Tautulli, Seerr,
Jellyseerr, Overseerr, qBittorrent, SABnzbd, Transmission, Pi-hole,
AdGuard Home, Portainer and Immich. The expanded set adds Lidarr, Emby,
NZBGet, Deluge, Nextcloud, Nginx Proxy Manager, Traefik, Paperless-ngx,
Glances, Netdata, Gitea, Speedtest Tracker, Home Assistant, Uptime Kuma,
Proxmox, TrueNAS CORE, TrueNAS SCALE and UniFi. Other apps, including
retired Readarr, remain clickable launcher tiles. Editing the launcher does
not rewrite their saved settings.

TrueNAS defaults to WebSocket with legacy REST fallback. You can choose a
transport explicitly. Supply the API key owner's username for the newer
[`auth.login_ex` WebSocket login](https://api.truenas.com/v25.10.0/api_methods_auth.login_ex.html).
For UniFi, set the site slug if it is not
`default`. The connector accepts a Base32 TOTP secret or a legacy TOTP URI
with SHA-1, six digits and a 30-second period. Controllers that reject reuse
of a TOTP code can reject a second poll in the same 30-second period. Home
Assistant uses fixed light-count templates and preserves custom titles.
Imported custom template expressions are not sent to Home Assistant.

| Route | Oxdall behaviour |
| --- | --- |
| `POST /appload` | With no app specified, lists embedded and private apps. With `app`, returns metadata for that identity. Includes saved `appvalue` only for an authorized editor of a matching supported item. |
| `GET /single/{appid}` | Returns metadata for one embedded catalog entry, or 404. It does not download the app. |
| `GET /check_app_list` | No remote refresh. The embedded 701-app catalog updates with Oxdall releases. |
| `GET /view/{name}` | Returns the configuration form only for built-in connector names, with an optional `.config` suffix. |
| `POST /test_config` | Takes `appid`, `url`, connector fields, and optional `item_id`. Accepts the legacy nested `data` form. Omitted fields and empty secret fields can reuse saved values only for the same editable tile, app ID, and original origin. |
| `GET /get_stats/{id}` | Returns the polling status plus escaped HTML and text pairs. Some connectors return populated statistics while inactive. Unported apps return `{"status":"inactive","html":""}`. |

Profile 1 can test and poll private LAN and loopback addresses. Other profiles
can reach only public destinations unless you explicitly set
`ALLOW_INTERNAL_REQUESTS=true`. Link-local and known cloud metadata addresses
are blocked in both cases. Each redirect is checked and DNS
pinned before connecting. Cross-origin redirects do not carry credentials.
TLS certificates are verified unless the item or global setting opts out.
Most connector URLs can include a reverse-proxy subpath. Plex uses the host
root and defaults to port 32400 if no port is supplied.


## Connector credentials and rollback

Connector descriptions are written as plaintext by default so the database
remains readable by Heimdall. Restrict credential-bearing volume files, such as
`www/app.sqlite` and `www/.env`, to mode `0600` and keep backups private.
`HeimdallExport.json` can contain plaintext credentials. Store it privately with
mode `0600` and do not attach it to issues or send it in chat.

Set `OXDALL_ENCRYPT_CREDENTIALS=true` with a stable `APP_KEY` to encrypt new
description writes. Existing plaintext rows stay readable and are not rewritten.
Keep the key with a separately protected recovery copy. Heimdall cannot read
Oxdall's encrypted descriptions. Before rolling back, restore a PHP-readable
backup or export through Oxdall and import the plaintext into Heimdall.
