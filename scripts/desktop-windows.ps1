# Builds the Windows desktop app and packs it as
# Ripcord-<version>-windows-<arch>.zip next to the binary. Run it on Windows
# from anywhere, with rustup (rust-toolchain.toml picks Rust 1.100.1) and the
# Visual Studio Build Tools (the C++ workload and a Windows SDK), which
# webrtc-sys and the icon resource need. .cargo/config.toml links the
# static C runtime, as the prebuilt libwebrtc does, so the zip needs no
# Visual C++ redistributable. -Prebuilt skips the build and uses the release exe.
# -Installer also creates a stable x64 setup executable with NSIS 3.
# To sign, supply -PfxPath, RIPCORD_PFX_PASSWORD and an RFC 3161 -TimestampUrl
# (omit the URL only for offline tests). Signing never changes the input exe.
# Use PowerShell 7.3+ for passwords with double quotes or a trailing backslash.
# See docs/c4-desktop-packaging.md.
[CmdletBinding()]
param(
    [switch]$Preview,
    [switch]$Prebuilt,
    [switch]$Installer,
    [ValidatePattern('\A[0-9a-fA-F]{32}\z')][string]$InstallerTestId,
    [ValidateNotNullOrEmpty()][string]$PfxPath,
    [ValidatePattern('^https?://\S+$')][string]$TimestampUrl
)
$ErrorActionPreference = "Stop"

if ($InstallerTestId -and !$Installer) { throw '-InstallerTestId requires -Installer' }
if ($Installer -and ($Preview -or $env:PROCESSOR_ARCHITECTURE -ne 'AMD64')) {
    throw '-Installer requires a stable x64 build'
}
if ($Installer) {
    $makensis = (Get-Command makensis.exe -CommandType Application -ErrorAction SilentlyContinue |
        Select-Object -First 1).Source
    if (!$makensis) { $makensis = "${env:ProgramFiles(x86)}\NSIS\makensis.exe" }
    if (!(Test-Path -LiteralPath $makensis) -or (& $makensis /VERSION) -notmatch '^v3\.') {
        throw 'Install NSIS 3 or add its directory to PATH'
    }
}

if (!$PfxPath -and ($TimestampUrl -or $env:RIPCORD_PFX_PASSWORD)) { throw 'Signing requires -PfxPath' }
if ($PfxPath) {
    if (!$env:RIPCORD_PFX_PASSWORD) { throw 'Signing requires RIPCORD_PFX_PASSWORD' }
    $PfxPath = (Get-Item -LiteralPath $PfxPath).FullName
    $signtool = (Get-Command signtool.exe -CommandType Application -ErrorAction SilentlyContinue |
        Select-Object -First 1).Source
    if (!$signtool) {
        $signtool = (Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" |
            Sort-Object FullName -Descending | Select-Object -First 1).FullName
    }
    if (!$signtool) { throw 'Install the Windows SDK or add signtool.exe to PATH' }
}

function Sign-PackageFile($path) {
    $timestamp = @()
    if ($TimestampUrl) { $timestamp = @('/tr', $TimestampUrl, '/td', 'SHA256') }
    & $signtool sign /q /fd SHA256 /f $PfxPath /p $env:RIPCORD_PFX_PASSWORD @timestamp $path | Out-Host
    # SignTool returns 2 for warnings, including a failed timestamp.
    if ($LASTEXITCODE -ne 0) { throw "Signing failed for $path" }
}

$rust = Split-Path -Parent $PSScriptRoot
$work = $null
Push-Location $rust
try {
    $name = if ($Preview) { "Ripcord Preview" } else { "Ripcord" }
    $version = (Select-String -Path "crates/desktop/Cargo.toml" -Pattern '^version = "(.*)"').Matches[0].Groups[1].Value
    if ($Installer -and $version -notmatch '\A[0-9]+\.[0-9]+\.[0-9]+\z') {
        throw '-Installer requires a stable x.y.z version'
    }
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
    $out = (Get-Item -LiteralPath (Join-Path $target "release")).FullName
    $arch = if ($env:PROCESSOR_ARCHITECTURE -eq "ARM64") { "arm64" } else { "x64" }
    $base = "$name-$version-windows-$arch"

    # Never reuse a staging tree that could contain a private server.txt.
    $work = (New-Item -ItemType Directory (Join-Path $out ([guid]::NewGuid()))).FullName
    $stage = (New-Item -ItemType Directory (Join-Path $work $name)).FullName
    $app = Join-Path $stage "$name.exe"
    Copy-Item -LiteralPath (Join-Path $out "ripcord-desktop.exe") -Destination $app
    if ($Installer) {
        # A prebuilt can come from another machine. Check the PE signature and
        # IMAGE_FILE_MACHINE_AMD64 at the header offset stored in the DOS stub.
        $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($app))
        try {
            $reader.BaseStream.Position = 0x3c
            $reader.BaseStream.Position = $reader.ReadUInt32()
            if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) {
                throw 'Expected an x64 ripcord-desktop.exe'
            }
        } finally {
            $reader.Dispose()
        }
    }
    Copy-Item "assets/fonts/figtree/OFL.txt" (Join-Path $stage "Figtree-LICENSE.txt")
    Copy-Item "crates/desktop/windows-h264/LICENSE" (Join-Path $stage "LiveKit-H264-LICENSE.txt")
    foreach ($file in 'NOTICE.txt', 'DPDFNet-LICENSE.txt', 'onnxruntime-LICENSE.txt') {
        Copy-Item "assets/voice-filter/$file" $stage
    }
    if ($Preview -and $env:RIPCORD_PREVIEW_URL) {
        [IO.File]::WriteAllText((Join-Path $stage "server.txt"), $env:RIPCORD_PREVIEW_URL)
    }
    if ($PfxPath) { Sign-PackageFile $app }
    $zip = Join-Path $work "$base.zip"
    Compress-Archive -LiteralPath $stage -DestinationPath $zip
    if ($Installer) {
        $setup = Join-Path $work "$base-setup.exe"
        $defines = @("/DVERSION=$version", "/DSTAGE=$stage", "/DOUTPUT=$setup")
        if ($InstallerTestId) { $defines += "/DTEST_ID=$InstallerTestId" }
        & $makensis /V2 @defines "$PSScriptRoot\desktop-windows.nsi" | Out-Host
        if ($LASTEXITCODE -ne 0) { throw 'NSIS installer build failed' }
        if ($PfxPath) { Sign-PackageFile $setup }
        Move-Item -LiteralPath $setup -Destination $out -Force
        Write-Output (Join-Path $out "$base-setup.exe")
    }
    Move-Item -LiteralPath $zip -Destination $out -Force
    Write-Output (Join-Path $out "$base.zip")
}
finally {
    Pop-Location
    if ($work) { Remove-Item -LiteralPath $work -Recurse -Force }
}
