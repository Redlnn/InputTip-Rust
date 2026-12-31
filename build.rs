use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn generate_ico_bytes(size: u32) -> Vec<u8> {
    // Build a clean 32-bit BGRA BMP-encoded single-image ICO (Fluent/Win8 rounded tile with "T" / cursor glyph)
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    let s = size as f32;
    let radius = s * 0.22;
    let pad = s * 0.06;

    for y in 0..size {
        for x in 0..size {
            let fx = x as f32 + 0.5;
            // BMP in ICO is bottom-up
            let fy = (size - 1 - y) as f32 + 0.5;

            // Signed distance to rounded box
            let half = s * 0.5 - pad - radius;
            let dx = (fx - s * 0.5).abs() - half;
            let dy = (fy - s * 0.5).abs() - half;
            let dist = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt() + dx.min(0.0).max(dy.min(0.0)) - radius;
            let bg_alpha = (0.5 - dist).clamp(0.0, 1.0);

            if bg_alpha > 0.0 {
                // Subtle gradient: Win8 / Fluent cyan-blue (#0078D4 -> #005A9E)
                let t = (fy / s).clamp(0.0, 1.0);
                let mut r = (0.0 * (1.0 - t) + 16.0 * t) as f32;
                let mut g = (132.0 * (1.0 - t) + 98.0 * t) as f32;
                let mut b = (224.0 * (1.0 - t) + 186.0 * t) as f32;

                // Crisp white I-beam caret + indicator dot inside tile
                let caret_x = s * 0.36;
                let stem_w = (s * 0.055).max(1.4);
                let serif_w = s * 0.14;
                let top_y = s * 0.24;
                let bot_y = s * 0.76;

                let in_stem = (fx - caret_x).abs() <= stem_w && fy >= top_y && fy <= bot_y;
                let in_top_serif = (fx - caret_x).abs() <= serif_w && (fy - top_y).abs() <= stem_w * 0.85;
                let in_bot_serif = (fx - caret_x).abs() <= serif_w && (fy - bot_y).abs() <= stem_w * 0.85;

                // Small floating square badge next to caret (symbolizing Win8 floating IME badge)
                let badge_cx = s * 0.66;
                let badge_cy = s * 0.44;
                let badge_half = s * 0.14;
                let bdx = (fx - badge_cx).abs() - (badge_half - s * 0.04);
                let bdy = (fy - badge_cy).abs() - (badge_half - s * 0.04);
                let bdist = (bdx.max(0.0).powi(2) + bdy.max(0.0).powi(2)).sqrt()
                    + bdx.min(0.0).max(bdy.min(0.0))
                    - s * 0.04;
                let fg_alpha = if in_stem || in_top_serif || in_bot_serif {
                    1.0f32
                } else {
                    (0.5 - bdist).clamp(0.0, 1.0)
                };

                if fg_alpha > 0.0 {
                    r = r * (1.0 - fg_alpha) + 255.0 * fg_alpha;
                    g = g * (1.0 - fg_alpha) + 255.0 * fg_alpha;
                    b = b * (1.0 - fg_alpha) + 255.0 * fg_alpha;
                }

                let idx = ((y * size + x) * 4) as usize;
                let a = (bg_alpha * 255.0).round() as u8;
                pixels[idx] = b.round().clamp(0.0, 255.0) as u8;
                pixels[idx + 1] = g.round().clamp(0.0, 255.0) as u8;
                pixels[idx + 2] = r.round().clamp(0.0, 255.0) as u8;
                pixels[idx + 3] = a;
            }
        }
    }

    let and_row_bytes = ((size + 31) / 32) * 4;
    let and_mask = vec![0u8; (and_row_bytes * size) as usize];
    let dib_size = 40 + pixels.len() + and_mask.len();

    let mut ico = Vec::with_capacity(22 + dib_size);
    // ICONDIR
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type = 1 (ICO)
    ico.extend_from_slice(&1u16.to_le_bytes()); // count = 1
    // ICONDIRENTRY
    ico.push(if size >= 256 { 0 } else { size as u8 });
    ico.push(if size >= 256 { 0 } else { size as u8 });
    ico.push(0); // palette
    ico.push(0); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // planes
    ico.extend_from_slice(&32u16.to_le_bytes()); // bpp
    ico.extend_from_slice(&(dib_size as u32).to_le_bytes());
    ico.extend_from_slice(&22u32.to_le_bytes()); // offset

    // BITMAPINFOHEADER
    ico.extend_from_slice(&40u32.to_le_bytes());
    ico.extend_from_slice(&(size as i32).to_le_bytes());
    ico.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    ico.extend_from_slice(&1u16.to_le_bytes());
    ico.extend_from_slice(&32u16.to_le_bytes());
    ico.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    ico.extend_from_slice(&(pixels.len() as u32).to_le_bytes());
    ico.extend_from_slice(&0i32.to_le_bytes());
    ico.extend_from_slice(&0i32.to_le_bytes());
    ico.extend_from_slice(&0u32.to_le_bytes());
    ico.extend_from_slice(&0u32.to_le_bytes());

    ico.extend_from_slice(&pixels);
    ico.extend_from_slice(&and_mask);
    ico
}

fn main() {
    println!("cargo:rerun-if-changed=assets/app.manifest");
    println!("cargo:rerun-if-changed=build.rs");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));

    let ico_path = out_dir.join("app.ico");
    fs::write(&ico_path, generate_ico_bytes(64)).expect("write app.ico");

    let manifest_path = manifest_dir.join("assets").join("app.manifest");
    let rc_path = out_dir.join("app.rc");
    let obj_path = out_dir.join("app_res.o");

    let ico_escaped = ico_path.to_string_lossy().replace('\\', "/");
    let manifest_escaped = manifest_path.to_string_lossy().replace('\\', "/");

    let rc_content = format!(
        "1 ICON \"{ico}\"\n1 24 \"{manifest}\"\n",
        ico = ico_escaped,
        manifest = manifest_escaped
    );
    fs::write(&rc_path, rc_content).expect("write app.rc");

    let status = Command::new("windres")
        .arg(&rc_path)
        .arg("-O")
        .arg("coff")
        .arg("-o")
        .arg(&obj_path)
        .status();

    if let Ok(st) = status {
        if st.success() {
            println!("cargo:rustc-link-arg-bins={}", obj_path.display());
        } else {
            println!("cargo:warning=windres returned non-zero status: {st}");
        }
    } else {
        println!("cargo:warning=windres not found in PATH; skipping resource embedding");
    }
}
