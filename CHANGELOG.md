# Changelog

All notable changes to this package. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow the package standards'
versioning rules: while the version is `0.x`, a minor release may break, a patch never does.

## [Unreleased]

### Added

- Native HTTP and HTTPS container startup for sequential Heimdall volume swaps.

- Embedded metadata for 701 Heimdall applications, with launcher-only fallback
  for unported apps, private catalog entries, and generated monograms.
- Live statistics for 17 app identities. Connector requests use bounded,
  DNS-pinned requests and drop credentials on cross-origin redirects.

- Core dashboard with profile sessions, item and tag editors, preferences, quick launcher, local search providers and JSON import/export.
- Embedded dashboard views and browser assets, independent SVG filtering and geometric backgrounds, and checked outbound icon and website lookups.

- The package scaffold.
- Heimdall 2.8.5 database initialization and in-place repositories for
  SQLite and optional MySQL/MariaDB, including a non-executing job inventory.
- LinuxServer dotenv and secret-file settings, nginx access gate, and 27 locales.
- Oxdall CLI and the qBittorrent editor and live-stats routes.

### Changed

- Default builds include both SQLite and MySQL/MariaDB support.

### Fixed

- Refuse restricted nginx listeners and non-stock front-controller fallbacks at cutover.
- Enforce opt-in proxy role filtering and reject unrecognized trusted proxy users.
- Rate-limit failed Basic authentication, bound native connection lifetimes, and set
  Secure on cookies issued over native HTTPS or a trusted HTTPS proxy.
- Restrict private connector destinations to profile 1 or explicit opt-in. Bind all
  saved connector fields to the original destination origin.
- Apply saved locales per request and validate pin targets before writing.

### Added configuration

- Configurable MySQL TLS verification and optional AES-256-GCM encryption for new
  connector descriptions. Existing plaintext data remains readable.
- Pinned catalog metadata at `GET /single/{appid}` and corpus tests in the packaged crate.
