// The launcher footer shows the build's commit (`SNAPX_COMMIT`), and the binary links the llama.cpp
// libraries built into `Vendor/llama`: the link arguments belong to the final executable, so this
// crate repeats the ones the engine package emits for its own targets.

use std::path::PathBuf;

/// The checkout's commit as six hex characters. "unknown" outside a git checkout.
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
    println!("cargo:rustc-env=SNAPX_COMMIT={}", commit());
    if let Ok(git_dir) = std::process::Command::new("git").args(["rev-parse", "--git-dir"]).output() {
        let git_dir = String::from_utf8_lossy(&git_dir.stdout).trim().to_string();
        if !git_dir.is_empty() {
            println!("cargo:rerun-if-changed={git_dir}/HEAD");
            println!("cargo:rerun-if-changed={git_dir}/logs/HEAD");
        }
    }
    let macos = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "macos");
    if macos {
        let mut shim = cc::Build::new();
        if std::env::var_os("CARGO_FEATURE_MACOS_UI_TESTS").is_some() {
            shim.define("SNAPX_MACOS_UI_TESTS", None);
        }
        shim.file("csrc/macos_services.m")
            .file("csrc/macos_backdrop.m")
            .file("csrc/macos_clipboard.m")
            .file("csrc/macos_preview.m")
            .flag("-fobjc-arc")
            .warnings(true)
            .compile("snapx_macos_services");
        for framework in ["AppKit", "Foundation", "QuartzCore", "QuickLookUI", "ServiceManagement", "UserNotifications", "Carbon"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
        println!("cargo:rerun-if-changed=csrc/macos_services.m");
        println!("cargo:rerun-if-changed=csrc/macos_backdrop.m");
        println!("cargo:rerun-if-changed=csrc/macos_clipboard.m");
        println!("cargo:rerun-if-changed=csrc/macos_preview.m");
    }
    // The HTTP-only launcher does not link llama.cpp.
    if std::env::var_os("CARGO_FEATURE_NATIVE").is_none() {
        return;
    }
    let workspace = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("../..");
    let vendor = std::env::var("SNAPX_LLAMA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| workspace.join("Vendor/llama"));
    let lib = vendor.join("lib");
    // macOS links the same libraries from .dylib and resolves them through @loader_path; Linux keeps $ORIGIN.
    if macos && !lib.join("libllama.dylib").exists() {
        panic!("llama.cpp isn't built: run scripts/build-llama.sh first (looked for libllama.dylib in {})", lib.display());
    }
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
    if !macos {
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN");
        println!("cargo:rustc-link-arg=-Wl,-rpath,$ORIGIN/../lib");
    }
    // The checkout's Vendor/llama/lib is the fallback for uninstalled binaries.
    println!("cargo:rustc-link-arg=-Wl,-rpath,{}", lib.display());
    println!("cargo:rerun-if-env-changed=SNAPX_LLAMA_DIR");
}
