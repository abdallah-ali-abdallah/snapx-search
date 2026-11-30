use std::path::PathBuf;

fn main() {
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if os == "macos" {
        cc::Build::new()
            .file("csrc/macos_icons.m")
            .flag("-fobjc-arc")
            .warnings(true)
            .compile("snapx_macos_icons");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rerun-if-changed=csrc/macos_icons.m");
        cc::Build::new()
            .file("csrc/macos_network.c")
            .warnings(true)
            .compile("snapx_macos_network");
        println!("cargo:rustc-link-lib=framework=SystemConfiguration");
        println!("cargo:rustc-link-lib=framework=CoreFoundation");
        println!("cargo:rerun-if-changed=csrc/macos_network.c");

    }

    // The engine's link arguments do not carry over to the CLI or its tests.
    let installed_paths: &[&str] = match os.as_str() {
        "linux" => &["$ORIGIN", "$ORIGIN/../lib"],
        "macos" => &["@loader_path", "@loader_path/../Frameworks", "@loader_path/../lib"],
        _ => return,
    };
    println!("cargo:rerun-if-env-changed=SNAPX_LLAMA_DIR");
    if std::env::var_os("CARGO_FEATURE_NATIVE").is_none() {
        return;
    }
    let workspace = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let vendor = std::env::var_os("SNAPX_LLAMA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace.join("Vendor/llama"));
    for path in installed_paths {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{path}");
    }
    println!("cargo:rustc-link-arg=-Wl,-rpath,{}", vendor.join("lib").display());
}
