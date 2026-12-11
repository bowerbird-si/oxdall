# Getting started

Oxdall provides a native dashboard and profile editor with tiles, tags, search,
settings, item import/export, a built-in app catalog, and live statistics for 35 verified enhanced-app identities.

Building from source requires Rust 1.99 or later. Oxdall 0.3 uses Oxblade 0.6 for
views. It runs without a Laravel framework runtime.

From the repository, build or run the single binary:

```sh
cargo run -- --version
OXDALL_CONFIG_DIR=/path/to/volume-copy cargo run -- inspect-db
OXDALL_CONFIG_DIR=/path/to/volume-copy cargo run -- serve
```

Make a stopped copy of the Heimdall volume or SQL database first. Oxdall
verifies the version setting, required migration entries, and id-zero dashboard
tag. It does not migrate or reseed a non-empty database. `inspect-db` lists safe
queue metadata and does not execute queued PHP jobs. For SQLite it opens the
database read-only. For MySQL or MariaDB, create an empty schema first when
testing fresh initialization.

`serve` listens on `127.0.0.1:8080` by default. Change the address with
`OXDALL_BIND`. Plain `serve` uses HTTP. Use [container mode](container.md) for native TLS,
or keep the plain listener behind a TLS reverse proxy
when accessing it remotely. Set `APP_URL` to the browser-facing origin and
optional mount path, for example `https://dashboard.example.test/heimdall`.
Forward the path without stripping the prefix. Configure a stable Laravel-style
`APP_KEY` of at least 32 bytes to keep sessions across restarts. Session and
remember-me cookies are HttpOnly and SameSite=Lax. Native TLS, a single `X-Forwarded-Proto: https` from a trusted direct peer,
an HTTPS `APP_URL`, or `FORCE_HTTPS=true` also sets Secure.

Settings are loaded from `<config-dir>/www/.env` or the current directory's
`.env`. Process variables override the file. A process `FILE__DB_PASSWORD`
overrides both forms of `DB_PASSWORD` with that file's contents, minus trailing
line endings. The default database is `<config-dir>/www/app.sqlite`.
Default binaries include SQLite and MySQL. Set `DB_CONNECTION=mysql` plus the
`DB_*` connection values to use MySQL or MariaDB.
Set `OXDALL_SQLITE_JOURNAL_MODE=wal` to opt in to WAL. The default is DELETE.

Before binding, the router checks nginx site configs and their recognized
includes. It applies supported htpasswd authentication to every route,
including health. Unknown access rules block startup. Use
`OXDALL_ALLOW_UNMANAGED_NGINX=true` only once another proxy is enforcing the
intended access policy.

Sign in to a protected profile with its Heimdall password, or use HTTP Basic.
For API mutations, first GET an authorized page and reuse its session cookie
and `X-CSRF-TOKEN` response header. The nginx access gate, when configured,
still applies independently to every route.

A passwordless profile is editable by its visitors. If the main profile is
passwordless, visitors can manage users, so protect that profile before
exposing the app. A protected profile with Public dashboard enabled allows
read-only browsing and escaped statistics, but not settings, app
configuration, or import/export. Only profile 1 manages users.

For trusted proxy sign-in, configure literal IPs or CIDRs in `TRUSTED_PROXIES`
and exact hostnames or authorities in `TRUSTED_HOSTS` (comma-separated).
Only matching direct peers and Host headers can forward `REMOTE_USER` and
the role header (`AUTH_ROLES_HEADER`, default `remote-groups`, split with
`AUTH_ROLES_DELIMITER`, default comma). The proxy must replace those headers
and must not forward client-supplied identity or protocol headers. An unknown
trusted `REMOTE_USER` is rejected. Role filtering is off by default. Set
`AUTH_ROLES_ENABLE=true` to show only items whose role exactly matches a
non-empty forwarded role. This also hides items without a role.

Existing custom CSS and JavaScript still render on migrated volumes. Editing
or clearing custom JavaScript on a passwordless profile requires
`OXDALL_ALLOW_CUSTOM_JS=true`.
