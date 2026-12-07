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
    let mut parts = pkg_version
        .split('.')
        .map(|s| s.parse::<u64>().unwrap_or(0));
    let ver_major = parts.next().unwrap_or(0);
    let ver_minor = parts.next().unwrap_or(0);
    let ver_patch = parts.next().unwrap_or(0);
    let full_version = format!("{pkg_version}.{build_num}");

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
        let d_major = format!("/DVER_MAJOR={ver_major}");
        let d_minor = format!("/DVER_MINOR={ver_minor}");
        let d_patch = format!("/DVER_PATCH={ver_patch}");
        let d_build = format!("/DVER_BUILD={build_num}");
        let d_str = format!("/DVER_STR=\"{full_version}\"");
        let status = Command::new(rc_exe)
            .args([
                "/nologo",
                &d_major,
                &d_minor,
                &d_patch,
                &d_build,
                &d_str,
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
