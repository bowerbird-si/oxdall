# Swap a LinuxServer Heimdall container

Oxdall reads the LinuxServer Heimdall 2.8.5 `/config` layout. Stop Heimdall
before copying the volume. Rehearse on the copy, and keep the original volume
and Compose file for rollback. Never let both apps write to the same database.
For MySQL or MariaDB, back up and restore the database separately when
rehearsing. Copying `/config` alone does not copy an external database.

## Docker Compose

For a published release, replace the `lscr.io/linuxserver/heimdall` image
with the matching Oxdall release image. Keep the service name, ports, `PUID`,
`PGID`, and `/config` mount. This example uses a copy of the original mount.
Set `OXDALL_VERSION` in your Compose environment to a published version tag.

```yaml
services:
  heimdall:
    image: ghcr.io/bowerbird-si/oxdall:${OXDALL_VERSION}
    environment:
      PUID: "1000"
      PGID: "1000"
      TZ: Etc/UTC
      UMASK: "022"
      APP_URL: https://localhost:8443
    ports:
      - "127.0.0.1:8080:80"
      - "127.0.0.1:8443:443"
    volumes:
      - ./heimdall-config-copy:/config
```

With the old service stopped, start the updated service and open the
browser-facing URL. Check `/health`, sign in with an existing profile, and
verify tiles, tags, and uploaded files. For a deployment with an `APP_URL`
path prefix, put that prefix before `/health`. To roll back, stop Oxdall and
restart the old Compose service against the retained original volume and
database.

## Persistent files

| Path under `/config` | What happens at startup |
| --- | --- |
| `www/.env` | Preserved verbatim if present. Otherwise created with a random Laravel-style `APP_KEY` and mode `0600`. Keep the key stable to preserve Oxdall sessions. Sign in again after moving from PHP. |
| `www/app.sqlite` | Default SQLite database. The worker initializes it if empty, but checks a non-empty Heimdall database in place without reseeding it. |
| `www/avatars`, `www/backgrounds`, `www/icons`, `www/logs` | Directories created if missing. Existing uploads are retained. |
| `www/searchproviders.yaml` | Preserved if present. Seeded with the default providers if missing. |
| `www/SupportedApps` | Logged and ignored. Neither PHP code nor app files from this directory are loaded. |
| `keys/cert.crt`, `keys/cert.key` | Reused as PEM files if both are present. If both are absent, HTTPS startup generates a self-signed certificate for `localhost` with a 3,650-day validity. |

The default image binds HTTP on port 80 and HTTPS on port 443 before
dropping supplementary groups, GID, and UID. Do not set Compose `user:` for
a normal LinuxServer-style deployment. Set `PUID` and `PGID` to the numeric
IDs that already own the mounted data. Both default to `911`. Startup assigns
those IDs to files and directories it creates while root. It does not
recursively change existing permissions or ownership. If startup cannot access
the volume, fix permissions on the host.

`UMASK` is octal and defaults to `022`. `TZ` defaults to UTC and accepts an
installed IANA time zone such as `Europe/Brussels`. New private files are
limited to mode `0600`. A process variable overrides the equivalent entry in
`www/.env`. A process `FILE__APP_KEY` or `FILE__DB_PASSWORD` overrides both
with the contents of the referenced file, minus trailing CR and LF.

## TLS and nginx access control

A generated certificate is only valid for `localhost` and is not
automatically trusted by browsers. Install a certificate for your hostname
or terminate TLS at a reverse proxy. Make sure both PEM files are readable by
the configured worker identity. If either file is present without its
counterpart, startup fails with `BootstrapError::IncompleteTlsPair`. Restore
the missing file, or set both files aside before generating a new pair. Setting
`OXDALL_DISABLE_HTTPS=true` skips the port 443 listener and certificate
generation. It does not repair or ignore an incomplete pair.

Before opening either listener, Oxdall checks nginx configuration under
`/config/nginx`. A stock policy with no active access control can start.
An unused `.htpasswd` is ignored. A supported `auth_basic` policy with a
static `auth_basic_user_file` protects both listeners, including `/health`.
The image health check treats a Basic auth challenge as a response from the
protected listener.

Unknown or ambiguous rules, including `auth_request`, IP allowlists or
denylists, restricted listener addresses, non-stock `try_files` fallbacks and
custom includes, stop startup with
`OxdallError::UnmanagedNginxAccessControl`. Move the intended access control
to a reverse proxy before explicitly setting
`OXDALL_ALLOW_UNMANAGED_NGINX=true`. With that override, Oxdall does not
enforce the unrecognized policy. Keep its ports private to the proxy.

## Database TLS and credential storage

For MySQL or MariaDB, `DB_SSL_MODE` defaults to `preferred` for compatibility.
It allows plaintext when the server does not offer TLS. Set `required` to
enforce encryption, `verify_ca` to also verify the certificate chain, or
`verify_identity` to verify the chain and hostname. Use `disabled` only when
you intend to connect without TLS. For a private CA, set `DB_SSL_CA` to a
PEM file readable by the worker.

Oxdall stores connector descriptions as plaintext by default. Keep the volume's
credential-bearing files, including `www/.env` and SQLite `www/app.sqlite`, at
mode `0600`. Set `OXDALL_ENCRYPT_CREDENTIALS=true` with a stable `APP_KEY` to
encrypt new description writes with AES-256-GCM. This does not migrate existing
rows. Keep the key backed up separately from the database.
`HeimdallExport.json` still contains plaintext credentials. Keep exports
private and set them to mode `0600`.

## Run the binary without Compose

For a published version, see the locked crates.io install command in the
[README](../README.md#installation-and-configuration). Before release, use
`cargo install --locked --path crates/oxdall` from the checkout.
On Unix, use high ports when running as a regular user:

```sh
oxdall serve --container --config-dir ./heimdall-config-copy \
  --http-addr 127.0.0.1:8080 --https-addr 127.0.0.1:8443
```
