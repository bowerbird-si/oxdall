# Changelog

All notable changes to this package. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow the package standards'
versioning rules: while the version is `0.x`, a minor release may break, a patch never does.

## [Unreleased]

## [0.6.1] - 2026-12-30

### Fixed

- limit XML namespace declarations

## [0.6.0] - 2026-12-27

Requires `oxblade` 0.9 (was 0.8).

### Changed

- **Breaking:** requires `oxblade` 0.9 (was 0.8). The `oxblade` crate itself has no API change in 0.9: only its Laravel adapter and its optional `format` feature, neither of which Oxdall uses, moved to Laravel for Rust 0.7.

### Migration from 0.5
Update your dependencies in `Cargo.toml`.
Before:

```toml
[dependencies]
oxblade = "0.8"
oxdall = "0.5"
```

After:

```toml
[dependencies]
oxblade = "0.9"
oxdall = "0.6"
```

## [0.5.0] - 2026-12-24

Requires `oxblade` 0.8 (was 0.7).

### Changed

- **Breaking:** requires `oxblade` 0.8 (was 0.7). The `oxblade` crate itself has no API change in 0.8: only its Laravel adapter and its optional `format` feature, neither of which Oxdall uses, moved to Laravel for Rust 0.5.

### Added

- A Discord community badge, a "Questions and help" contact in the issue chooser and `SUPPORT.md`.

### Fixed

- `README.md` and the home page's lead say that Oxdall 0.5 uses Oxblade 0.8 for views and needs no Laravel framework runtime; they still described 0.3 on Oxblade 0.6. The getting-started guide and the home page's image example name the current versions too.

### Migration from 0.4

Update your dependencies in `Cargo.toml`.

Before:

```toml
[dependencies]
oxblade = "0.7"
oxdall = "0.4"
```

After:

```toml
[dependencies]
oxblade = "0.8"
oxdall = "0.5"
```

## [0.4.0] - 2026-12-17

Requires `oxblade` 0.7 (was 0.6).

### Changed

- **Breaking:** requires `oxblade` 0.7 (was 0.6).

### Migration from 0.3

Update your dependencies in `Cargo.toml`.

Before:

```toml
[dependencies]
oxblade = "0.6"
oxdall = "0.3"
```

After:

```toml
[dependencies]
oxblade = "0.7"
oxdall = "0.4"
```


## [0.3.0] - 2026-12-11

### Changed

- **Breaking:** Oxdall requires `oxblade` 0.6 (was 0.3). The public
  `oxdall::i18n::Catalog` now implements the `Translator` trait from Oxblade
  0.6. Rendering uses Oxblade's finite default work limit.

### Migration from 0.2

Change `oxdall = "0.2"` to `oxdall = "0.3"`. If you use `Catalog` as an
Oxblade translator, update your direct `oxblade` dependency from `"0.3"` to
`"0.6"`. The trait import and Oxdall's router setup stay the same. The
standalone binary does not require the Laravel framework or a data migration.

## [0.2.0] - 2026-12-06

### Added

- Expanded verified enhanced-app support from 17 to all 35 active shortlist identities (`Lidarr`, `Emby`, `Nzbget`, `Deluge`, `Nextcloud`, `NginxProxyManager`, `Traefik`, `PaperlessNgx`, `Glances`, `Netdata`, `Gitea`, `SpeedtestTracker`, `HomeAssistant`, `UptimeKuma`, `Proxmox`, `TrueNASCORE`, `TrueNASSCALE`, `UniFi`) with per-identity mock fixtures; retired `Readarr` remains launcher-only.
- Declarative engine extensions for fixed JSON-RPC, XML-RPC, GraphQL, and SOAP request bodies, Prometheus text, XML-RPC, SOAP, and scalar template response decoders, bounded gzip decompression, and 16-item capped list fan-out with strict ASCII path-segment validation.
- Narrow Rust adapters for `TrueNASCORE`/`TrueNASSCALE` (REST + DNS-pinned WebSocket JSON-RPC 2.0 with wire-level byte budget accounting) and `UniFi` (classic Controller + UniFi OS sessions, CSRF handling, pure-Rust RFC 6238 TOTP, and best-effort logout).
- Offline non-executing PHP-to-spec draft generator (`scripts/convert-heimdall-app.py`) with bounded scanning/folding, directory-relative regular-file validation, and contributor guide (`docs/adding-apps.md`).
- Documentation home page (`docs/home.toml`) and extended `connector_responses` fuzz target and seed corpora covering the new M4 decoders.

### Changed

- Updated README status from pre-release to alpha and corrected `docs/index.md` upstream repository capitalization (`linuxserver/Heimdall`).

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
