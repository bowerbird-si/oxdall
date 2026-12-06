# Clean-room behaviour specification: container bootstrap & OCI image

**Purpose:** Define observable behaviour for Oxdall's LinuxServer-compatible `/config` container bootstrap and multi-arch MIT OCI image without reading, copying, or adapting any GPLv3 scripts or Dockerfile from `linuxserver/docker-heimdall` or `linuxserver/docker-baseimage-alpine-nginx`. A fresh implementer who has never read those GPL repositories implements this specification in pure Rust (`#![forbid(unsafe_code)]`) and a clean MIT Dockerfile.

## Requirements

1. **Container interface (environment variables, volume, ports):**
   - Persistent volume: `/config`.
   - Exposed ports: `80` (HTTP) and `443` (HTTPS, optional disable via `OXDALL_DISABLE_HTTPS=true`).
   - Environment variables:
     - `PUID` (optional u32, default `911`), `PGID` (optional u32, default `911`): non-root owner for created files and worker process.
     - `UMASK` (optional octal string, default `022`): file creation mask.
     - `TZ` (optional IANA timezone string, default `UTC`).
     - `FILE__<VAR>` secret-file convention: for any env var prefixed with `FILE__`, read the UTF-8 contents of the referenced file (trimming trailing `\r\n`) and populate `<VAR>`. Precedence: `FILE__*` and direct process environment variables override `/config/www/.env`.
     - Application env vars: `APP_KEY`, `APP_URL`, `FORCE_HTTPS`, `APP_SOURCE`, `ALLOW_INTERNAL_REQUESTS`, `TRUSTED_HOSTS`, `TRUSTED_PROXIES`, `DB_CONNECTION`, `DB_DATABASE`, `DB_HOST`, `DB_PORT`, `DB_USERNAME`, `DB_PASSWORD`, `OXDALL_ALLOW_UNMANAGED_NGINX`, `OXDALL_ALLOW_CUSTOM_JS`.

2. **Persistent `/config` directory contract:**
   - Ensure directories exist: `/config/www`, `/config/www/avatars`, `/config/www/backgrounds`, `/config/www/icons`, `/config/www/logs`, `/config/keys`.
   - `/config/www/.env`: if missing, write a minimal default `.env` with a newly generated CSPRNG `APP_KEY=base64:<32 random bytes>` (mode `0600`). If present, read without overwriting.
   - `/config/www/app.sqlite`: default SQLite database path (honouring custom `DB_DATABASE` if set in env/`.env`). Create & seed only if missing; never overwrite existing data.
   - `/config/www/searchproviders.yaml`: seed with default providers (`tiles`, `baidu`, `bing`, `ddg`, `google`, `startpage`) only if missing.
   - `/config/www/SupportedApps`: if present from a prior Heimdall install, log an informational note and NEVER execute or load any files from it.
   - Ownership: newly created directories and files under `/config` are chowned to `PUID:PGID` when running as root during bootstrap.

3. **Fail-closed `/config/nginx/` access-control gate (MUST execute BEFORE binding any socket):**
   - Inspect `/config/nginx/site-confs/*.conf` (if the directory exists):
     - Case 1 (no `/config/nginx/` or unmodified stock site config with no active auth/access directives): proceed normally.
     - Case 2 (`.htpasswd` exists on disk, but no active `auth_basic` directive references it): log informational note and proceed.
     - Case 3 (recognized active `auth_basic` != `off` with `auth_basic_user_file <path>`): load and enforce HTTP Basic authentication (supporting bcrypt `$2y$`/`$2b$`/`$2a$`, apr1-md5 `$apr1$`, and SHA-1 `{SHA}` entries) over the matched routes.
     - Case 4 (any unrecognized access-control directive such as `auth_request`, `allow`/`deny`, custom `include` snippets, or custom location blocks): **FAIL CLOSED** — refuse to bind `:80` or `:443` and exit non-zero with clear instructions to move access control to a reverse proxy (bypassable only via explicit `OXDALL_ALLOW_UNMANAGED_NGINX=true`).

4. **TLS certificates (`/config/keys/`):**
   - Expected pair: `/config/keys/cert.crt` and `/config/keys/cert.key`.
   - If BOTH exist: load them for the `:443` `rustls` listener (verifying readability under `PUID:PGID` and valid PEM cert+key pair).
   - If ONLY ONE exists (incomplete pair): **fail fast** with a clear error rather than overwriting user keys.
   - If NEITHER exists (and HTTPS is enabled): generate a self-signed X.509 certificate valid for 3,650 days with `DNS:localhost` SAN using pure-Rust `rcgen`, write `cert.crt` (`0644`) and `cert.key` (`0600`), chown to `PUID:PGID`, and serve on `:443`.

5. **Non-root low-port binding:**
   - When started as root in a container, bind TCP listeners on `0.0.0.0:80` and (if enabled) `0.0.0.0:443` **before** dropping privileges to `PUID:PGID` (or rely on `CAP_NET_BIND_SERVICE`), then drop supplementary groups, GID, and UID before starting the HTTP server runtime so no untrusted network input is ever handled as root.
   - Verify via automated test under `net.ipv4.ip_unprivileged_port_start=1024` (or simulated non-root capability check).

6. **Multi-arch MIT OCI image (`docker/Dockerfile`):**
   - Multi-stage build targeting `linux/amd64` and `linux/arm64` producing a minimal runtime image containing ONLY the static/minimal `oxdall` binary, CA certificates (`ca-certificates`), and timezone data (`tzdata`).
   - Zero Nginx, zero PHP, zero s6-overlay. Declares `VOLUME ["/config"]`, `EXPOSE 80 443`, `HEALTHCHECK` against `/health`.
