//! The tray's icon on Windows and Linux: the dashboard's mark (`ui/public/
//! favicon.svg`, a plate over two layers on a dark rounded square), drawn
//! at the size the platform asks for, with the plate in the state's colour
//! and every part bolder than in the favicon, so the state shows at 16
//! pixels. macOS takes a template image instead (`macos.rs`).

use super::Tone;

/// In the favicon's 512-unit square.
const BACKGROUND: [u8; 3] = [0x0f, 0x11, 0x15];
const BLUE: [u8; 3] = [0x5b, 0x8c, 0xff];

fn colour(tone: Tone) -> [u8; 3] {
    match tone {
        Tone::Ok => [0x3e, 0xcf, 0x8e],
        Tone::Busy => [0xf5, 0xa5, 0x24],
        Tone::Attention => [0xf0, 0x52, 0x4f],
        Tone::Idle => [0x8b, 0x92, 0x9e],
    }
}

/// One shape: how much of the point `(x, y)` (512 units) it covers.
enum Shape {
    /// A rounded square over the whole icon, corner radius.
    Square(f32),
    /// A filled four-cornered plate, its edge widened by `r` and rounded.
    Plate {
        corners: [(f32, f32); 4],
        r: f32,
    },
    /// A line through three points, with round caps and joins of radius `r`.
    Chevron {
        points: [(f32, f32); 3],
        r: f32,
    },
    Dot {
        x: f32,
        y: f32,
        r: f32,
    },
}

impl Shape {
    fn inside(&self, x: f32, y: f32) -> bool {
        match *self {
            Shape::Square(r) => {
                let cx = x.clamp(r, 512.0 - r);
                let cy = y.clamp(r, 512.0 - r);
                (x - cx).powi(2) + (y - cy).powi(2) <= r * r
            }
            Shape::Plate { corners, r } => {
                let edges: [_; 4] = std::array::from_fn(|i| (corners[i], corners[(i + 1) % 4]));
                // Even-odd crossings for the inside, the distance for the edge.
                let mut inside = false;
                for &((x0, y0), (x1, y1)) in &edges {
                    if (y0 > y) != (y1 > y) && x < x0 + (y - y0) / (y1 - y0) * (x1 - x0) {
                        inside = !inside;
                    }
                }
                inside || edges.iter().any(|&(a, b)| near(a, b, x, y, r))
            }
            Shape::Chevron { points, r } => {
                near(points[0], points[1], x, y, r) || near(points[1], points[2], x, y, r)
            }
            Shape::Dot { x: dx, y: dy, r } => (x - dx).powi(2) + (y - dy).powi(2) <= r * r,
        }
    }
}

/// Whether `(x, y)` is within `r` of the segment from `a` to `b`.
fn near(a: (f32, f32), b: (f32, f32), x: f32, y: f32, r: f32) -> bool {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let t = (((x - a.0) * dx + (y - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (x - a.0 - t * dx).powi(2) + (y - a.1 - t * dy).powi(2) <= r * r
}

/// The icon as `size`×`size` pixels, RGBA with straight alpha, rows from
/// the top.
pub fn rgba(size: u32, tone: Tone) -> Vec<u8> {
    let state = colour(tone);
    // Painted in order, each over the last: (shape, colour, opacity).
    let shapes = [
        (Shape::Square(112.0), BACKGROUND, 1.0),
        (
            Shape::Plate {
                corners: [(256.0, 92.0), (416.0, 172.0), (256.0, 252.0), (96.0, 172.0)],
                r: 16.0,
            },
            state,
            1.0,
        ),
        (
            Shape::Chevron {
                points: [(96.0, 252.0), (256.0, 332.0), (416.0, 252.0)],
                r: 26.0,
            },
            BLUE,
            1.0,
        ),
        (
            Shape::Chevron {
                points: [(96.0, 332.0), (256.0, 412.0), (416.0, 332.0)],
                r: 26.0,
            },
            BLUE,
            0.55,
        ),
    ];
    paint(size, &shapes)
}

/// A state's dot alone, `size`×`size` RGBA with straight alpha: the mark
/// before a stack in the menu where the platform shows images (Windows).
pub fn dot(size: u32, tone: Tone) -> Vec<u8> {
    let shape = Shape::Dot {
        x: 256.0,
        y: 256.0,
        r: 150.0,
    };
    paint(size, &[(shape, colour(tone), 1.0)])
}

/// The shapes, each over the last, sampled 4×4 per pixel.
fn paint(size: u32, shapes: &[(Shape, [u8; 3], f32)]) -> Vec<u8> {
    const SAMPLES: u32 = 4;
    let unit = 512.0 / size as f32;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            // Straight colour and alpha, composited per sample, averaged.
            let (mut r, mut g, mut b, mut a) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let x = (px as f32 + (sx as f32 + 0.5) / SAMPLES as f32) * unit;
                    let y = (py as f32 + (sy as f32 + 0.5) / SAMPLES as f32) * unit;
                    let mut c = [0.0f32; 3];
                    let mut alpha = 0.0f32;
                    for (shape, col, op) in shapes {
                        if shape.inside(x, y) {
                            let k = *op;
                            for (ci, &cc) in c.iter_mut().zip(col) {
                                *ci = *ci * (1.0 - k) + cc as f32 * k;
                            }
                            alpha = alpha * (1.0 - k) + k;
                        }
                    }
                    // Premultiplied while summing, so edges do not darken.
                    r += c[0] * alpha;
                    g += c[1] * alpha;
                    b += c[2] * alpha;
                    a += alpha;
                }
            }
            let n = (SAMPLES * SAMPLES) as f32;
            if a > 0.0 {
                out.extend([
                    (r / a).round() as u8,
                    (g / a).round() as u8,
                    (b / a).round() as u8,
                    (a / n * 255.0).round() as u8,
                ]);
            } else {
                out.extend([0, 0, 0, 0]);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(img: &[u8], size: u32, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * size + x) * 4) as usize;
        [img[i], img[i + 1], img[i + 2], img[i + 3]]
    }

    #[test]
    fn a_menu_dot_is_round_and_every_tone_the_same_size() {
        let size = 16;
        let opaque = |t: Tone| dot(size, t).chunks(4).filter(|p| p[3] > 127).count();
        let ok = dot(size, Tone::Ok);
        assert_eq!(pixel(&ok, size, 8, 8), [0x3e, 0xcf, 0x8e, 255]);
        assert_eq!(pixel(&ok, size, 0, 0)[3], 0, "a corner is clear");
        let n = opaque(Tone::Ok);
        for t in [Tone::Idle, Tone::Busy, Tone::Attention] {
            assert_eq!(opaque(t), n, "{t:?}");
        }
    }

    #[test]
    fn the_plate_has_the_states_colour_and_the_corners_are_clear() {
        for size in [16, 22, 32, 48] {
            for tone in [Tone::Idle, Tone::Ok, Tone::Busy, Tone::Attention] {
                let img = rgba(size, tone);
                assert_eq!(img.len(), (size * size * 4) as usize);
                assert_eq!(pixel(&img, size, 0, 0)[3], 0, "corner at {size}");
                // The plate's centre, (256, 172) of 512.
                let p = pixel(&img, size, size / 2, size * 172 / 512);
                assert_eq!(p[..3], colour(tone), "{tone:?} at {size}");
                assert_eq!(p[3], 255);
            }
        }
    }
}
