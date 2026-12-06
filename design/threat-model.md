# Threat model: Oxdall

**Status:** Finalized for `v0.1.0` release candidate (M3); backed by 5 committed `libFuzzer` targets (`fuzz/fuzz_targets/`), committed corpora (`crates/oxdall/tests/corpus/`), and CI corpus replay (`crates/oxdall/tests/fuzz_corpus.rs`).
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
| **Anonymous `public_front` vs authenticated users** | Secret exfiltration via `/appload`, `/api/item`, `/view/*`, or `/test_config` credential reuse. | Strict authorization matrix: `public_front` grants read-only dashboard/tag/escaped-stat access only. `/appload` never returns `appvalue` without item-edit authorization. `POST /test_config` binds reuse of every saved connector field to `(authorized item_id, appid, original destination origin)`. `/view/{name_view}` allowlists known spec IDs only. |
| **CSRF & state mutations** | Cross-site forging of tile reordering, config testing, pinning, trashing, or settings clearing. | CSRF tokens enforced on BOTH jQuery and native `fetch` (removing Heimdall's `order`/`appload`/`test_config` exemptions); state-mutating controls converted from `GET` to `POST` with CSRF. |
| **Outbound HTTP (SSRF & credential leakage)** | Website lookup, icon fetch or enhanced-app polling reaches an internal service without authorization, or sends saved credentials to a different origin. | Website lookup and remote icons use the public-destination policy unless `ALLOW_INTERNAL_REQUESTS=true`. For connectors, both ad-hoc tests and saved polls allow RFC1918, ULA and loopback destinations only for profile 1 or when `ALLOW_INTERNAL_REQUESTS=true`. Both connector modes deny link-local and known cloud metadata addresses, including mapped IPv4 and the AWS IPv6 metadata range. Every DNS result must pass the active policy, and approved results are pinned for each hop. Cross-origin redirects drop custom headers, cookies, query and body. Polls have per-request and aggregate time limits, a 2 MiB response budget and at most three redirects per request. TLS verification is on unless opted out. |
| **Enhanced-app stats HTML** | Compromised or malicious home-lab API injects `<script>` via unescaped `{!! !!}` Blade templates (154/162 upstream apps). | Zero remote PHP/Blade/ZIP execution. All declarative specs output typed `StatTile` values rendered through an auto-escaped `oxblade` partial. |
| **Uploads, SVG icons & existing volume files** | Stored XSS via uploaded SVG (`<script>`, `onload`, `<foreignObject>`, external `href`) or path traversal outside `/storage`. | Two-session clean-room allowlist SVG sanitizer on new uploads + serving-boundary validation/CSP-sandbox hardening for existing volume SVGs; strict canonicalization confining `/storage` to `/config/www/{avatars,backgrounds,icons}`. |
| **JSON import & frontend DOM** | XSS via `innerHTML` of imported titles/errors, secret leakage via `console.log`, unescaped `trianglify_seed` script injection, or oversized import payloads. | DOM-safe `createElement`/`textContent` patches, secret-log removal, JSON-safe seed serialization, server-side import schema/size/scheme (`http`/`https`) validation. |
| **Executable `custom_css`/`custom_js`** | Persistent XSS on passwordless or shared dashboards. | Preserved on migrated volumes; editing `custom_js` on passwordless profiles requires authentication or explicit `OXDALL_ALLOW_CUSTOM_JS=true`; anonymous `public_front` visitors can never edit settings. |
| **Reverse-proxy identity headers** | Spoofing `REMOTE_USER` or role headers directly against Oxdall. | Honored strictly when the direct peer matches `TRUSTED_PROXIES` and `Host` matches `TRUSTED_HOSTS`. An unknown trusted `REMOTE_USER` is refused even with a valid session. With `AUTH_ROLES_ENABLE=true` only exact, non-empty trusted roles match items. |
| **Basic authentication and connection exhaustion** | Repeated password guesses or slow clients occupy workers and sockets. | Profile Basic auth limits failed attempts by peer and resolved profile ID (preventing MySQL case/collation bypasses); inherited nginx Basic auth limits by peer and username. Native HTTP and HTTPS close connections after 30 seconds, including body reads and response writes, with shorter handshake and header timeouts. |
| **Database and exports** | A volume copy, export, or insecure MySQL connection exposes credentials. | MySQL defaults to opportunistic TLS. Set `DB_SSL_MODE=verify_identity` and, for a private CA, `DB_SSL_CA` to a trusted PEM file. By default Oxdall writes plaintext descriptions for PHP compatibility. `OXDALL_ENCRYPT_CREDENTIALS=true` encrypts new description writes with AES-256-GCM and a key derived from `APP_KEY`. It does not rewrite legacy rows. Keep credential-bearing files on the volume and `HeimdallExport.json` at mode `0600` with private backups. Exports contain plaintext credentials even with encryption enabled. |
| **Non-root container execution** | Privilege escalation if network parser runs as root. | Bind `:80`/`:443` then drop supplementary groups, GID, and UID to `PUID:PGID` before entering the request loop. |

## 3. Committed fuzz targets & corpora (`fuzz/`)

1. `fuzz/fuzz_targets/svg_sanitizer.rs` (`crates/oxdall/tests/corpus/svg_sanitizer/`) — arbitrary bytes through Oxdall's independent SVG sanitizer (asserts panic-free execution, idempotency, and elimination of `<script>`, `<foreignObject>`, `javascript:`, and `on*` handlers).
2. `fuzz/fuzz_targets/nginx_access_gate.rs` (`crates/oxdall/tests/corpus/nginx_access_gate/`) — arbitrary nginx site configs and `.htpasswd` files (asserts panic-free parsing and fail-closed handling of unrecognized access directives).
3. `fuzz/fuzz_targets/safe_url_policy.rs` (`crates/oxdall/tests/corpus/safe_url_policy/`) — arbitrary URLs, IPv4/IPv6 literals, credentials-in-URL, and connector destinations.
4. `fuzz/fuzz_targets/json_import.rs` (`crates/oxdall/tests/corpus/json_import/`) — arbitrary `HeimdallExport.json` import payloads.
5. `fuzz/fuzz_targets/declarative_spec.rs` (`crates/oxdall/tests/corpus/declarative_spec/`) — arbitrary TOML connector specs and adversarial geometric background seeds.
6. `fuzz/fuzz_targets/connector_responses.rs` (`crates/oxdall/tests/corpus/connector_responses/` and `crates/oxdall/tests/corpus/autocomplete/`) — arbitrary JSON/XML responses through connector extractors and Google/Bing/DDG autocomplete parsers.

Every committed corpus seed is replayed automatically in CI by `crates/oxdall/tests/fuzz_corpus.rs`.
