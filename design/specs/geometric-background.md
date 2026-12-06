# Behaviour specification for an independent implementation: seeded geometric triangle background

**Purpose:** Define observable behaviour for Oxdall's optional geometric low-poly background generator without referencing or deriving from any GPL library (`Trianglify`). A fresh implementer who has never read `Trianglify` source code implements this specification in pure Rust (`#![forbid(unsafe_code)]`) or clean MIT TypeScript.

## Requirements

1. **Configuration inputs (matching Heimdall's persisted settings):**
   - `enabled`: boolean (`settings.key = "trianglify"`, user-overridable via `setting_user`). When enabled, takes precedence over an uploaded `background_image`.
   - `seed`: arbitrary UTF-8 string (`settings.key = "trianglify_seed"`, default `"heimdall"`). Must be handled safely (never interpolated raw into executable `<script>` strings!).
   - Viewport / canvas dimensions `(width, height)` in pixels, clamped to safe bounds (e.g. `320..=3840` x `240..=2160`).

2. **Deterministic seeded geometry:**
   - Derive a deterministic PRNG seed from `seed` (e.g. SHA-256 / SplitMix64 / Xoshiro256++).
   - Generate a regular grid of vertices spanning slightly beyond `[0, width] x [0, height]` (to avoid edge gaps), perturbed deterministically by a bounded jitter factor (`0.35..=0.45` of cell spacing).
   - Triangulate each grid cell cleanly into two triangles (alternating or seeded diagonal split) producing a seamless, gap-free tessellation of triangles covering the entire viewport.

3. **Palette & shading:**
   - Derive a cohesive, muted dark-dashboard-friendly multi-stop colour gradient deterministically from `seed` (selecting from a curated set of accessible dark/slate/teal/indigo/amber/emerald palettes or HSL interpolation with bounded lightness so white tile labels remain readable).
   - Assign each triangle's fill colour from its centroid's normalized `(x, y)` coordinates along the gradient plus a small deterministic lightness variance (`±4%`), and match a hairline stroke of the same colour (`stroke-width="1"`) to prevent subpixel seam artifacts.

4. **Output & delivery:**
   - Pure Rust server-side (or static-endpoint `/background/geometric.svg?seed=...`) deterministic SVG output, OR tiny MIT inline SVG/Canvas generator. Server-side pure Rust SVG generation with `Cache-Control: public, max-age=86400` and strict SVG escaping requires zero extra client JS and works under strict CSP (`img-src 'self'`).
   - Strictly deterministic: identical `(seed, width, height)` always yields byte-identical output.
   - Safe against arbitrary `seed` inputs (empty string, 10 KB string, Unicode, HTML/JS metacharacters `"</script><img onerror=...>"`).
