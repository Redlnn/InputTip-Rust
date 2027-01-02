use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct BinResourceMeta<'a> {
    bin_name: &'a str,
    assembly_name: &'a str,
    file_description: &'a str,
    internal_name: &'a str,
    original_filename: &'a str,
    comments: &'a str,
    uiaccess_eligible: bool,
}

fn replace_once_checked(input: &str, needle: &str, replacement: &str, field: &str) -> String {
    assert!(
        input.contains(needle),
        "assets/app.manifest is missing expected {field} placeholder `{needle}`"
    );
    input.replacen(needle, replacement, 1)
}

fn patch_manifest(
    base_manifest: &str,
    assembly_name: &str,
    file_ver_str: &str,
    description: &str,
    enable_uiaccess: bool,
) -> String {
    let mut patched = replace_once_checked(
        base_manifest,
        "name=\"ImeCue.Indicator\"",
        &format!("name=\"{assembly_name}\""),
        "assemblyIdentity name",
    );
    patched = replace_once_checked(
        &patched,
        "version=\"0.1.0.0\"",
        &format!("version=\"{file_ver_str}\""),
        "assemblyIdentity version",
    );
    patched = replace_once_checked(
        &patched,
        "<description>ImeCue 输入法状态提示</description>",
        &format!("<description>{description}</description>"),
        "description",
    );

    if enable_uiaccess {
        patched = replace_once_checked(
            &patched,
            "uiAccess=\"false\"",
            "uiAccess=\"true\"",
            "uiAccess",
        );
        assert!(
            patched.contains("uiAccess=\"true\"") && !patched.contains("uiAccess=\"false\""),
            "IMECUE_UIACCESS=1 requested, but uiAccess=\"false\" remains in manifest"
        );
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
            VALUE "ProductName", "ImeCue\0"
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
    // Prefer newest SDK version directory numerically (e.g. 10.0.26100.0 > 10.0.22621.0)
    candidates.sort_by_key(|p| {
        let ver = p
            .parent()
            .and_then(|a| a.parent())
            .and_then(|v| v.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let mut parts = ver.split('.').map(|n| n.parse::<u32>().unwrap_or(0));
        (
            parts.next().unwrap_or(0),
            parts.next().unwrap_or(0),
            parts.next().unwrap_or(0),
            parts.next().unwrap_or(0),
        )
    });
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
    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=assets/app.manifest");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-env-changed=IMECUE_UIACCESS");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));

    let ico_filename = "app.ico";
    let src_ico = manifest_dir.join("assets").join(ico_filename);
    fs::copy(&src_ico, out_dir.join(ico_filename)).expect("copy assets/app.ico to OUT_DIR");

    let base_manifest_path = manifest_dir.join("assets").join("app.manifest");
    let base_manifest = fs::read_to_string(&base_manifest_path).expect("read assets/app.manifest");
    let enable_uiaccess = env::var("IMECUE_UIACCESS").as_deref() == Ok("1");
    let strict_resources = env::var("PROFILE").as_deref() == Ok("release") || enable_uiaccess;

    let major: u16 = env::var("CARGO_PKG_VERSION_MAJOR")
        .expect("CARGO_PKG_VERSION_MAJOR")
        .parse()
        .expect("parse CARGO_PKG_VERSION_MAJOR");
    let minor: u16 = env::var("CARGO_PKG_VERSION_MINOR")
        .expect("CARGO_PKG_VERSION_MINOR")
        .parse()
        .expect("parse CARGO_PKG_VERSION_MINOR");
    let patch: u16 = env::var("CARGO_PKG_VERSION_PATCH")
        .expect("CARGO_PKG_VERSION_PATCH")
        .parse()
        .expect("parse CARGO_PKG_VERSION_PATCH");
    let ver_commas = format!("{major},{minor},{patch},0");
    let file_ver_str = format!("{major}.{minor}.{patch}.0");
    let product_ver_str = env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION");

    let mut bins = vec![BinResourceMeta {
        bin_name: "ime-cue",
        assembly_name: "ImeCue.Daemon",
        file_description: "ImeCue 输入法状态提示",
        internal_name: "ime-cue",
        original_filename: "ime-cue.exe",
        comments: "Windows 光标旁输入法状态提示后台服务",
        uiaccess_eligible: true,
    }];
    if env::var_os("CARGO_FEATURE_SETTINGS_UI").is_some() {
        bins.push(BinResourceMeta {
            bin_name: "ime-cue-settings",
            assembly_name: "ImeCue.Settings",
            file_description: "ImeCue 设置",
            internal_name: "ime-cue-settings",
            original_filename: "ime-cue-settings.exe",
            comments: "ImeCue 图形化设置面板",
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
