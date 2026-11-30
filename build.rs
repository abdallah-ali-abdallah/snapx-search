// Compiles the C shim over llama.cpp (csrc/llama_shim.c) and links the libraries scripts/build-llama.sh built into
// Vendor/llama. The binary finds them through its rpath: Vendor/llama/lib, or next to itself once installed.

use std::path::PathBuf;

/// The checkout's commit as six hex characters, for the launcher footer. "unknown" outside a git checkout.
fn commit() -> String {
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
    };
    let Some(hash) = git(&["rev-parse", "--short=6", "HEAD"]).filter(|hash| hash.chars().all(|c| c.is_ascii_hexdigit())) else {
        return "unknown".into();
    };
    hash.chars().take(6).collect()
}

fn main() {
    // The footer shows the build's version and commit; a new commit rebuilds the label.
    println!("cargo:rustc-env=SNAPX_COMMIT={}", commit());
    if let Ok(git_dir) = std::process::Command::new("git").args(["rev-parse", "--git-dir"]).output() {
        let git_dir = String::from_utf8_lossy(&git_dir.stdout).trim().to_string();
        if !git_dir.is_empty() {
            println!("cargo:rerun-if-changed={git_dir}/HEAD");
            println!("cargo:rerun-if-changed={git_dir}/logs/HEAD");
        }
    }
    // Without the `native` feature the engine embeds over HTTP (`SNAPX_EMBED_URL`): no shim, no libraries to find.
    if std::env::var_os("CARGO_FEATURE_NATIVE").is_none() {
        println!("cargo:rustc-env=SNAPX_LLAMA_BUILD_TAG=none");
        println!("cargo:rerun-if-env-changed=SNAPX_LLAMA_DIR");
        return;
    }
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let vendor = std::env::var("SNAPX_LLAMA_DIR").map(PathBuf::from).unwrap_or_else(|_| root.join("Vendor/llama"));
    let include = vendor.join("include");
    let lib = vendor.join("lib");
    // macOS links the same libraries from .dylib and resolves them through @loader_path; Linux keeps $ORIGIN.
    let macos = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "macos");
    let library = if macos { "libllama.dylib" } else { "libllama.so" };
    if !lib.join(library).exists() {
        panic!("llama.cpp isn't built: run scripts/build-llama.sh first (looked for {library} in {})", lib.display());
    }
    cc::Build::new()
        .file("csrc/llama_shim.c")
        .include(&include)
        .flag_if_supported("-std=c11")
        .warnings(true)
        .compile("snapx_llama_shim");
    println!("cargo:rustc-link-search=native={}", lib.display());
    for name in ["mtmd", "llama", "ggml", "ggml-base"] {
        println!("cargo:rustc-link-lib=dylib={name}");
    }
    if macos {
        println!("cargo:rustc-link-arg=-Wl,-rpath,@loader_path");
        println!("cargo:rustc-link-arg=-Wl,-rpath,@loader_path/../Frameworks");
        println!("cargo:rustc-link-arg=-Wl,-rpath,@loader_path/../lib");
    } else {
        println!("cargo:rustc-link-lib=m");
    }
    // The checkout's Vendor/llama/lib, for uninstalled binaries (installed ones use the relative entries).
    println!("cargo:rustc-link-arg=-Wl,-rpath,{}", lib.display());
    if !macos {
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN");
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/../lib");
    }
    println!("cargo:rustc-env=SNAPX_LLAMA_LIB_DIR={}", lib.display());
    // The llama.cpp release, for logs and `snapx status`.
    let header = std::fs::read_to_string(include.join("llama-build.h")).unwrap_or_default();
    let tag = header.split("LLAMA_BUILD_TAG \"").nth(1).and_then(|rest| rest.split('"').next()).unwrap_or("unknown");
    println!("cargo:rustc-env=SNAPX_LLAMA_BUILD_TAG={tag}");
    println!("cargo:rerun-if-changed=csrc/llama_shim.c");
    println!("cargo:rerun-if-changed={}", include.display());
    println!("cargo:rerun-if-env-changed=SNAPX_LLAMA_DIR");
}
