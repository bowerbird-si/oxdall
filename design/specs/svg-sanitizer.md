# Behaviour specification for an independent implementation: allowlist SVG sanitizer

**Purpose:** Define observable behaviour for Oxdall's internal SVG sanitizer without referencing or deriving from any GPL/LGPL sanitizer implementation. A fresh implementer who has never read `enshrined/svg-sanitize` or any copyleft SVG sanitizer implements this specification in pure Rust (`#![forbid(unsafe_code)]`).

## Requirements

1. **Input & size bounds:**
   - Accept UTF-8 XML bytes up to a configurable maximum input size (default: 512 KiB) and maximum XML nesting depth (default: 64) and maximum element count (default: 5,000).
   - Reject malformed XML, DOCTYPE declarations (`<!DOCTYPE ...>`), XML entity declarations (`<!ENTITY ...>`), processing instructions (`<?...?>` other than optional `<?xml ...?>`), CDATA sections inside unsafe contexts, and inputs exceeding limits with a typed `#[non_exhaustive]` error.
   - Require the root element to be `<svg>` (in the SVG namespace `http://www.w3.org/2000/svg` or unprefixed).

2. **Strict element allowlist (strip disallowed elements and their subtrees):**
   - Allowed structural & graphical elements ONLY: `svg`, `g`, `defs`, `symbol`, `title`, `desc`, `path`, `circle`, `ellipse`, `rect`, `line`, `polyline`, `polygon`, `linearGradient`, `radialGradient`, `stop`, `clipPath`, `mask`, `pattern`, `use`, `text`, `tspan`.
   - Explicitly FORBIDDEN (strip entire element + children): `script`, `foreignObject`, `iframe`, `object`, `embed`, `applet`, `audio`, `video`, `image`, `animate`, `animateTransform`, `animateMotion`, `set`, `mpath`, `handler`, `listener`, `style`, `a`, `feImage`, `filter`, and any HTML or unknown namespace elements.

3. **Strict attribute allowlist (drop any unlisted attribute):**
   - Drop ALL event-handler attributes (`on*`, case-insensitive) and `style` attributes.
   - Allow presentation and geometry attributes: `id`, `class`, `viewBox`, `width`, `height`, `x`, `y`, `x1`, `y1`, `x2`, `y2`, `cx`, `cy`, `r`, `rx`, `ry`, `d`, `points`, `fill`, `fill-opacity`, `fill-rule`, `stroke`, `stroke-width`, `stroke-linecap`, `stroke-linejoin`, `stroke-miterlimit`, `stroke-dasharray`, `stroke-dashoffset`, `stroke-opacity`, `opacity`, `transform`, `preserveAspectRatio`, `xmlns`, `version`, `offset`, `stop-color`, `stop-opacity`, `gradientUnits`, `gradientTransform`, `spreadMethod`, `clip-path`, `clip-rule`, `mask`, `font-family`, `font-size`, `font-weight`, `text-anchor`, `dominant-baseline`, `dx`, `dy`.
   - **Reference attributes (`href`, `xlink:href` on `<use>` / gradients; `fill`/`stroke`/`clip-path`/`mask` `url(...)` values):**
     - Permit ONLY same-document fragment references matching `#<valid-xml-id>` (or `url(#<valid-xml-id>)`).
     - Reject any external URI, `http://`, `https://`, `data:`, `javascript:`, `vbscript:`, `file:`, protocol-relative `//`, or whitespace/control-character obfuscated schemes.
   - Reject `expression(...)`, `javascript:`, or external `url(...)` in any attribute value.

4. **Output format:**
   - Emit canonical, well-formed UTF-8 SVG XML with properly XML-escaped attribute values and text nodes (no comments, no raw passthrough of original input bytes).
   - Deterministic output for identical inputs; idempotent (`sanitize(sanitize(x)) == sanitize(x)`).

5. **Security & fuzzing contract:**
   - Must never panic on arbitrary byte sequences (fuzz-tested with `libFuzzer` / `cargo-fuzz`).
   - Must neutralize nested/obfuscated XSS vectors (uppercase/mixed-case tags, namespace prefixes, null bytes, XML comments splitting tokens, billion-laughs entity expansion, `<use href="data:...">`, `<foreignObject>`).
