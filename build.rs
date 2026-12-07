use std::fs;
use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build_number.txt");

    let build_num = fs::read_to_string(Path::new("build_number.txt"))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(1);

    let pkg_version = env!("CARGO_PKG_VERSION");
    let full_version = format!("{pkg_version}+build.{build_num}");

    println!("cargo:rustc-env=HIKVIEW_BUILD_NUMBER={build_num}");
    println!("cargo:rustc-env=HIKVIEW_FULL_VERSION={full_version}");
}
