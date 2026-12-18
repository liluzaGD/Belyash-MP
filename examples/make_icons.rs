//! Regenerate the PNG and multi-resolution Windows icon from the editable SVGs.
use resvg::usvg;
use std::{fs, io::Write};
use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    icons(false)?;
    icons(true)
}

fn icons(winter: bool) -> Result<(), Box<dyn std::error::Error>> {
    let stem = if winter { "winter" } else { "belyash-mp" };
    let hat = usvg::Tree::from_data(
        include_bytes!("../assets/winter-hat.svg"),
        &usvg::Options::default(),
    )?;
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
        let edge = size as f32;
        let scale = if winter { edge / 142.0 } else { 1.0 };
        let logo = if winter {
            let factor = scale * 100.0 / tree.size().width();
            Transform::from_row(factor, 0., 0., factor, 14.0 * scale, 39.0 * scale)
        } else {
            let factor = edge / tree.size().width();
            Transform::from_scale(factor, factor)
        };
        let mut pixels = Pixmap::new(size, size).unwrap();
        resvg::render(&tree, logo, &mut pixels.as_mut());
        if winter {
            let factor = edge / hat.size().width();
            resvg::render(
                &hat,
                Transform::from_scale(factor, factor),
                &mut pixels.as_mut(),
            );
        }
        let png = pixels.encode_png()?;
        println!(
            "{size}x{size}: {} SVG bytes, {} PNG bytes",
            svg.len(),
            png.len()
        );
        assert_eq!(pixels.pixel(0, 0).unwrap().alpha(), 0);
        assert_eq!(pixels.pixel(size / 2, size / 2).unwrap().alpha(), 255);
        if size == 256 {
            fs::write(format!("assets/{stem}.png"), &png)?;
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
    fs::write(format!("assets/{stem}.ico"), icon)?;
    preview.save_png(if winter {
        "target/winter-preview.png"
    } else {
        "target/icon-preview.png"
    })?;
    Ok(())
}
