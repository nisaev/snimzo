// SPDX-License-Identifier: MIT
//! Snimzo artwork. Both the SVG and all raster sizes use this 128-unit drawing.
//! The S turns into a crop corner on the left and opens onto a record light.

use std::fmt::Write as _;

const SIZE: f64 = 128.0;
const CORNER: u8 = 31;
const RIM: u8 = 2;
const LIGHT: [u8; 3] = [96, 32, 12];
const CORAL: [u8; 3] = [255, 115, 107];

struct Gradient {
    id: &'static str,
    axis: [u8; 4],
    from: [u8; 3],
    to: [u8; 3],
}

const EDGE: Gradient = Gradient {
    id: "edge",
    axis: [35, 0, 93, 128],
    from: [69, 97, 116],
    to: [23, 38, 60],
};
const PANEL: Gradient = Gradient {
    id: "panel",
    axis: [20, 0, 108, 128],
    from: [30, 52, 72],
    to: [9, 20, 37],
};
const MINT: Gradient = Gradient {
    id: "mint",
    axis: [30, 20, 98, 110],
    from: [149, 255, 228],
    to: [48, 214, 195],
};

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

impl Gradient {
    fn svg(&self) -> String {
        let [x1, y1, x2, y2] = self.axis;
        format!(
            r#"    <linearGradient id="{}" gradientUnits="userSpaceOnUse" x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}">
      <stop stop-color="{}"/>
      <stop offset="1" stop-color="{}"/>
    </linearGradient>"#,
            self.id,
            hex(self.from),
            hex(self.to)
        )
    }

    fn at(&self, x: f64, y: f64) -> [u8; 3] {
        let [x1, y1, x2, y2] = self.axis.map(f64::from);
        let (dx, dy) = (x2 - x1, y2 - y1);
        let t = (((x - x1) * dx + (y - y1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        std::array::from_fn(|i| {
            let a = f64::from(self.from[i]);
            (a + (f64::from(self.to[i]) - a) * t).round() as u8
        })
    }
}

#[derive(Clone, Copy)]
enum Segment {
    Line(u8, u8),
    Curve(u8, u8, u8, u8, u8, u8),
}

use Segment::{Curve, Line};

const START: (u8, u8) = (74, 20);
const RIBBON: &[Segment] = &[
    Curve(76, 20, 77, 22, 76, 24),
    Line(70, 37),
    Curve(69, 39, 68, 40, 65, 40),
    Line(45, 40),
    Curve(40, 40, 37, 42, 37, 46),
    Curve(37, 49, 39, 51, 44, 52),
    Line(87, 60),
    Curve(103, 63, 110, 70, 110, 83),
    Curve(110, 99, 100, 108, 83, 108),
    Line(30, 108),
    Curve(22, 108, 18, 104, 18, 96),
    Line(18, 81),
    Curve(18, 79, 19, 78, 21, 78),
    Line(34, 78),
    Curve(36, 78, 37, 79, 37, 81),
    Line(37, 89),
    Line(83, 89),
    Curve(88, 89, 91, 87, 91, 83),
    Curve(91, 80, 89, 78, 84, 77),
    Line(41, 69),
    Curve(25, 66, 18, 59, 18, 46),
    Curve(18, 29, 28, 20, 45, 20),
];

pub fn svg() -> String {
    let mut path = format!("M{} {}", START.0, START.1);
    for &segment in RIBBON {
        match segment {
            Line(x, y) => write!(path, " L{x} {y}"),
            Curve(a, b, c, d, x, y) => write!(path, " C{a} {b} {c} {d} {x} {y}"),
        }
        .unwrap();
    }
    let [cx, cy, r] = LIGHT;
    let inner = SIZE as u8 - RIM * 2;
    let radius = CORNER - RIM;
    format!(
        r#"<!-- SPDX-License-Identifier: MIT -->
<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512" viewBox="0 0 {SIZE} {SIZE}" role="img" aria-labelledby="title">
  <title id="title">Snimzo</title>
  <defs>
{}
{}
{}
  </defs>
  <rect width="{SIZE}" height="{SIZE}" rx="{CORNER}" fill="url(#edge)"/>
  <rect x="{RIM}" y="{RIM}" width="{inner}" height="{inner}" rx="{radius}" fill="url(#panel)"/>
  <path d="{path} Z" fill="url(#mint)"/>
  <circle cx="{cx}" cy="{cy}" r="{r}" fill="{}"/>
</svg>
"#,
        EDGE.svg(),
        PANEL.svg(),
        MINT.svg(),
        hex(CORAL)
    )
}

// Subdivide each cubic in design coordinates. At 1024 px the longest
// quarter-turn has a chord error smaller than 1/32 of an output pixel.
fn outline() -> Vec<(f64, f64)> {
    let start = (f64::from(START.0), f64::from(START.1));
    let mut points = vec![start];
    for &segment in RIBBON {
        match segment {
            Line(x, y) => points.push((x.into(), y.into())),
            Curve(a, b, c, d, x, y) => {
                let (x0, y0) = *points.last().unwrap();
                for i in 1..=64 {
                    let t = f64::from(i) / 64.0;
                    let u = 1.0 - t;
                    let cubic = |v, p, q, end| {
                        u * u * u * v
                            + 3.0 * u * t * (u * f64::from(p) + t * f64::from(q))
                            + t * t * t * f64::from(end)
                    };
                    points.push((cubic(x0, a, c, x), cubic(y0, b, d, y)));
                }
            }
        }
    }
    points.push(start);
    points
}

/// Straight-alpha RGBA, top row first. Scan-convert at subpixel resolution
/// without allocating a supersampled image. Evaluate linear gradients once
/// per pixel and average only the samples inside the silhouette.
pub fn rgba(side: usize) -> Vec<u8> {
    let grid = match side {
        0..=32 => 32,
        33..=64 => 16,
        65..=128 => 12,
        129..=256 => 8,
        257..=512 => 6,
        _ => 4,
    };
    let scale = (side * grid) as f64 / SIZE;
    let samples = (grid * grid) as u32;
    let vertices = outline();
    let mut cuts = Vec::new();
    let mut row = vec![0u8; side * grid];
    let mut coverage = vec![[0u32; 5]; side];
    let mut image = Vec::with_capacity(side * side * 4);
    let [cx, cy, radius] = LIGHT.map(f64::from);
    for py in 0..side {
        coverage.fill([0; 5]);
        for sub in 0..grid {
            let y = ((py * grid + sub) as f64 + 0.5) / scale;
            row.fill(0);
            let mut paint = |a: f64, b: f64, layer| {
                let edge = |x: f64| ((x * scale - 0.5).ceil() as usize).min(side * grid);
                row[edge(a)..edge(b)].fill(layer);
            };
            let dy = (f64::from(CORNER) - y.min(SIZE - y)).max(0.0);
            for (layer, r) in [(1, CORNER), (2, CORNER - RIM)] {
                let r = f64::from(r);
                if dy < r {
                    let x = f64::from(CORNER) - (r * r - dy * dy).sqrt();
                    paint(x, SIZE - x, layer);
                }
            }
            cuts.clear();
            for pair in vertices.windows(2) {
                let ((x0, y0), (x1, y1)) = (pair[0], pair[1]);
                if (y0 > y) != (y1 > y) {
                    cuts.push(x0 + (y - y0) * (x1 - x0) / (y1 - y0));
                }
            }
            cuts.sort_unstable_by(f64::total_cmp);
            for span in cuts.chunks_exact(2) {
                paint(span[0], span[1], 3);
            }
            let dy = y - cy;
            if dy.abs() < radius {
                let dx = (radius * radius - dy * dy).sqrt();
                paint(cx - dx, cx + dx, 4);
            }
            for (counts, chunk) in coverage.iter_mut().zip(row.chunks_exact(grid)) {
                for &layer in chunk {
                    counts[usize::from(layer)] += 1;
                }
            }
        }
        let y = (py as f64 + 0.5) * SIZE / side as f64;
        for (px, counts) in coverage.iter().enumerate() {
            let visible = samples - counts[0];
            if visible == 0 {
                image.extend([0; 4]);
                continue;
            }
            let x = (px as f64 + 0.5) * SIZE / side as f64;
            let colors = [EDGE.at(x, y), PANEL.at(x, y), MINT.at(x, y), CORAL];
            for channel in 0..3 {
                let sum: u32 = colors
                    .iter()
                    .zip(&counts[1..])
                    .map(|(rgb, &n)| n * u32::from(rgb[channel]))
                    .sum();
                image.push(((sum + visible / 2) / visible) as u8);
            }
            image.push(((255 * visible + samples / 2) / samples) as u8);
        }
    }
    image
}
