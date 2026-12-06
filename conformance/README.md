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
The harness checks facts directly and does not commit SQLite files or count
synthetic inputs as generated PHP fixtures.
