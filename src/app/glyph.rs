//! Small symbols drawn here: no installed font is certain to have them. Drawn
//! into images, not on a canvas, which the software renderer loses on redraws.

use crate::ui;
use iced::{widget::image, Color, Element};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Glyph {
    /// Close and clear.
    Cross,
    /// A chosen chip.
    Check,
}

/// Image pixels per side; enough for twice the size shown.
const PIXELS: u32 = 32;
/// Half the line width, as a share of the side.
const HALF_WIDTH: f32 = 0.075;

impl Glyph {
    /// The strokes, in a square of side 1.
    fn strokes(self) -> &'static [&'static [(f32, f32)]] {
        match self {
            Glyph::Cross => &[&[(0.15, 0.15), (0.85, 0.85)], &[(0.85, 0.15), (0.15, 0.85)]],
            Glyph::Check => &[&[(0.1, 0.55), (0.4, 0.82), (0.9, 0.2)]],
        }
    }

    /// RGBA pixels of the glyph in `color`, with smooth edges.
    fn pixels(self, color: Color) -> Vec<u8> {
        let [r, g, b, a] = color.into_rgba8();
        let side = PIXELS as f32;
        (0..PIXELS * PIXELS)
            .flat_map(|i| {
                let point = (
                    ((i % PIXELS) as f32 + 0.5) / side,
                    ((i / PIXELS) as f32 + 0.5) / side,
                );
                let distance = self
                    .strokes()
                    .iter()
                    .flat_map(|line| line.windows(2))
                    .map(|ends| distance(point, ends[0], ends[1]))
                    .fold(f32::MAX, f32::min);
                let covered = ((HALF_WIDTH - distance) * side + 0.5).clamp(0.0, 1.0);
                [r, g, b, (covered * f32::from(a)) as u8]
            })
            .collect()
    }
}

/// Distance from `p` to the segment `a`-`b`.
fn distance(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let along = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    (p.0 - a.0 - along * dx).hypot(p.1 - a.1 - along * dy)
}

/// `glyph` in a square of `size`.
pub(super) fn glyph<'a, M: 'a>(glyph: Glyph, size: u16) -> Element<'a, M> {
    static CROSS: OnceLock<image::Handle> = OnceLock::new();
    static CHECK: OnceLock<image::Handle> = OnceLock::new();
    let (cached, color) = match glyph {
        Glyph::Cross => (&CROSS, ui::SECONDARY),
        Glyph::Check => (&CHECK, ui::TEXT),
    };
    let handle =
        cached.get_or_init(|| image::Handle::from_rgba(PIXELS, PIXELS, glyph.pixels(color)));
    image(handle.clone()).width(size).height(size).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyphs_have_visible_strokes_on_a_clear_ground() {
        for glyph in [Glyph::Cross, Glyph::Check] {
            let pixels = glyph.pixels(Color::WHITE);
            let alpha = |x: u32, y: u32| pixels[((y * PIXELS + x) * 4 + 3) as usize];
            assert_eq!(pixels.len() as u32, PIXELS * PIXELS * 4);
            assert_eq!(alpha(PIXELS / 2, 0), 0, "{glyph:?} ground");
            let solid = pixels.chunks(4).filter(|p| p[3] == 255).count();
            assert!(solid > 40, "{glyph:?}: {solid}");
        }
    }
}
