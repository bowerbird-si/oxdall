# Getting started

M0 provides a database cutover rehearsal, the nginx access gate, and one
enhanced connector. It does not expose a complete dashboard or profile editor.

From the repository, build or run the single binary:

```sh
cargo run -- --version
OXDALL_CONFIG_DIR=/path/to/volume-copy cargo run -- inspect-db
OXDALL_CONFIG_DIR=/path/to/volume-copy cargo run -- serve
cargo run --features mysql -- inspect-db
```

Make a stopped copy of the Heimdall volume or SQL database first. Oxdall
verifies the version setting, required migration entries, and id-zero dashboard
tag. It does not migrate or reseed a non-empty database. `inspect-db` lists safe
queue metadata and does not execute queued PHP jobs. For SQLite it opens the
database read-only. For MySQL or MariaDB, create an empty schema first when
testing fresh initialization.

`serve` listens on `127.0.0.1:8080` by default. Change the address with
`OXDALL_BIND`. M0 serves HTTP only. Keep the listener behind a TLS reverse proxy
when accessing it remotely. Set `APP_URL` to the browser-facing origin so
same-origin form submissions pass the origin check. Native TLS is not available
in this milestone. `serve` refuses startup if `FORCE_HTTPS=true`.

Settings are loaded from `<config-dir>/www/.env` or the current directory's
`.env`. Process variables override the file. A process `FILE__DB_PASSWORD`
overrides both forms of `DB_PASSWORD` with that file's contents, minus trailing
line endings. The default database is `<config-dir>/www/app.sqlite`.
Set `DB_CONNECTION=mysql` plus the `DB_*` connection values for a MySQL build.
Set `OXDALL_SQLITE_JOURNAL_MODE=wal` to opt in to WAL. The default is DELETE.

Before binding, the router checks nginx site configs and their recognized
includes. It applies supported htpasswd authentication to every route,
including health. Unknown access rules block startup. Use
`OXDALL_ALLOW_UNMANAGED_NGINX=true` only once another proxy is enforcing the
intended access policy.

For this milestone, authenticate editor requests with a Heimdall username
and password over HTTP Basic. A passwordless profile is not an editor over HTTP.
If the nginx gate also requires Basic auth, editor requests must satisfy both
stores with the same credentials. Profile sessions, autologin, and trusted-proxy
identity are not active yet. Shared or public-profile tiles can show read-only
stats without exposing saved settings.
