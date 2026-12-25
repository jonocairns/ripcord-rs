# Builds the Windows desktop app and packs it as
# Ripcord-<version>-windows-<arch>.zip next to the binary. Run it on Windows
# from anywhere, with rustup (rust-toolchain.toml picks Rust 1.100.1) and the
# Visual Studio Build Tools (the C++ workload and a Windows SDK), which
# webrtc-sys and the icon resource need. .cargo/config.toml links the
# static C runtime, as the prebuilt libwebrtc does, so the zip needs no
# Visual C++ redistributable. Unproven: nothing here has run on Windows yet.
# See docs/c4-desktop-packaging.md.
param([switch]$Preview, [switch]$Prebuilt)
$ErrorActionPreference = "Stop"

$rust = Split-Path -Parent $PSScriptRoot
Push-Location $rust
try {
    $name = if ($Preview) { "Ripcord Preview" } else { "Ripcord" }
    if ($Preview -and $env:RIPCORD_PREVIEW_URL) {
        # Use Git Bash on Windows runners, not the WSL launcher.
        & "$env:ProgramFiles\Git\bin\bash.exe" scripts/preview/check-url.sh
        if ($LASTEXITCODE -ne 0) { throw 'Invalid Preview HTTPS origin' }
    }
    if (!$Prebuilt) {
        $flags = @()
        if ($Preview) { $flags = @("--features", "preview") }
        & "$PSScriptRoot/cargo-windows.ps1" build --release --locked -p ripcord-desktop --bin ripcord-desktop @flags
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
    }

    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $rust "target" }
    $out = Join-Path $target "release"
    $version = (Select-String -Path "crates/desktop/Cargo.toml" -Pattern '^version = "(.*)"').Matches[0].Groups[1].Value
    $arch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "arm64" } else { "x64" }
    $stage = Join-Path $out $name
    $zip = Join-Path $out "$name-$version-windows-$arch.zip"

    Remove-Item -Recurse -Force $stage, $zip -ErrorAction SilentlyContinue
    New-Item -ItemType Directory $stage | Out-Null
    Copy-Item (Join-Path $out "ripcord-desktop.exe") (Join-Path $stage "$name.exe")
    Copy-Item "assets/fonts/figtree/OFL.txt" (Join-Path $stage "Figtree-LICENSE.txt")
    Copy-Item "crates/desktop/windows-h264/LICENSE" (Join-Path $stage "LiveKit-H264-LICENSE.txt")
    Copy-Item "assets/voice-filter/*.txt" $stage
    if ($Preview -and $env:RIPCORD_PREVIEW_URL) {
        [IO.File]::WriteAllText((Join-Path $stage "server.txt"), $env:RIPCORD_PREVIEW_URL)
    }
    Compress-Archive -Path $stage -DestinationPath $zip
    Remove-Item -Recurse -Force $stage
    Write-Output $zip
}
finally {
    Pop-Location
}
