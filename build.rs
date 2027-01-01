use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn render_ico_dib(size: u32) -> Vec<u8> {
    // 32-bit BGRA bottom-up BMP + accurate 1bpp AND mask (Fluent/Win8 rounded tile with caret + badge glyph)
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    let and_row_bytes = size.div_ceil(32) * 4;
    let mut and_mask = vec![0u8; (and_row_bytes * size) as usize];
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
            let dist = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt()
                + dx.min(0.0).max(dy.min(0.0))
                - radius;
            let bg_alpha = (0.5 - dist).clamp(0.0, 1.0);

            if bg_alpha > 0.0 {
                // Subtle gradient: Win8 / Fluent cyan-blue (#0078D4 -> #005A9E)
                let t = (fy / s).clamp(0.0, 1.0);
                let mut r = 0.0 * (1.0 - t) + 16.0 * t;
                let mut g = 132.0 * (1.0 - t) + 98.0 * t;
                let mut b = 224.0 * (1.0 - t) + 186.0 * t;

                // Crisp white I-beam caret + indicator dot inside tile
                let caret_x = s * 0.36;
                let stem_w = (s * 0.055).max(0.8);
                let serif_w = s * 0.14;
                let top_y = s * 0.24;
                let bot_y = s * 0.76;

                let in_stem = (fx - caret_x).abs() <= stem_w && fy >= top_y && fy <= bot_y;
                let in_top_serif =
                    (fx - caret_x).abs() <= serif_w && (fy - top_y).abs() <= stem_w * 0.85;
                let in_bot_serif =
                    (fx - caret_x).abs() <= serif_w && (fy - bot_y).abs() <= stem_w * 0.85;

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
            } else {
                // Transparent pixel -> set 1bpp AND mask bit (MSB-first per byte) for legacy renderers
                let mask_idx = (y * and_row_bytes + (x / 8)) as usize;
                and_mask[mask_idx] |= 0x80 >> (x & 7);
            }
        }
    }

    let mut dib = Vec::with_capacity(40 + pixels.len() + and_mask.len());
    // BITMAPINFOHEADER
    dib.extend_from_slice(&40u32.to_le_bytes());
    dib.extend_from_slice(&(size as i32).to_le_bytes());
    dib.extend_from_slice(&((size * 2) as i32).to_le_bytes());
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    dib.extend_from_slice(&(pixels.len() as u32).to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0i32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&0u32.to_le_bytes());
    dib.extend_from_slice(&pixels);
    dib.extend_from_slice(&and_mask);
    dib
}

fn generate_multi_size_ico(sizes: &[u32]) -> Vec<u8> {
    let dibs: Vec<(u32, Vec<u8>)> = sizes.iter().map(|&sz| (sz, render_ico_dib(sz))).collect();
    let header_len = 6 + 16 * dibs.len();
    let total_payload: usize = dibs.iter().map(|(_, d)| d.len()).sum();

    let mut ico = Vec::with_capacity(header_len + total_payload);
    // ICONDIR
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type = 1 (ICO)
    ico.extend_from_slice(&(dibs.len() as u16).to_le_bytes());

    let mut offset = header_len as u32;
    for (size, dib) in &dibs {
        let dim = if *size >= 256 { 0 } else { *size as u8 };
        ico.push(dim);
        ico.push(dim);
        ico.push(0); // palette
        ico.push(0); // reserved
        ico.extend_from_slice(&1u16.to_le_bytes()); // planes
        ico.extend_from_slice(&32u16.to_le_bytes()); // bpp
        ico.extend_from_slice(&(dib.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += dib.len() as u32;
    }

    for (_, dib) in dibs {
        ico.extend_from_slice(&dib);
    }
    ico
}

struct BinResourceMeta<'a> {
    bin_name: &'a str,
    assembly_name: &'a str,
    file_description: &'a str,
    internal_name: &'a str,
    original_filename: &'a str,
    comments: &'a str,
    uiaccess_eligible: bool,
}

fn patch_manifest(
    base_manifest: &str,
    assembly_name: &str,
    file_ver_str: &str,
    description: &str,
    enable_uiaccess: bool,
) -> String {
    let mut patched = base_manifest
        .replace(
            "name=\"InputTip.Win8CjkIndicator\"",
            &format!("name=\"{assembly_name}\""),
        )
        .replace("version=\"0.1.0.0\"", &format!("version=\"{file_ver_str}\""))
        .replace(
            "<description>InputTip 输入法状态提示</description>",
            &format!("<description>{description}</description>"),
        );

    if enable_uiaccess {
        let next = patched.replace("uiAccess=\"false\"", "uiAccess=\"true\"");
        assert!(
            next != patched && next.contains("uiAccess=\"true\"") && !next.contains("uiAccess=\"false\""),
            "INPUTTIP_UIACCESS=1 requested, but failed to patch uiAccess=\"false\" in assets/app.manifest"
        );
        patched = next;
    }
    patched
}

fn build_rc_script(
    ico_filename: &str,
    manifest_filename: &str,
    ver_commas: &str,
    file_ver_str: &str,
    product_ver_str: &str,
    meta: &BinResourceMeta<'_>,
) -> String {
    format!(
        r#"#pragma code_page(65001)

1 ICON "{ico}"
1 24 "{manifest}"

1 VERSIONINFO
FILEVERSION {ver_commas}
PRODUCTVERSION {ver_commas}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "080404B0"
        BEGIN
            VALUE "Comments", "{comments}\0"
            VALUE "CompanyName", "Redlnn\0"
            VALUE "FileDescription", "{file_desc}\0"
            VALUE "FileVersion", "{file_ver}\0"
            VALUE "InternalName", "{internal_name}\0"
            VALUE "LegalCopyright", "Copyright © 2026-2027 Redlnn (AGPL-3.0)\0"
            VALUE "OriginalFilename", "{orig_filename}\0"
            VALUE "ProductName", "InputTip\0"
            VALUE "ProductVersion", "{product_ver}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0804, 1200
    END
END
"#,
        ico = ico_filename,
        manifest = manifest_filename,
        ver_commas = ver_commas,
        comments = meta.comments,
        file_desc = meta.file_description,
        file_ver = file_ver_str,
        internal_name = meta.internal_name,
        orig_filename = meta.original_filename,
        product_ver = product_ver_str,
    )
}

fn find_windows_kits_rc() -> Option<PathBuf> {
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86") => "x86",
        Ok("aarch64") => "arm64",
        _ => "x64",
    };
    let mut roots: Vec<PathBuf> = Vec::new();
    for env_key in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Ok(pf) = env::var(env_key) {
            roots.push(PathBuf::from(pf).join("Windows Kits").join("10").join("bin"));
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path().join(arch).join("rc.exe");
            if p.is_file() {
                candidates.push(p);
            }
        }
    }
    // Prefer newest SDK version directory lexicographically (e.g. 10.0.26100.0)
    candidates.sort();
    candidates.pop()
}

fn compile_rc(out_dir: &Path, rc_filename: &str, obj_filename: &str, target_env: &str) -> bool {
    let run_rc_tool = |program: &Path| -> bool {
        if let Ok(st) = Command::new(program)
            .current_dir(out_dir)
            .arg("/nologo")
            .arg("/c65001")
            .arg("/fo")
            .arg(obj_filename)
            .arg(rc_filename)
            .status()
        {
            if st.success() {
                return true;
            }
            println!(
                "cargo:warning={} returned non-zero status: {st}",
                program.display()
            );
        }
        false
    };

    let run_msvc_rc = || -> bool {
        for tool in ["rc", "llvm-rc"] {
            if run_rc_tool(Path::new(tool)) {
                return true;
            }
        }
        if let Some(sdk_rc) = find_windows_kits_rc()
            && run_rc_tool(&sdk_rc)
        {
            return true;
        }
        false
    };

    let run_windres = |fmt: &str| -> bool {
        for tool in ["windres", "llvm-windres"] {
            if let Ok(st) = Command::new(tool)
                .current_dir(out_dir)
                .arg("-c")
                .arg("65001")
                .arg(rc_filename)
                .arg("-O")
                .arg(fmt)
                .arg("-o")
                .arg(obj_filename)
                .status()
            {
                if st.success() {
                    return true;
                }
                println!("cargo:warning={tool} returned non-zero status: {st}");
            }
        }
        false
    };

    if target_env == "msvc" {
        // MSVC link.exe consumes `.res` natively; avoid passing a GNU COFF `.o` to link.exe
        run_msvc_rc() || run_windres("res")
    } else {
        // GNU / gnullvm linkers consume COFF `.o` only; never write a `.res` file into `*_res.o`
        run_windres("coff")
    }
}

fn main() {
    println!("cargo:rerun-if-changed=assets/app.manifest");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=INPUTTIP_UIACCESS");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));

    let ico_filename = "app.ico";
    let ico_path = out_dir.join(ico_filename);
    fs::write(&ico_path, generate_multi_size_ico(&[16, 24, 32, 48, 64])).expect("write app.ico");

    let base_manifest_path = manifest_dir.join("assets").join("app.manifest");
    let base_manifest = fs::read_to_string(&base_manifest_path).expect("read assets/app.manifest");
    let enable_uiaccess = env::var("INPUTTIP_UIACCESS").as_deref() == Ok("1");
    let strict_resources = env::var("PROFILE").as_deref() == Ok("release") || enable_uiaccess;

    let major: u16 = env::var("CARGO_PKG_VERSION_MAJOR")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let minor: u16 = env::var("CARGO_PKG_VERSION_MINOR")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1);
    let patch: u16 = env::var("CARGO_PKG_VERSION_PATCH")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let ver_commas = format!("{major},{minor},{patch},0");
    let file_ver_str = format!("{major}.{minor}.{patch}.0");
    let product_ver_str =
        env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| format!("{major}.{minor}.{patch}"));

    let mut bins = vec![BinResourceMeta {
        bin_name: "input-tip",
        assembly_name: "InputTip.Daemon",
        file_description: "InputTip 输入法状态提示",
        internal_name: "input-tip",
        original_filename: "input-tip.exe",
        comments: "Windows 光标旁输入法状态提示后台服务",
        uiaccess_eligible: true,
    }];
    if env::var_os("CARGO_FEATURE_SETTINGS_UI").is_some() {
        bins.push(BinResourceMeta {
            bin_name: "input-tip-settings",
            assembly_name: "InputTip.Settings",
            file_description: "InputTip 设置",
            internal_name: "input-tip-settings",
            original_filename: "input-tip-settings.exe",
            comments: "InputTip 图形化设置面板",
            uiaccess_eligible: false,
        });
    }

    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let res_ext = if target_env == "msvc" { "res" } else { "o" };

    for meta in &bins {
        let stem = meta.bin_name.replace('-', "_");
        let manifest_filename = format!("{stem}.manifest");
        let rc_filename = format!("{stem}.rc");
        let obj_filename = format!("{stem}_res.{res_ext}");

        let manifest_content = patch_manifest(
            &base_manifest,
            meta.assembly_name,
            &file_ver_str,
            meta.file_description,
            enable_uiaccess && meta.uiaccess_eligible,
        );
        fs::write(out_dir.join(&manifest_filename), manifest_content).expect("write manifest");

        // Use relative filenames + `current_dir(&out_dir)` so non-ASCII/CJK user paths never break `rc.exe`.
        let rc_content = build_rc_script(
            ico_filename,
            &manifest_filename,
            &ver_commas,
            &file_ver_str,
            &product_ver_str,
            meta,
        );
        fs::write(out_dir.join(&rc_filename), rc_content).expect("write rc file");

        if compile_rc(&out_dir, &rc_filename, &obj_filename, &target_env) {
            println!(
                "cargo:rustc-link-arg-bin={}={}",
                meta.bin_name,
                out_dir.join(&obj_filename).display()
            );
        } else if strict_resources {
            panic!(
                "Failed to compile Windows resources for {} (rc/windres missing or returned an error)",
                meta.bin_name
            );
        } else {
            println!(
                "cargo:warning=resource compiler not found; skipping Windows metadata embedding for {}",
                meta.bin_name
            );
        }
    }
}
