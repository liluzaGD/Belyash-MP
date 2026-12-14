//! Regenerate the PNG and multi-resolution Windows icon from the editable SVGs.
use resvg::usvg;
use std::{fs, io::Write};
use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let sizes = [16u32, 20, 24, 32, 40, 48, 64, 96, 128, 256];
    let mut icon = vec![0, 0, 1, 0, sizes.len() as u8, 0];
    let mut images = Vec::new();
    let mut preview = Pixmap::new(860, 544).unwrap();
    let mut x = 10;
    for (i, color) in [Color::WHITE, Color::from_rgba8(21, 21, 26, 255)]
        .into_iter()
        .enumerate()
    {
        preview.fill_rect(
            tiny_skia::Rect::from_xywh(0., (i * 272) as f32, 860., 272.).unwrap(),
            &tiny_skia::Paint {
                shader: tiny_skia::Shader::SolidColor(color),
                ..Default::default()
            },
            Transform::identity(),
            None,
        );
    }
    for size in sizes {
        let path = if size <= 24 {
            "assets/belyash-mp-small.svg"
        } else {
            "assets/belyash-mp.svg"
        };
        let svg = fs::read(path)?;
        let tree = usvg::Tree::from_data(&svg, &usvg::Options::default())?;
        let scale = size as f32 / tree.size().width();
        let mut pixels = Pixmap::new(size, size).unwrap();
        resvg::render(
            &tree,
            Transform::from_scale(scale, scale),
            &mut pixels.as_mut(),
        );
        let png = pixels.encode_png()?;
        println!(
            "{size}x{size}: {} SVG bytes, {} PNG bytes",
            svg.len(),
            png.len()
        );
        assert_eq!(pixels.pixel(0, 0).unwrap().alpha(), 0);
        assert_eq!(pixels.pixel(size / 2, size / 2).unwrap().alpha(), 255);
        if size == 256 {
            fs::write("assets/belyash-mp.png", &png)?;
        }
        for y in [136, 408] {
            preview.draw_pixmap(
                x,
                y - size as i32 / 2,
                pixels.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        }
        x += size as i32 + 12;
        // ICONDIRENTRY uses zero to encode the 256px variant.
        icon.extend_from_slice(&[size as u8, size as u8, 0, 0, 1, 0, 32, 0]);
        icon.write_all(&(png.len() as u32).to_le_bytes())?;
        let offset = 6 + 16 * sizes.len() + images.len();
        icon.write_all(&(offset as u32).to_le_bytes())?;
        images.extend_from_slice(&png);
    }
    icon.extend_from_slice(&images);
    fs::write("assets/belyash-mp.ico", icon)?;
    preview.save_png("target/icon-preview.png")?;
    Ok(())
}
