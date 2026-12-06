# Adding an enhanced app

An enhanced app reads a fixed set of service endpoints and renders text statistics. Start with a TOML draft, then verify the requests and tile against a local mock.

## Generate a draft offline

From the repository root, point the converter at a local Heimdall-Apps
checkout. Use the pinned revision in the [catalog importer](../scripts/import-heimdall-catalog.py)
when auditing connectors in the embedded catalog.

```sh
python3 scripts/convert-heimdall-app.py /path/to/Heimdall-Apps/Lidarr \
  --out /tmp/lidarr-draft.toml --json-diagnostics
python3 scripts/convert-heimdall-app.py --batch /path/to/Heimdall-Apps --summary
cargo run --example check-connector-spec -- /tmp/lidarr-draft.toml
python3 -m unittest scripts/test_convert_heimdall_app.py
```

Drafts go to standard output unless you pass `--out`. Single-app diagnostics
go to standard error. Batch mode emits JSON and `--summary` reduces it to counts.
Add `--json-diagnostics` to print the full batch report to standard error as well.

The converter reads `app.json`, `config.blade.php`, and the PHP class as text.
It never runs PHP or Blade, accesses the network, copies app images, or enables
a connector. It folds a limited subset of string concatenation and local
assignments, recognizes literal arrays, and reports static fields and paths.
PHP can build routes and requests dynamically. A `declarative_draft` has
extractable requests, a `manual_review` needs additional mapping, and
`adapter_review` signals transport or session logic to inspect. These are
triage categories, not compatibility claims. Even a draft accepted by
the TOML checker can have missing auth, fields, and statistics.

## Write the connector spec

Specs are embedded under [`crates/oxdall/apps/specs/`](../crates/oxdall/apps/specs).
Start with [Lidarr](../crates/oxdall/apps/specs/lidarr.toml) for independent GET
requests and query auth. Set `appid` to the catalog identity and `name` to its
class name. `default_port` fills in a missing port. `root_path` opts out of
keeping the configured reverse-proxy subpath.

- `[[fields]]` declares each accepted config key, label, and kind. Include
  `enabled` and `override_url`. Use `secret` for credentials, `segment` for
  strict path identifiers, and `select` or `multi_select` with literal
  `options` for bounded user choices.
- `[[poll]]` and `[[test]]` each allow up to four steps. If `test` is omitted,
  the engine runs the same steps as the poll. A step has an `id`, a fixed
  `path`, optional `when` and `check`, a `method` (GET, POST or DELETE), and
  `response`. Keep tests read-only except for session establishment and cleanup.
- `auth` provides Basic, Bearer, query, header, static header and joined header
  forms. Use `[login]` and `[logout]` for fixed session workflows. Login can
  capture a same-origin JSON value or response header. `cookies = true` creates
  a poll-local jar. `login_test_only` allows a checked login to serve as the
  connection test.
- `[[pairs]]` selects a statistic by `step` and `path`, optionally filters or
  reduces a list, then applies `factor`, `offset`, `format` and a literal
  `suffix`. Use `label` for a fixed title and `fallback` for absent values.
  Formats include number, decimal, percent, bytes, rate_bytes, gib, duration,
  uptime, clock and raw_text. `add` and `denominator` can combine reductions
  from multiple steps. Activate a tile with `active_on`, `active_when`,
  `active_values`, or `active_metrics`.

### Request bodies

Set `method = "post"` and supply an inline `body` table. These examples show
individual body declarations. Put just one in each step.

```toml
body = { type = "json_rpc", method = "status.read", params = "[true]", fields = ["password"] }
body = { type = "xml_rpc", method = "status.read", fields = ["device"] }
body = { type = "graphql", query = 'query Status($id: String!) { status(id: $id) }', variables = ["id=device"] }
body = { type = "soap", action = "urn:status#Read", namespace = "urn:status", operation = "Read", fields = ["Device=device"] }
```

The operation, method and query are embedded in the spec. JSON-RPC appends
configured string fields to the fixed JSON `params` array. Use `legacy = true`
only for servers such as Deluge that expect no `jsonrpc` member. XML-RPC emits
string parameters and SOAP emits escaped named elements inside a SOAP 1.1
envelope. GraphQL sends configured values as JSON variables, never as part of
the query. The engine also supports `form`, `json`, and `static_json` bodies.
[Home Assistant](../crates/oxdall/apps/specs/homeassistant.toml) uses two fixed
templates. It does not forward arbitrary templates stored in existing items.

### Response parsing and bounded fan-out

`json` is the default response. Use dotted keys and numeric array indexes
such as `data[0].count`, or a `#`-prefixed JSON Pointer such as
`#/system.cpu/dimensions/idle/value` for keys containing dots. `xml` and
`soap` use slash-separated element paths and optional `@attribute` suffixes.
SOAP paths must descend from the envelope's single validated body, such as
`/Envelope/Body/Status/Count`. XML DTDs and SOAP faults are rejected.
`xml_rpc` decodes typed values and then uses the JSON path rules.
`json_array_or_data` uses those same paths but only accepts an array or an
object with a `data` member. `template` trims a UTF-8 scalar, while `text`
preserves it. Both expose the scalar at `$`. `prometheus` groups validated
samples by metric name, with `labels` and `value` in each row. For example,
[Uptime Kuma](../crates/oxdall/apps/specs/uptimekuma.toml) counts samples of
`monitor_status` by their value.

For a child request per discovered item, use `fanout = { source, list,
identifier, collect }` with a `{segment}` placeholder in the step path.
`source` names a preceding step, `list` locates its response array, and
`identifier` selects a string in each row. Set `configured` to a config key
for an optional comma-separated override. `collect` selects the child result
to aggregate. Unavailable children are skipped. The poll still fails on
destination policy violations, exhausted response budgets or the overall
deadline. Set `require_results = true` to fail when the step collects no rows.
See [Proxmox](../crates/oxdall/apps/specs/proxmox.toml) for the
16-node cap and aggregation across status, virtual machine and container APIs.

## Verify and register

1. Compare the draft with the pinned class and form, including its test path,
   login flow, defaults, selected statistics, and formatting. Metadata can
   describe an older API. Inspect the class when they disagree.
2. Add the TOML filename to the engine's [embedded spec list](../crates/oxdall/src/apps/spec.rs).
   Use a synthetic [mock fixture](../crates/oxdall/tests/fixtures/m4) with expected
   method, path, headers, body and rendered pairs. Test both `POST /test_config`
   and `GET /get_stats/{id}`, with missing or bad credentials where relevant.
3. Keep all outbound requests on the engine's network policy. Resolve and
   check every IP before dialing, never forward credentials across origins,
   and share the 12-second and 2 MiB budgets across the whole poll. Gzip is
   charged for both wire bytes and expanded bytes. Only strict ASCII path
   segments are accepted for fan-out and site IDs. Do not copy upstream logos
   or execute PHP to generate connector fixtures.

Use a narrow Rust adapter only when fixed steps cannot model the protocol.
TrueNAS needs a pinned WebSocket stream and JSON-RPC response correlation.
UniFi needs two login variants, cookie and CSRF handling, optional TOTP, and
session cleanup. Both enter through the same engine, get their fields from the
same form schema, and remain subject to the same origin and access checks.
