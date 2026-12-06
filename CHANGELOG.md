# Changelog

All notable changes to this package. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow the package standards'
versioning rules: while the version is `0.x`, a minor release may break, a patch never does.

## [Unreleased]

### Added

- Verified 18 more enhanced-app identities with local request and tile fixtures, bringing the active shortlist to 35. Readarr remains launcher-only.
- Declarative JSON-RPC, XML-RPC, GraphQL and SOAP bodies, Prometheus and template text decoders, and capped list fan-out.
- TrueNAS WebSocket JSON-RPC and legacy REST, UniFi classic and UniFi OS sessions with optional TOTP, and an offline PHP-to-spec draft converter.

## [0.1.0] - 2026-12-06

### Added

- Heimdall `v2.8.5` 13-table schema initialization and in-place SQLite and MySQL/MariaDB repositories, including non-executing legacy job inventory.
- Core dashboard with all 39 `oxblade`-migrated views, 27 locales with per-request locale selection, profile sessions (`$2y$` bcrypt, passwordless profiles, `public_front`, `/autologin/{uuid}`, trusted proxy identity and opt-in `AUTH_ROLES_ENABLE` filtering), tags (`folders`, `tags`, `categories`), pinning, drag ordering, trash/restore, per-user settings, quick launcher, `searchproviders.yaml`, 4 Foundation search redirects (`Whoogle`, `Searx`, `Jackett`, `NZBHydra`), and `HeimdallExport.json` export/import.
- Embedded catalog of all 701 `linuxserver/Heimdall-Apps` entries (`GET /single/{appid}` + `POST /appload`) preserving private local `applications` rows and raw `items.description` bytes, with deterministic monogram fallbacks and launcher-only fallback for unported enhanced apps.
- Declarative Tier 1 + Tier 2 TOML enhanced-app engine shipping 15 flagship home-lab apps (17 distinct `appid`s: `Sonarr`, `Radarr`, `Prowlarr`, `Bazarr`, `Plex`, `Jellyfin`, `Tautulli`, `Seerr`, `Jellyseerr`, `Overseerr`, `qBittorrent`, `SABnzbd`, `Transmission`, `Pi-hole` v5 & v6, `AdGuardHome`, `Portainer`, `Immich`), with auto-escaped `StatTile` rendering and per-identity fixtures.
- Independent implementations of the allowlist SVG sanitizer, seeded geometric background generator, and LinuxServer-compatible `/config` HTTP/HTTPS (`rustls`) container bootstrap (`PUID`/`PGID`/`TZ`/`UMASK`/`FILE__*`, `/config/keys` cert reuse/auto-generation, digest-pinned multi-arch `Dockerfile`).
- Configurable MySQL TLS (`DB_SSL_MODE`, `DB_SSL_CA`) and opt-in AES-256-GCM encryption (`OXDALL_ENCRYPT_CREDENTIALS=true`) for newly written connector descriptions while transparently reading legacy plaintext rows.
- Six `libFuzzer` targets (`svg_sanitizer`, `nginx_access_gate`, `safe_url_policy`, `json_import`, `declarative_spec`, `connector_responses`) with committed seed corpora replayed in CI.

### Security

- Fail-closed `/config/nginx/` access-control gate executed before opening `:80`/`:443` (refusing loopback/custom-port/TLS-only listeners, restricting `try_files`, and unknown access directives unless explicitly opted out; enforcing recognized `.htpasswd` Basic auth).
- CSRF tokens enforced across jQuery and native `fetch` (removing legacy CSRF exemptions and replacing state-mutating GET routes with POST).
- Two-zone DNS-pinned IPv4/IPv6 SSRF policy permanently blocking cloud metadata and link-local addresses, stripping credentials/cookies on cross-origin redirects, gating LAN connector destinations to profile 1 or explicit opt-in, and binding all saved fields on `POST /test_config` to the original origin.
- Shared failed-attempt rate limiting across form login, profile HTTP Basic auth (keyed by resolved profile ID), and inherited nginx Basic auth; bounded connection/body/response deadlines; dynamic `Secure` cookies on native HTTPS and trusted HTTPS proxies.
