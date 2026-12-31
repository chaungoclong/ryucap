use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/ryucap.manifest");
    println!("cargo:rerun-if-changed=assets/ryucap.rc");
    println!("cargo:rerun-if-changed=assets/icons/ryucap.ico");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let assets_dir = manifest_dir.join("assets");
    let rc_path = assets_dir.join("ryucap.rc");
    let manifest_path = assets_dir.join("ryucap.manifest");
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));

    if target_env == "gnu" {
        let obj_path = out_dir.join("ryucap_manifest.o");
        compile_rc_with_windres(&assets_dir, &rc_path, "coff", &obj_path);
        // Link the COFF resource object directly so LTO does not strip `.rsrc`.
        println!("cargo:rustc-link-arg={}", obj_path.display());
    } else if target_env == "msvc" {
        if cfg!(target_os = "windows") {
            let res_path = out_dir.join("ryucap.res");
            if compile_rc_with_msvc_rc(&assets_dir, &rc_path, &res_path) {
                println!("cargo:rustc-link-arg={}", res_path.display());
            } else {
                println!(
                    "cargo:warning=rc.exe not found; embedding manifest without EXE icon resource"
                );
                println!("cargo:rustc-link-arg=/MANIFEST:EMBED");
                println!(
                    "cargo:rustc-link-arg=/MANIFESTINPUT:{}",
                    manifest_path.display()
                );
            }
        } else {
            // Cross-compiling MSVC from Linux/macOS (e.g. cargo-xwin + lld-link):
            // compile `.rc` into a `.res` file so lld-link embeds `.rsrc` without `mt.exe`.
            let res_path = out_dir.join("ryucap_manifest.res");
            compile_rc_with_windres(&assets_dir, &rc_path, "res", &res_path);
            println!("cargo:rustc-link-arg={}", res_path.display());
        }
    }
}

fn compile_rc_with_msvc_rc(assets_dir: &Path, rc_path: &Path, out_path: &Path) -> bool {
    let status = Command::new("rc.exe")
        .arg("/nologo")
        .arg("/i")
        .arg(assets_dir)
        .arg("/fo")
        .arg(out_path)
        .arg(rc_path)
        .status();
    matches!(status, Ok(s) if s.success())
}

fn compile_rc_with_windres(assets_dir: &Path, rc_path: &Path, format: &str, out_path: &Path) {
    let windres_candidates = ["x86_64-w64-mingw32-windres", "windres"];
    let mut last_err = String::new();

    for bin in windres_candidates {
        match Command::new(bin)
            .arg("-I")
            .arg(assets_dir)
            .arg("-i")
            .arg(rc_path)
            .arg("-O")
            .arg(format)
            .arg("-o")
            .arg(out_path)
            .status()
        {
            Ok(status) if status.success() => return,
            Ok(status) => last_err = format!("{bin} exited with {status}"),
            Err(err) => last_err = format!("failed to run {bin}: {err}"),
        }
    }

    panic!("failed to compile Windows resource: {last_err}");
}
