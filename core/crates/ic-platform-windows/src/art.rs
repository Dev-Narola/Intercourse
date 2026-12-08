//! The Intercourse mark, drawn in code so it is crisp at every size: an
//! iOS-style rounded square with two linked rings. Blue when a device is
//! connected, grey when none is.
//!
//! Plain std only: the app's build script includes this file too, to make
//! the .exe icon.

type Rgb = (f32, f32, f32);

fn lerp(a: Rgb, b: Rgb, t: f32) -> Rgb {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t, a.2 + (b.2 - a.2) * t)
}

/// `size`×`size` pixels, top row first, each `0xAARRGGBB` with straight alpha
/// (little-endian bytes B, G, R, A: what Windows bitmaps expect).
pub fn pixels(size: u32, online: bool) -> Vec<u32> {
    let s = size as f32;
    let (top, bottom): (Rgb, Rgb) = if online {
        ((64.0, 156.0, 255.0), (0.0, 110.0, 240.0)) // #409CFF -> #006EF0, the iOS blue family
    } else {
        ((174.0, 174.0, 178.0), (142.0, 142.0, 147.0)) // system grey
    };
    let white: Rgb = (255.0, 255.0, 255.0);
    let half = s / 2.0;
    let radius = s * 0.25;
    let ring_r = s * 0.19;
    let stroke = (s * 0.085).max(1.2);
    let offset = s * 0.12;
    let mut out = Vec::with_capacity((size * size) as usize);
    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            // Rounded square, as a signed distance (inset half a pixel).
            let qx = (fx - half).abs() - (half - 0.5 - radius);
            let qy = (fy - half).abs() - (half - 0.5 - radius);
            let d_box = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius;
            let a_bg = (0.5 - d_box).clamp(0.0, 1.0);
            // Two overlapping rings, side by side.
            let ring = |cx: f32| ((fx - cx).hypot(fy - half) - ring_r).abs() - stroke / 2.0;
            let d_ring = ring(half - offset).min(ring(half + offset));
            let a_ring = (0.5 - d_ring).clamp(0.0, 1.0);
            let (r, g, b) = lerp(lerp(top, bottom, fy / s), white, a_ring);
            let a = (a_bg * 255.0).round() as u32;
            out.push((a << 24) | ((r.round() as u32) << 16) | ((g.round() as u32) << 8) | (b.round() as u32));
        }
    }
    out
}

/// A Windows .ico file with one 32-bit image per size (each at most 256).
pub fn ico_file(sizes: &[u32], online: bool) -> Vec<u8> {
    let images: Vec<Vec<u8>> = sizes.iter().map(|&s| ico_image(s, online)).collect();
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    out.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (&size, img) in sizes.iter().zip(&images) {
        let dim = if size >= 256 { 0 } else { size as u8 };
        out.extend_from_slice(&[dim, dim, 0, 0]);
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        out.extend_from_slice(&(img.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += img.len() as u32;
    }
    for img in images {
        out.extend_from_slice(&img);
    }
    out
}

/// BITMAPINFOHEADER + bottom-up BGRA rows + an all-zero AND mask.
fn ico_image(size: u32, online: bool) -> Vec<u8> {
    let px = pixels(size, online);
    let mask_row = size.div_ceil(32) * 4;
    let mut out = Vec::new();
    for v in [40u32, size, size * 2] {
        out.extend_from_slice(&v.to_le_bytes()); // header size, width, height (colour + mask)
    }
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    for v in [0u32, size * size * 4 + mask_row * size, 0, 0, 0, 0] {
        out.extend_from_slice(&v.to_le_bytes()); // compression, image size, ppm x/y, colours used/important
    }
    for row in px.chunks(size as usize).rev() {
        for p in row {
            out.extend_from_slice(&p.to_le_bytes());
        }
    }
    out.resize(out.len() + (mask_row * size) as usize, 0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_are_transparent_and_centre_is_opaque() {
        for size in [16, 20, 24, 32, 48] {
            for online in [false, true] {
                let px = pixels(size, online);
                assert_eq!(px[0] >> 24, 0, "top-left corner transparent at {size}");
                let centre = px[(size / 2 * size + size / 2) as usize];
                assert_eq!(centre >> 24, 255, "centre opaque at {size}");
            }
        }
    }

    #[test]
    fn ico_layout() {
        let ico = ico_file(&[16, 32], true);
        assert_eq!(&ico[..6], &[0, 0, 1, 0, 2, 0]);
        let first = 40 + 16 * 16 * 4 + 4 * 16;
        let second = 40 + 32 * 32 * 4 + 4 * 32;
        assert_eq!(ico.len(), 6 + 2 * 16 + first + second);
        assert_eq!(ico[6], 16);
        assert_eq!(u32::from_le_bytes(ico[18..22].try_into().unwrap()), 38);
    }
}
