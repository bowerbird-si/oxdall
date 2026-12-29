//! Independently implemented SVG sanitizer.
use roxmltree::{Document, Node, ParsingOptions};
use thiserror::Error;

const SVG: &str = "http://www.w3.org/2000/svg";
const XLINK: &str = "http://www.w3.org/1999/xlink";

/// Limits applied to untrusted SVG before and during sanitization.
#[derive(Clone, Copy, Debug)]
pub struct SvgSanitizerConfig {
    /// Maximum byte length of both the input and canonical output.
    pub max_bytes: usize,
    /// Maximum element nesting, counting the root as depth one.
    pub max_depth: usize,
    /// Maximum number of elements, including discarded elements.
    pub max_elements: usize,
}

impl Default for SvgSanitizerConfig {
    fn default() -> Self {
        Self {
            max_bytes: 512 * 1024,
            max_depth: 64,
            max_elements: 5_000,
        }
    }
}

/// Reasons a document cannot be sanitized.
#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum SvgSanitizerError {
    /// Input or output exceeds the configured byte limit.
    #[error("SVG exceeds the byte limit")]
    Size,
    /// Input is not UTF-8.
    #[error("SVG is not UTF-8")]
    Encoding,
    /// Input is not supported well-formed XML, including any DTD.
    #[error("malformed XML or DTD")]
    Xml,
    /// A processing instruction was present outside the XML declaration.
    #[error("processing instructions are not permitted")]
    ProcessingInstruction,
    /// CDATA appeared outside a retained textual element.
    #[error("CDATA is permitted only inside SVG textual elements")]
    Cdata,
    /// The document element is not SVG.
    #[error("expected an SVG root element")]
    Root,
    /// Element nesting exceeds the configured depth.
    #[error("SVG exceeds the nesting limit")]
    Depth,
    /// There are too many elements in the input.
    #[error("SVG exceeds the element limit")]
    Elements,
}

fn allowed(n: Node<'_, '_>) -> bool {
    let tag = n.tag_name();
    matches!(tag.namespace(), None | Some(SVG))
        && matches!(
            tag.name(),
            "svg"
                | "g"
                | "defs"
                | "symbol"
                | "title"
                | "desc"
                | "path"
                | "circle"
                | "ellipse"
                | "rect"
                | "line"
                | "polyline"
                | "polygon"
                | "linearGradient"
                | "radialGradient"
                | "stop"
                | "clipPath"
                | "mask"
                | "pattern"
                | "use"
                | "text"
                | "tspan"
        )
}

fn allowed_attr(name: &str) -> bool {
    matches!(
        name,
        "id" | "class"
            | "viewBox"
            | "width"
            | "height"
            | "x"
            | "y"
            | "x1"
            | "y1"
            | "x2"
            | "y2"
            | "cx"
            | "cy"
            | "r"
            | "rx"
            | "ry"
            | "d"
            | "points"
            | "fill"
            | "fill-opacity"
            | "fill-rule"
            | "stroke"
            | "stroke-width"
            | "stroke-linecap"
            | "stroke-linejoin"
            | "stroke-miterlimit"
            | "stroke-dasharray"
            | "stroke-dashoffset"
            | "stroke-opacity"
            | "opacity"
            | "transform"
            | "preserveAspectRatio"
            | "version"
            | "offset"
            | "stop-color"
            | "stop-opacity"
            | "gradientUnits"
            | "gradientTransform"
            | "spreadMethod"
            | "clip-path"
            | "clip-rule"
            | "mask"
            | "font-family"
            | "font-size"
            | "font-weight"
            | "text-anchor"
            | "dominant-baseline"
            | "dx"
            | "dy"
    )
}

fn name_start(c: char) -> bool {
    matches!(c, 'A'..='Z' | 'a'..='z' | '_' | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' |
        '\u{F8}'..='\u{2FF}' | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}' |
        '\u{200C}'..='\u{200D}' | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}' |
        '\u{3001}'..='\u{D7FF}' | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}' |
        '\u{10000}'..='\u{EFFFF}')
}

fn xml_id(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(name_start)
        && chars.all(|c| {
            name_start(c)
                || matches!(c, '0'..='9' | '-' | '.' | '\u{B7}' | '\u{300}'..='\u{36F}' |
                '\u{203F}'..='\u{2040}')
        })
}

fn fragment(s: &str) -> bool {
    s.strip_prefix('#').is_some_and(xml_id)
}

fn inert_attr(name: &str, value: &str) -> bool {
    if name == "id" {
        return xml_id(value);
    }
    // CSS comments and escapes are unnecessary in this subset and can hide tokens.
    if value.contains(['\\', '\u{7f}']) || value.contains("/*") || value.contains("*/") {
        return false;
    }
    let folded: String = value
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if [
        "javascript:",
        "vbscript:",
        "data:",
        "file:",
        "http:",
        "https:",
        "//",
        "expression(",
    ]
    .iter()
    .any(|token| folded.contains(token))
    {
        return false;
    }
    let reference = matches!(name, "fill" | "stroke" | "clip-path" | "mask");
    if folded.contains("url(") {
        return reference
            && value
                .strip_prefix("url(")
                .and_then(|v| v.strip_suffix(')'))
                .is_some_and(fragment);
    }
    // Don't let these attributes compute a URL through var(), attr(), etc.
    if reference && value.contains(['(', ')']) {
        return matches!(name, "fill" | "stroke")
            && value.split_once('(').is_some_and(|(function, args)| {
                matches!(function, "rgb" | "rgba" | "hsl" | "hsla")
                    && args.strip_suffix(')').is_some_and(|arg| {
                        arg.bytes()
                            .all(|b| b.is_ascii_digit() || b" .%,+-/\t\n\r".contains(&b))
                    })
            });
    }
    true
}

fn escaped(out: &mut String, s: &str, attr: bool) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if attr => out.push_str("&quot;"),
            '\t' if attr => out.push_str("&#9;"),
            '\n' if attr => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
}

fn xml_char(n: u32) -> bool {
    matches!(n, 9 | 10 | 13 | 0x20..=0xd7ff | 0xe000..=0xfffd | 0x10000..=0x10ffff)
}

fn preflight(input: &str) -> Result<Vec<usize>, SvgSanitizerError> {
    use SvgSanitizerError as E;
    if input.chars().any(|c| !xml_char(u32::from(c))) {
        return Err(E::Xml);
    }
    let mut cdata_positions = Vec::new();
    let mut skip_until = 0;
    for (pos, _) in input.match_indices(['<', '&']) {
        if pos < skip_until {
            continue;
        }
        let rest = &input[pos..];
        if rest.starts_with("<!DOCTYPE") || rest.starts_with("<!ENTITY") {
            return Err(E::Xml);
        }
        // Literal '<' is not legal in XML attributes. Skip the constructs
        // where it isn't a markup token. CDATA context is checked after parsing.
        if let Some((body, end, cdata)) = [
            ("<!--", "-->", false),
            ("<?", "?>", false),
            ("<![CDATA[", "]]>", true),
        ]
        .into_iter()
        .find_map(|(start, end, cdata)| rest.strip_prefix(start).map(|body| (body, end, cdata)))
        {
            skip_until = pos + (rest.len() - body.len()) + body.find(end).ok_or(E::Xml)? + end.len();
            if cdata {
                cdata_positions.push(pos);
            }
        } else if let Some(reference) = rest.strip_prefix("&#") {
            // Validate numeric references before the parser can normalize any
            // invalid Unicode scalar to U+FFFD.
            let (digits, radix) = reference.strip_prefix('x').map_or((reference, 10), |s| (s, 16));
            let (digits, _) = digits.split_once(';').ok_or(E::Xml)?;
            if digits.is_empty()
                || !digits.chars().all(|c| c.is_digit(radix))
                || !u32::from_str_radix(digits, radix).is_ok_and(xml_char)
            {
                return Err(E::Xml);
            }
        }
    }
    Ok(cdata_positions)
}

/// Sanitize an SVG document using a strict namespace, element and attribute allowlist.
///
/// Unsupported subtrees and attributes are removed. A document-level violation,
/// such as invalid XML, an invalid root, or excessive nesting, returns an error.
pub fn sanitize_svg(input: &[u8], cfg: &SvgSanitizerConfig) -> Result<String, SvgSanitizerError> {
    use SvgSanitizerError as E;
    if input.len() > cfg.max_bytes {
        return Err(E::Size);
    }
    let input = std::str::from_utf8(input).map_err(|_| E::Encoding)?;
    if !crate::within_xml_namespace_limit(input) {
        return Err(E::Xml);
    }
    let mut pending = preflight(input)?.into_iter().peekable();
    let doc = Document::parse_with_options(
        input,
        ParsingOptions {
            allow_dtd: false,
            ..ParsingOptions::default()
        },
    )
    .map_err(|_| E::Xml)?;
    let root = doc.root_element();
    if !allowed(root) || root.tag_name().name() != "svg" {
        return Err(E::Root);
    }
    // Walk the flat parser representation in document order, independently of
    // output filtering, so hidden subtrees cannot evade the input limits.
    let mut parents: Vec<(Node<'_, '_>, bool)> = Vec::new();
    let mut count = 0;
    for node in doc.descendants() {
        if node.is_pi() {
            return Err(E::ProcessingInstruction);
        }
        if !node.is_element() {
            continue;
        }
        count += 1;
        if count > cfg.max_elements {
            return Err(E::Elements);
        }
        let start = node.range().start;
        while let Some(&(parent, kept)) = parents.last() {
            let end = parent.range().end;
            while pending.peek().is_some_and(|p| *p < start.min(end)) {
                if !kept || !matches!(parent.tag_name().name(), "title" | "desc" | "text" | "tspan") {
                    return Err(E::Cdata);
                }
                pending.next();
            }
            if start < end {
                break;
            }
            parents.pop();
        }
        if parents.len() >= cfg.max_depth {
            return Err(E::Depth);
        }
        let kept = allowed(node) && parents.last().is_none_or(|&(_, kept)| kept);
        parents.push((node, kept));
    }
    while let Some((parent, kept)) = parents.pop() {
        while pending.peek().is_some_and(|p| *p < parent.range().end) {
            if !kept || !matches!(parent.tag_name().name(), "title" | "desc" | "text" | "tspan") {
                return Err(E::Cdata);
            }
            pending.next();
        }
    }

    let mut out = String::new();
    let mut stack = vec![(root, false)];
    while let Some((node, closing)) = stack.pop() {
        if node.is_text() {
            escaped(&mut out, node.text().unwrap_or_default(), false);
        } else if node.is_element() && allowed(node) {
            let name = node.tag_name().name();
            if closing {
                out.push_str("</");
                out.push_str(name);
                out.push('>');
            } else {
                out.push('<');
                out.push_str(name);
                if node == root {
                    out.push_str(" xmlns=\"");
                    out.push_str(SVG);
                    out.push('"');
                }
                let mut attrs: Vec<_> = node
                    .attributes()
                    .filter(|a| {
                        a.namespace().is_none() && allowed_attr(a.name()) && inert_attr(a.name(), a.value())
                    })
                    .map(|a| (a.name(), a.value()))
                    .collect();
                if matches!(name, "use" | "linearGradient" | "radialGradient") {
                    let href = node.attribute("href").or_else(|| node.attribute((XLINK, "href")));
                    if let Some(value) = href.filter(|value| fragment(value)) {
                        attrs.push(("href", value));
                    }
                }
                attrs.sort_unstable_by_key(|&(key, _)| key);
                for (key, value) in attrs {
                    out.push(' ');
                    out.push_str(key);
                    out.push_str("=\"");
                    escaped(&mut out, value, true);
                    out.push('"');
                }
                out.push('>');
                stack.push((node, true));
                stack.extend(node.children().rev().map(|child| (child, false)));
            }
        }
        if out.len() > cfg.max_bytes {
            return Err(E::Size);
        }
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn limit_xml_namespace_declarations() {
        let declarations = (0..256)
            .map(|i| format!(" xmlns:p{i}='urn:{i}'"))
            .collect::<String>();
        assert!(sanitize(&format!("<svg{declarations}/>")).is_ok());
        assert_eq!(
            sanitize(&format!("<svg{declarations} xmlns:q='q'/>")),
            Err(SvgSanitizerError::Xml)
        );
    }

    fn sanitize(s: &str) -> Result<String, SvgSanitizerError> {
        sanitize_svg(s.as_bytes(), &SvgSanitizerConfig::default())
    }

    #[test]
    fn icons_preserve_graphics_and_fragment_references() {
        let out = sanitize(
            r##"<?xml version="1.0"?>
          <svg width="32" viewBox="0 0 32 32" xmlns:xlink="http://www.w3.org/1999/xlink">
            <title>R&amp;D "examples"</title><desc><![CDATA[<this> & that]]></desc>
            <defs><linearGradient id="tę"><stop offset="0" stop-color="#fff"/></linearGradient>
              <clipPath id="clip"><circle r="2"/></clipPath><symbol id="icon"><path d="M0 0 L2 2"/></symbol>
            </defs>
            <g fill="url(#tę)" stroke="rgb(10 20 30 / 50%)" clip-path="url(#clip)">
              <!-- not kept --><use xlink:href="#icon"/><text dx="1"><tspan>Hi</tspan></text>
            </g>
          </svg>"##,
        )
        .unwrap();
        assert!(out.contains(r#"viewBox="0 0 32 32" width="32""#));
        assert!(out.contains(r#"fill="url(#tę)""#));
        assert!(out.contains(r##"<use href="#icon"></use>"##));
        assert!(out.contains("<desc>&lt;this&gt; &amp; that</desc>"));
        assert!(!out.contains("xlink") && !out.contains("<!--"));
        assert_eq!(sanitize(&out).unwrap(), out);
    }

    #[test]
    fn namespace_normalization_and_text_are_idempotent() {
        let out = sanitize(
            r#"<s:svg xmlns:s="http://www.w3.org/2000/svg"><s:text
            class="quoted &quot; value &#10; &#9; &#13;">x&#13;y</s:text></s:svg>"#,
        )
        .unwrap();
        assert!(out.contains("quoted &quot; value &#10; &#9; &#13;"));
        assert!(out.contains("x&#13;y"));
        assert_eq!(sanitize(&out).unwrap(), out);
    }

    #[test]
    fn limits_include_hidden_nodes_and_output() {
        let mut cfg = SvgSanitizerConfig {
            max_bytes: 4096,
            max_depth: 2,
            max_elements: 4,
        };
        assert_eq!(
            sanitize_svg(b"<svg><ignored><script/></ignored></svg>", &cfg),
            Err(SvgSanitizerError::Depth)
        );
        assert_eq!(
            sanitize_svg(b"<svg><ignored/><g/><g/><g/></svg>", &cfg),
            Err(SvgSanitizerError::Elements)
        );
        assert!(sanitize_svg(b"<svg><g/><g/><g/></svg>", &cfg).is_ok());
        cfg.max_bytes = 12;
        assert_eq!(sanitize_svg(b"<svg/>", &cfg), Err(SvgSanitizerError::Size));
        assert_eq!(
            sanitize_svg(b"<svg>too large</svg>", &cfg),
            Err(SvgSanitizerError::Size)
        );
        cfg.max_bytes = 100;
        cfg.max_depth = 0;
        assert_eq!(sanitize_svg(b"<svg/>", &cfg), Err(SvgSanitizerError::Depth));
    }

    #[test]
    fn document_attacks_are_errors() {
        let attacks: &[&[u8]] = &[
            b"<svg>\0</svg>",
            b"<svg>\xff</svg>",
            b"<svg>&#0;</svg>",
            b"<svg>&#xD800;</svg>",
            b"<svg><scr<!-- split -->ipt/></svg>",
            b"<svg on<!-- split -->load='alert(1)'/>",
            b"<svg><g></svg>",
            b"<svg/><svg/>",
            b"<svg xmlns='https://invalid.test'/>",
            b"<SVG/>",
            b"<x:svg/>",
            b"<!DOCTYPE svg SYSTEM 'file:///etc/passwd'><svg/>",
            b"<!DOCTYPE svg [<!ENTITY x SYSTEM 'https://invalid.test'>]><svg>&x;</svg>",
            b"<!DOCTYPE svg [<!ENTITY a 'ha'><!ENTITY b '&a;&a;'><!ENTITY c '&b;&b;&b;'>]><svg>&c;</svg>",
            b"<!ENTITY bomb 'x'><svg/>",
            b"<svg>&undeclared;</svg>",
            b"<?xml-stylesheet href='https://invalid.test' type='text/xsl'?><svg/>",
            b"<svg><?namespace dangerous?></svg>",
            b"<svg><script><![CDATA[alert(1)]]></script></svg>",
            b"<svg><foreignObject><title><![CDATA[<img>]]></title></foreignObject></svg>",
        ];
        for &input in attacks {
            assert!(
                sanitize_svg(input, &SvgSanitizerConfig::default()).is_err(),
                "{input:?}"
            );
        }
    }

    #[test]
    fn active_markup_and_obfuscated_references_are_stripped() {
        let attacks = [
            "<script>alert(1)</script>",
            "<ScRiPt><text>hidden</text></ScRiPt>",
            "<SCRIPT/>",
            "<s:script xmlns:s='http://www.w3.org/2000/svg'/>",
            "<foreignObject><svg><text>hidden</text></svg></foreignObject>",
            "<h:rect xmlns:h='http://www.w3.org/1999/xhtml'/>",
            "<g xmlns='urn:unknown'><title>hidden</title></g>",
            "<use href='data:image/svg+xml,bad'/>",
            "<use href='JaVaScRiPt:alert(1)'/>",
            "<use href='java&#13;script:alert(1)'/>",
            "<use href='java&#x09;script:alert(1)'/>",
            "<use href='&#106;avascript:alert(1)'/>",
            "<use href='https://evil.test/#id'/>",
            "<use href='//evil.test/x.svg#id'/>",
            "<use href='file:///tmp/x.svg#id'/>",
            "<use href='vbscript:bad'/>",
            "<use href='#0'/>",
            "<use href='#valid%20id'/>",
            "<use href='#valid id'/>",
            "<use href='#id' xml:base='https://evil.test/'/>",
            "<use xmlns:x='urn:fake' x:href='https://evil.test/'/>",
            "<animate attributeName='href' to='javascript:alert(1)'/>",
            "<animateTransform/>",
            "<set/>",
            "<style>g { fill: url(https://evil.test) }</style>",
            "<a href='https://evil.test'><text>hidden</text></a>",
            "<image href='https://evil.test'/>",
            "<feImage/>",
            "<filter/>",
            "<rect onload='alert(1)'/>",
            "<rect oNlOaD='alert(1)'/>",
            "<rect xmlns:x='urn:fake' x:onload='alert(1)'/>",
            "<rect style='fill:url(https://evil.test)'/>",
            "<rect fill='url(https://evil.test)'/>",
            "<rect fill='&#117;rl(//evil.test)'/>",
            "<rect stroke='URL(//evil.test)'/>",
            "<rect mask='url(data:image/svg+xml,evil)'/>",
            "<rect clip-path='url( #id ) url(//evil.test)'/>",
            "<rect fill='u/**/rl(https://evil.test)'/>",
            "<rect fill='u\\72 l(//evil.test)'/>",
            "<rect fill='var(--evil)'/>",
            "<rect fill='url(#valid) red'/>",
            "<rect font-family='expr&#x09;ession(alert(1))'/>",
            "<rect class='external url(https://evil.test)'/>",
        ];
        for input in attacks {
            let out = sanitize(&format!("<svg>{input}</svg>")).unwrap();
            let doc = Document::parse(&out).unwrap();
            let root = doc.root_element();
            for node in root.children().filter(Node::is_element) {
                assert!(matches!(node.tag_name().name(), "rect" | "use"), "{input}");
                for attr in node.attributes() {
                    assert_eq!((attr.name(), attr.value()), ("href", "#id"), "{input}");
                }
            }
            assert!(!out.contains("hidden"), "{input}");
            assert_eq!(sanitize(&out).unwrap(), out, "{input}");
        }
    }

    #[test]
    fn arbitrary_bytes_do_not_panic() {
        let mut state = 42_u32;
        for len in 0..1024 {
            let bytes: Vec<_> = (0..len)
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    state as u8
                })
                .collect();
            let _ = sanitize_svg(&bytes, &SvgSanitizerConfig::default());
        }
    }
}
