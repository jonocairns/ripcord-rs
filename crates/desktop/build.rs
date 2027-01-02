// On macOS, builds the capture and menu bar bridges into a dylib with
// Xcode's swiftc. The Nix shell's SDK has no Swift toolchain, so
// DEVELOPER_DIR and SDKROOT are cleared for this one command.
// The dylib loads through @rpath: from the build dir in development, and from
// Contents/Frameworks in the Ripcord.app that scripts/desktop-app.sh makes.
//
// On Windows, embeds the app icon as resource 1, which GPUI loads for the
// window and the taskbar.
use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=src/media/capture.swift");
    println!("cargo:rerun-if-changed=src/voice/tray/macos.swift");
    match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => build_media(),
        Ok("windows") => embed_icon(),
        _ => {}
    }
}

fn build_media() {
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
        .arg("src/voice/tray/macos.swift")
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

fn embed_icon() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let icon = manifest_dir.join(if cfg!(feature = "preview") {
        "../../assets/icons/preview.ico"
    } else {
        "../../assets/icons/icon.ico"
    });
    println!("cargo:rerun-if-changed={}", icon.display());
    // The script names the icon by absolute path: when cross-compiling,
    // embed-resource runs llvm-rc on a preprocessed copy with no include dirs.
    let rc = PathBuf::from(env::var("OUT_DIR").unwrap()).join("ripcord.rc");
    let icon = icon.to_str().unwrap().replace('\\', "/");
    std::fs::write(&rc, format!("1 ICON \"{icon}\"\n")).unwrap();
    embed_resource::compile(&rc, embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}
