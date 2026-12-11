// Builds src/capture.swift (ScreenCaptureKit video and system audio, adapted from
// apps/desktop/sidecar/src/macos_app_audio_capture.swift) into a dylib with Xcode's
// swiftc. The Nix shell's SDK has no Swift toolchain, so DEVELOPER_DIR and SDKROOT
// are cleared for this one command.
use std::{env, path::PathBuf, process::Command};

fn main() {
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let lib = out.join("librccapture.dylib");
    println!("cargo:rerun-if-changed=src/capture.swift");

    let status = Command::new("/usr/bin/xcrun")
        .env_remove("DEVELOPER_DIR")
        .env_remove("SDKROOT")
        .args(["--sdk", "macosx", "swiftc", "-O", "-emit-library"])
        .args([
            "-target",
            "arm64-apple-macos14.0",
            "-module-name",
            "rccapture",
        ])
        .arg("-Xlinker")
        .arg("-install_name")
        .arg("-Xlinker")
        .arg(&lib)
        .arg("src/capture.swift")
        .arg("-o")
        .arg(&lib)
        .status()
        .expect("run swiftc");
    assert!(status.success(), "swiftc failed");

    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=dylib=rccapture");
}
