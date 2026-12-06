# Threat model: Oxdall

**Status:** Initial baseline (M0); finalized with fuzz corpora and independent `gpt-6.2-astra` (`xhigh`) security audit before `v0.1.0` (M3).
**Scope:** Oxdall HTTP/HTTPS application server, SQLite/MySQL persistence, `/config` container bootstrap, upload & SVG serving boundary, declarative enhanced-app HTTP poller, and frontend JS/Blade surface.

## 1. Assets to protect

1. **Connector credentials in `items.description`** (API keys, Plex `token`, Immich `api_key`, qBittorrent/Transmission/Portainer passwords/tokens — stored in plaintext JSON by upstream Heimdall).
2. **User authentication secrets** (`users.password` bcrypt `$2y$` hashes, `users.autologin` non-expiring UUIDs, session cookies, `/config/nginx/.htpasswd` credentials).
3. **Host & LAN network boundaries** (cloud metadata endpoints `169.254.169.254` / `fd00:ec2::254`, link-local addresses, internal services not authorized by the operator).
4. **Browser origin integrity** (preventing stored/reflected XSS via connector stats, uploaded SVGs, imported JSON titles, icon URLs, or `trianglify_seed`).
5. **Filesystem & TLS keys** (`/config/keys/cert.key`, `/config/www/.env` `APP_KEY`, `/config/www/app.sqlite`).

## 2. Trust boundaries & mitigations

| Boundary | Threat | Mitigation |
| --- | --- | --- |
| **Container `/config` swap** | Dropping LinuxServer nginx Basic auth or `auth_request` rules silently exposes a passwordless admin dashboard. | Fail-closed `/config/nginx/` access-control parser executes **before** opening `:80` or `:443` (M0). Enforces recognized `auth_basic` + `.htpasswd` or refuses to boot on unrecognized directives. |
| **Anonymous `public_front` vs authenticated users** | Secret exfiltration via `/appload`, `/api/item`, `/view/*`, or `/test_config` credential reuse. | Strict authorization matrix: `public_front` grants read-only dashboard/tag/escaped-stat access only. `/appload` never returns `appvalue` without item-edit authorization. `POST /test_config` binds saved credential reuse to `(authorized item_id, appid, original destination origin)`. `/view/{name_view}` allowlists known spec IDs only. |
| **CSRF & state mutations** | Cross-site forging of tile reordering, config testing, pinning, trashing, or settings clearing. | CSRF tokens enforced on BOTH jQuery and native `fetch` (removing Heimdall's `order`/`appload`/`test_config` exemptions); state-mutating controls converted from `GET` to `POST` with CSRF. |
| **Outbound HTTP (SSRF & credential leakage)** | Exploiting `/items/websitelookup`, remote icon fetch, or enhanced-app polling to hit cloud metadata, internal loopback services, or redirect connector credentials to an attacker server. | Two-zone DNS-pinned IPv4+IPv6 policy: (a) arbitrary URLs (`websitelookup`, remote icons) block private/loopback/ULA/link-local/metadata unless `ALLOW_INTERNAL_REQUESTS=true`, and **always** block metadata & link-local; (b) operator-configured connectors permit RFC1918/ULA LAN hosts while always blocking metadata/link-local, stripping `Authorization`/`Cookie`/API-key headers on any cross-origin redirect, pinning resolved IPs per hop, enforcing per-request + whole-poll budgets (max 2 MiB, max 3 redirects), and verifying TLS by default unless explicitly opted out. |
| **Enhanced-app stats HTML** | Compromised or malicious home-lab API injects `<script>` via unescaped `{!! !!}` Blade templates (154/162 upstream apps). | Zero remote PHP/Blade/ZIP execution. All declarative specs output typed `StatTile` values rendered through an auto-escaped `oxblade` partial. |
| **Uploads, SVG icons & existing volume files** | Stored XSS via uploaded SVG (`<script>`, `onload`, `<foreignObject>`, external `href`) or path traversal outside `/storage`. | Two-session clean-room allowlist SVG sanitizer on new uploads + serving-boundary validation/CSP-sandbox hardening for existing volume SVGs; strict canonicalization confining `/storage` to `/config/www/{avatars,backgrounds,icons}`. |
| **JSON import & frontend DOM** | XSS via `innerHTML` of imported titles/errors, secret leakage via `console.log`, unescaped `trianglify_seed` script injection, or oversized import payloads. | DOM-safe `createElement`/`textContent` patches, secret-log removal, JSON-safe seed serialization, server-side import schema/size/scheme (`http`/`https`) validation. |
| **Executable `custom_css`/`custom_js`** | Persistent XSS on passwordless or shared dashboards. | Preserved on migrated volumes; editing `custom_js` on passwordless profiles requires authentication or explicit `OXDALL_ALLOW_CUSTOM_JS=true`; anonymous `public_front` visitors can never edit settings. |
| **Reverse-proxy identity headers** | Spoofing `REMOTE_USER` or role headers directly against Oxdall. | Honored strictly when the peer IP matches configured `TRUSTED_PROXIES` and `Host` matches `TRUSTED_HOSTS`. |
| **Non-root container execution** | Privilege escalation if network parser runs as root. | Bind `:80`/`:443` then drop supplementary groups, GID, and UID to `PUID:PGID` before entering the request loop. |

## 3. Planned fuzz targets (committed in M3)

1. `fuzz_svg_sanitizer` — arbitrary bytes through clean-room SVG sanitizer (no panics, no forbidden tags/attributes/URIs survive).
2. `fuzz_nginx_access_gate` — arbitrary nginx site configs (no panics, never silently allows unrecognized auth directives).
3. `fuzz_safe_url_policy` — arbitrary URLs, IPv4/IPv6 literals, redirects, and hostnames.
4. `fuzz_json_import` — arbitrary `HeimdallExport.json` payloads.
5. `fuzz_declarative_extractor` — arbitrary JSON/XML/text responses through declarative TOML extractors.
