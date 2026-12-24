//! App icon preparation. PNG validation and the circular alpha mask run once,
//! off the UI thread, when a catalog is loaded; the UI only wraps the ready
//! RGBA pixels in a handle.

use crate::model::ICON_SIZE_PX;

/// A decoded, circle-masked RGBA icon, ready for the GUI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedIcon {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Decode `png` once, require the protocol icon size, and cut it to a circle
/// with an anti-aliased edge. `None` if it is not a valid icon (the app then
/// shows the generic tile).
pub fn prepare_icon(png: &[u8]) -> Option<PreparedIcon> {
    let (width, height, rgba) = circle_masked_rgba(png)?;
    (width == ICON_SIZE_PX && height == ICON_SIZE_PX).then_some(PreparedIcon {
        width,
        height,
        rgba,
    })
}

pub(crate) fn circle_masked_rgba(png: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let rgba = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .ok()?
        .to_rgba8();
    let (width, height) = rgba.dimensions();
    let mut pixels = rgba.into_raw();
    let radius = width.min(height) as f32 / 2.0;
    let (cx, cy) = (width as f32 / 2.0, height as f32 / 2.0);
    for y in 0..height {
        for x in 0..width {
            let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            // 1 inside, 0 outside, a one-pixel ramp across the edge.
            let coverage = (radius - (dx * dx + dy * dy).sqrt() + 0.5).clamp(0.0, 1.0);
            let alpha = &mut pixels[((y * width + x) * 4 + 3) as usize];
            *alpha = (*alpha as f32 * coverage).round() as u8;
        }
    }
    Some((width, height, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opaque_png(size: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(size, size, image::Rgba([200, 30, 30, 255]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn corners_become_transparent_and_center_stays_opaque() {
        let icon = prepare_icon(&opaque_png(96)).expect("decodes");
        let (w, px) = (icon.width, icon.rgba);
        assert_eq!((icon.width, icon.height), (96, 96));
        let alpha = |x: u32, y: u32| px[((y * w + x) * 4 + 3) as usize];
        for (x, y) in [(0, 0), (95, 0), (0, 95), (95, 95), (5, 5)] {
            assert_eq!(alpha(x, y), 0, "corner ({x},{y}) must be cut");
        }
        assert_eq!(alpha(48, 48), 255);
        assert!(alpha(48, 1) > 200 && alpha(1, 48) > 200);
        assert_eq!(&px[((48 * w + 48) * 4) as usize..][..3], &[200, 30, 30]);
    }

    #[test]
    fn undecodable_or_wrong_size_icon_is_none() {
        assert!(prepare_icon(b"not a png").is_none());
        assert!(prepare_icon(&opaque_png(48)).is_none());
    }
}
