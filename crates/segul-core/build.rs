//! Records the build target triple for `report.json` provenance.

fn main() {
    let target = std::env::var("TARGET").unwrap_or_default();
    println!("cargo:rustc-env=SEGUL_BUILD_TARGET={target}");
    println!("cargo:rerun-if-changed=build.rs");
}
