# M2 catalog and connector provenance

The metadata and wire contracts are pinned to
[Heimdall-Apps at 7530e52](https://github.com/linuxserver/Heimdall-Apps/tree/7530e520925652ef179a6303a1dfeda308652f7a).
The repository licence is MIT and retained in NOTICE. Files other than
`app.json` metadata are not copied. Use `scripts/import-heimdall-catalog.py`
against a clean pinned checkout to reproduce the compact catalog. It preserves
the declared ID, rather than recalculating it from the directory name.

App specifications are embedded, not read from the volume or downloaded.
Conditions test one known input field. Paths address JSON children and numeric
array indexes, or simple XML child elements and attributes. They do not execute
code or general-purpose selectors. Request bodies, headers, and query keys are
defined by the specification. The only path substitutions are unsigned integer
IDs. The HTTP client separately constrains URLs, redirects, TLS and budgets.
Treat new specs as executable connector definitions during review.

The pinned PHP classes for Sonarr, Radarr, Prowlarr, Bazarr, Jellyfin,
Tautulli, Overseerr and AdGuard Home return inactive even on successful
polls. Their fixtures check populated inactive output and empty inactive output
on failure. Seerr and Jellyseerr use a faster poll when the pending request
counter is nonzero and stay inactive when it is zero, even if issues are open.
Prowlarr reads `indexer` and `indexerstatus` as its class does, rather than
displaying grab history. Portainer also accepts an optional API access token
without a login exchange. All rendered stats are escaped.
