// On macOS, builds src/media/capture.swift (ScreenCaptureKit and camera
// capture) into a dylib with Xcode's swiftc. The Nix shell's SDK has no Swift
// toolchain, so DEVELOPER_DIR and SDKROOT are cleared for this one command.
// The dylib loads through @rpath: from the build dir in development, and from
// Contents/Frameworks in the Ripcord.app that scripts/desktop-app.sh makes.
use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=src/media/capture.swift");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let lib = out.join("libripcordmedia.dylib");
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").unwrap().as_str() {
        "aarch64" => "arm64".to_string(),
        other => other.to_string(),
    };
    let target = format!("{arch}-apple-macos14.0");
    let status = Command::new("/usr/bin/xcrun")
        .env_remove("DEVELOPER_DIR")
        .env_remove("SDKROOT")
        .args(["--sdk", "macosx", "swiftc", "-O", "-emit-library"])
        .args(["-target", &target, "-module-name", "ripcordmedia"])
        .args(["-Xlinker", "-install_name", "-Xlinker"])
        .arg("@rpath/libripcordmedia.dylib")
        .arg("src/media/capture.swift")
        .arg("-o")
        .arg(&lib)
        .status()
        .expect("run swiftc");
    assert!(status.success(), "swiftc failed");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=dylib=ripcordmedia");
    println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/../Frameworks");
    println!("cargo:rustc-link-arg=-Wl,-rpath,{}", out.display());
}
