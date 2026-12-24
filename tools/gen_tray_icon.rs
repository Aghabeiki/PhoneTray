use image::{Rgba, RgbaImage};
use std::{env, error::Error, path::Path};

fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args.len() != 1 {
        return Err("usage: gen-tray-icon OUTPUT.png".into());
    }
    let path = Path::new(&args[0]);
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    // PNG encodes RGBA bytes (the equivalent of an ARGB8888 bitmap).
    let mut icon = RgbaImage::new(64, 64);
    for y in 4..60 {
        for x in 17..47 {
            let color = if (21..43).contains(&x) && (11..51).contains(&y) {
                [70, 160, 210, 255]
            } else if (29..35).contains(&x) && (54..57).contains(&y) {
                [240, 240, 240, 255]
            } else {
                [35, 45, 55, 255]
            };
            icon.put_pixel(x, y, Rgba(color));
        }
    }
    icon.save_with_format(path, image::ImageFormat::Png)?;
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
