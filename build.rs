use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build_number.txt");
    println!("cargo:rerun-if-changed=assets/hikview.rc");
    println!("cargo:rerun-if-changed=assets/logo.ico");

    let build_num = fs::read_to_string(Path::new("build_number.txt"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(1);

    let pkg_version = env!("CARGO_PKG_VERSION");
    let full_version = format!("{pkg_version}+build.{build_num}");

    println!("cargo:rustc-env=HIKVIEW_BUILD_NUMBER={build_num}");
    println!("cargo:rustc-env=HIKVIEW_FULL_VERSION={full_version}");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os == "windows"
        && target_env == "msvc"
        && Path::new("assets/hikview.rc").is_file()
        && let Some(rc_exe) = find_windows_rc()
        && let Ok(out_dir) = std::env::var("OUT_DIR")
    {
        let res_path = Path::new(&out_dir).join("hikview.res");
        let status = Command::new(rc_exe)
            .args([
                "/nologo",
                "/fo",
                &res_path.to_string_lossy(),
                "assets/hikview.rc",
            ])
            .status();
        if let Ok(s) = status
            && s.success()
        {
            println!("cargo:rustc-link-arg-bins={}", res_path.display());
        }
    }
}

fn find_windows_rc() -> Option<PathBuf> {
    if let Ok(path_env) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(entries) = fs::read_dir(kits_bin) {
        let mut versions: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        versions.sort();
        for ver_dir in versions.into_iter().rev() {
            let candidate = ver_dir.join("x64").join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}
