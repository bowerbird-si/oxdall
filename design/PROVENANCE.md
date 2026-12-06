# Provenance

Oxdall ports the MIT-licensed Heimdall v2.8.5 at
`1d1f324bf552420e8aa05ea57762b10ffadd241b`. This includes the application
views, portions of its JavaScript and Sass, and the default search-provider
configuration. The 39 views were processed with oxblade CLI 0.3.3 and
adapted to native view data. The carried-through license notices are in [NOTICE](../NOTICE).

## Independent implementations

| Behaviour | Reference, not redistributed | Specification | Implementation |
| --- | --- | --- | --- |
| Embedded app metadata and connector contracts | Heimdall-Apps at `7530e5209256`, MIT | [M2 catalog and connector provenance](m2-connectors.md) | Metadata and TOML only. No upstream logos are included. |
| SVG icon filtering | [enshrined/svg-sanitize 1.1.1](https://github.com/darylldoyle/svg-sanitizer/tree/1976ff93c8d8a234cdd3ff99626bd43ecf11bf49), GPL-2.0-or-later | [SVG sanitization](specs/svg-sanitizer.md) | [svg_sanitizer.rs](../crates/oxdall/src/media/svg_sanitizer.rs), integrated in M1 |
| Deterministic geometric background | Trianglify, GPLv3, as bundled by [Heimdall v2.8.5](https://github.com/linuxserver/Heimdall/tree/1d1f324bf552420e8aa05ea57762b10ffadd241b) | [Geometric background](specs/geometric-background.md) | [geometric_bg.rs](../crates/oxdall/src/media/geometric_bg.rs), integrated in M1 |
| Container bootstrap behaviour | [linuxserver/docker-heimdall v2.8.5-ls376](https://github.com/linuxserver/docker-heimdall/tree/cd84b157063a37cf773ea410cd9149cdd8603425), GPLv3 | [Container bootstrap](specs/container-bootstrap.md) | [container.rs](../crates/oxdall/src/container.rs) and [Dockerfile](../Dockerfile), integrated in M3. The app reuses its native nginx policy reader. |

Separate specification and implementation sessions prepared the modules. The
implementers worked from the written specifications, not the reference
implementations. The M1 integration used those Rust sources as handed over.
Their pre-integration SHA-256 digests were:

- SVG sanitizer: `354f20db7e2cc6b7f0b2e5ea7f788b138b345fbc36476e1904a539cf429f8a92`
- Geometric background: `2e8fbcf4cdf7bbafee0de6f799c386fcae742089d70ee17f80f2d7affe9fd7d4`

The container bootstrap handoff's SHA-256 digest was
`f9fd55045bad4f421ef5de9a5dbe890e9ff0472cda412ad423638f1fe076beba`.
M3 adapted its volume, TLS and listener setup to use Oxdall's existing nginx gate,
dotenv settings, SQLx database initialization, and Axum router. The OCI recipe
uses the package kit's prebuilt binaries. The Rust rehearsal uses an independently
authored stock-policy fixture and can run against the pinned PHP app's database oracle.

Oxdall does not ship source or data from those GPL references. The built-in background is an original CSS
gradient, and the icon styles use system characters. Neither the upstream
default photograph nor any Font Awesome Pro asset is included.
