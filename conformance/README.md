# M0 conformance

The JSON and SQL under `cases/` are synthetic inputs. Rust tests exercise the
nginx and qBittorrent scenarios, including an HTTP mock that requires its
login cookie. The database oracle runs the pinned Heimdall 2.8.5 migrations
and seeders and compares the SQLite schema, seed rows, and migration ledger
with the Rust SQL.

Run `scripts/kit parity check` in the pinned environment. To retain a disposable
PHP SQLite snapshot locally, run `conformance/generate.sh /tmp/heimdall-m0.sqlite`
with PHP, cURL, PDO SQLite and Intl available. Then set
`TEST_HEIMDALL_SQLITE_FIXTURE=/tmp/heimdall-m0.sqlite` when running the Rust tests.
The harness records two PHP-generated JSON snapshots under `fixtures/`: one for
the SQLite tables, columns and indexes and one for the seeded settings, groups,
root item, user and migration ledger. It does not commit SQLite files or count
synthetic inputs as generated PHP fixtures.

For the container swap suite, run `cargo test --locked --test m3_container_swap`.
Set `TEST_HEIMDALL_SQLITE_FIXTURE` to a stopped oracle snapshot to use it
instead of the synthetic SQLite input. The nginx policy fixture is
independently authored and does not redistribute the upstream config.

The TLS-pair case also checks ownership and the running worker's UID, GID,
and supplementary groups when run as root on Linux. In a disposable Linux
environment with free ports 80 and 443 and
`net.ipv4.ip_unprivileged_port_start=1024`, run the suite as root with
`TEST_OXDALL_PRIVILEGED_PORTS=1` to exercise binding the actual privileged
ports before the identity change.
