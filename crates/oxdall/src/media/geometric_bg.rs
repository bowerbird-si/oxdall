//! Independently implemented deterministic geometric background.
use std::fmt::Write as _;

use sha2::{Digest, Sha256};

/// Persisted settings for the geometric dashboard background.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GeometricBgConfig {
    /// Whether to prefer the geometric background over an uploaded image.
    pub enabled: bool,
    /// User-selected seed. Its bytes never appear in SVG output.
    pub seed: String,
}

impl Default for GeometricBgConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            seed: "heimdall".into(),
        }
    }
}

impl GeometricBgConfig {
    /// Render the background if enabled, otherwise leave image selection to the caller.
    #[must_use]
    pub fn render(&self, width: u32, height: u32) -> Option<String> {
        self.enabled
            .then(|| generate_geometric_svg(&self.seed, width, height))
    }
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn jitter(&mut self, spacing: i64) -> i64 {
        // A 40% total jitter window leaves the quad convex at every corner:
        // the dominant components of adjacent edges are >= .6 cells and
        // their transverse components are <= .4 cells.
        (i64::from((self.next() % 401) as u16) - 200) * spacing / 1000
    }
}

const PALETTES: [[[i64; 3]; 3]; 5] = [
    [[16, 24, 37], [35, 51, 72], [52, 70, 91]],
    [[12, 31, 35], [20, 57, 57], [35, 81, 76]],
    [[23, 22, 43], [42, 42, 79], [58, 60, 99]],
    [[34, 24, 24], [64, 43, 34], [91, 62, 42]],
    [[14, 29, 26], [24, 55, 45], [40, 78, 59]],
];

type Point = (i64, i64);

struct Pixels(i64);

impl std::fmt::Display for Pixels {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let n = self.0.unsigned_abs();
        let sign = if self.0 < 0 { "-" } else { "" };
        write!(out, "{sign}{}.{:02}", n / 100, n % 100)
    }
}

fn grid(rng: &mut SplitMix64, w: i64, h: i64, cols: i64, rows: i64) -> Vec<Vec<Point>> {
    (-1..=rows + 1)
        .map(|row| {
            (-1..=cols + 1)
                .map(|col| {
                    (
                        col * w / cols + rng.jitter(w / cols),
                        row * h / rows + rng.jitter(h / rows),
                    )
                })
                .collect()
        })
        .collect()
}

fn shade(points: [Point; 3], palette: [[i64; 3]; 3], w: i64, h: i64, noise: i64) -> [i64; 3] {
    let cx = points.iter().map(|p| p.0).sum::<i64>().clamp(0, 3 * w);
    let cy = points.iter().map(|p| p.1).sum::<i64>().clamp(0, 3 * h);
    let t = cx * 1200 / (3 * w) + cy * 800 / (3 * h);
    let segment = usize::from(t >= 1000);
    let fraction = t - segment as i64 * 1000;
    std::array::from_fn(|i| {
        let start = palette[segment][i];
        let end = palette[segment + 1][i];
        (start + (end - start) * fraction / 1000 + noise).clamp(0, 255)
    })
}

/// Render a deterministic dark SVG tessellation, with dimensions clamped to
/// 320–3840 pixels wide and 240–2160 pixels high.
///
/// The SVG contains only fixed markup and formatted numbers. The seed affects
/// geometry and shading exclusively through SHA-256 and SplitMix64.
#[must_use]
pub fn generate_geometric_svg(seed: &str, width: u32, height: u32) -> String {
    let width = width.clamp(320, 3840);
    let height = height.clamp(240, 2160);
    let mut key = [0; 8];
    key.copy_from_slice(&Sha256::digest(seed.as_bytes())[..8]);
    let mut rng = SplitMix64(u64::from_le_bytes(key));
    let palette = PALETTES[(rng.next() % PALETTES.len() as u64) as usize];
    let (cols, rows) = (i64::from(width.div_ceil(150)), i64::from(height.div_ceil(150)));
    // Fixed-point units make the generated SVG independent of floating-point behavior.
    let (w, h) = (i64::from(width) * 100, i64::from(height) * 100);
    let vertices = grid(&mut rng, w, h, cols, rows);
    let mut svg = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\"><g stroke-width=\"1\" stroke-linejoin=\"round\">"
    );
    for rows in vertices.windows(2) {
        for (upper, lower) in rows[0].windows(2).zip(rows[1].windows(2)) {
            let (a, b, c, d) = (upper[0], upper[1], lower[0], lower[1]);
            let triangles = if rng.next() & 1 == 0 {
                [[a, b, d], [a, d, c]]
            } else {
                [[a, b, c], [b, d, c]]
            };
            for points in triangles {
                let noise = i64::from((rng.next() % 21) as u8) - 10;
                let [r, g, b] = shade(points, palette, w, h, noise);
                let [(x0, y0), (x1, y1), (x2, y2)] = points.map(|(x, y)| (Pixels(x), Pixels(y)));
                let _ = write!(
                    svg,
                    "<polygon points=\"{x0},{y0} {x1},{y1} {x2},{y2}\" fill=\"#{r:02x}{g:02x}{b:02x}\" stroke=\"#{r:02x}{g:02x}{b:02x}\"/>"
                );
            }
        }
    }
    svg.push_str("</g></svg>");
    svg
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use roxmltree::Document;

    #[test]
    fn generator_is_deterministic_and_selects_by_seed() {
        let svg = generate_geometric_svg("seed", 1000, 800);
        assert_eq!(svg, generate_geometric_svg("seed", 1000, 800));
        assert_ne!(svg, generate_geometric_svg("seee", 1000, 800));
        assert_ne!(svg, generate_geometric_svg("seed", 1001, 800));
    }

    #[test]
    fn arbitrary_seeds_do_not_appear_in_markup() {
        for seed in [
            "",
            &"x".repeat(10_240),
            "🫖 Küche 雨",
            "</script><img onerror=1>",
            "\0\u{ffff}",
        ] {
            let svg = generate_geometric_svg(seed, 320, 240);
            let doc = Document::parse(&svg).unwrap();
            assert!(doc.descendants().filter(roxmltree::Node::is_element).all(|n| {
                n.tag_name().namespace() == Some("http://www.w3.org/2000/svg")
                    && matches!(n.tag_name().name(), "svg" | "g" | "polygon")
            }));
            assert!(!svg.contains("script") && !svg.contains("onerror"));
        }
    }

    #[test]
    fn dimensions_clamp_independently() {
        for (input, expected) in [
            ((0, 0), ("320", "240", "0 0 320 240")),
            ((u32::MAX, u32::MAX), ("3840", "2160", "0 0 3840 2160")),
            ((1, 480), ("320", "480", "0 0 320 480")),
            ((960, 50_000), ("960", "2160", "0 0 960 2160")),
        ] {
            let svg = generate_geometric_svg("seed", input.0, input.1);
            let doc = Document::parse(&svg).unwrap();
            let n = doc.root_element();
            assert_eq!(n.attribute("width"), Some(expected.0));
            assert_eq!(n.attribute("height"), Some(expected.1));
            assert_eq!(n.attribute("viewBox"), Some(expected.2));
        }
    }

    #[test]
    fn outward_border_and_positive_triangles_cover_the_viewport() {
        for (w, h) in [(320, 240), (1921, 1079), (3840, 2160)] {
            let w = w * 100;
            let h = h * 100;
            for seed in 0..32_u64 {
                let vertices = grid(&mut SplitMix64(seed), w, h, w / 15000 + 1, h / 15000 + 1);
                assert!(vertices.first().unwrap().iter().all(|p| p.1 < 0));
                assert!(vertices.last().unwrap().iter().all(|p| p.1 > h));
                assert!(
                    vertices
                        .iter()
                        .all(|row| row.first().unwrap().0 < 0 && row.last().unwrap().0 > w)
                );
                for rows in vertices.windows(2) {
                    for (up, low) in rows[0].windows(2).zip(rows[1].windows(2)) {
                        let (a, b, c, d) = (up[0], up[1], low[0], low[1]);
                        for (a, b, c) in [(a, b, d), (a, d, c), (a, b, c), (b, d, c)] {
                            assert!((b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0) > 0);
                        }
                    }
                }
            }
        }
        let svg = generate_geometric_svg("stroke", 385, 256);
        let doc = Document::parse(&svg).unwrap();
        for n in doc.descendants().filter(|n| n.has_tag_name("polygon")) {
            assert_eq!(n.attribute("fill"), n.attribute("stroke"));
            assert_eq!(n.parent_element().unwrap().attribute("stroke-width"), Some("1"));
        }
    }

    #[test]
    fn configuration_disables_rendering_by_default() {
        let mut config = GeometricBgConfig::default();
        assert_eq!(config.seed, "heimdall");
        assert!(config.render(320, 240).is_none());
        config.enabled = true;
        assert_eq!(
            config.render(320, 240).unwrap(),
            generate_geometric_svg("heimdall", 320, 240)
        );
    }
}
