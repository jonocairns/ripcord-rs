# Downloads webrtc-sys 0.4.0 from crates.io into vendor/webrtc-sys and applies
# patches/webrtc-sys-0.4.0-mf.patch: livekit/rust-sdks#1282 (Media Foundation
# H.264 encode and decode) plus this spike's fixes. Cargo.toml patches
# crates.io's webrtc-sys with that directory.
$ErrorActionPreference = 'Stop'

$version = '0.4.0'
$sha256 = '18083241b90ba273fb00d16629897f0dffb5614b5cc7e0a2f9efe4e628d4799b'
$dest = Join-Path $PSScriptRoot 'vendor\webrtc-sys'
$patch = Join-Path $PSScriptRoot "patches\webrtc-sys-$version-mf.patch"

if (Test-Path $dest) {
    Write-Host "$dest already exists; delete it to fetch again."
    exit 0
}

$tmp = Join-Path ([IO.Path]::GetTempPath()) "webrtc-sys-$([guid]::NewGuid())"
New-Item -ItemType Directory $tmp | Out-Null
try {
    $crate = Join-Path $tmp "webrtc-sys-$version.crate"
    Invoke-WebRequest "https://static.crates.io/crates/webrtc-sys/webrtc-sys-$version.crate" -OutFile $crate
    $actual = (Get-FileHash $crate -Algorithm SHA256).Hash.ToLower()
    if ($actual -ne $sha256) {
        throw "webrtc-sys-$version.crate has sha256 $actual, expected $sha256"
    }
    tar -xzf $crate -C $tmp
    if ($LASTEXITCODE -ne 0) { throw "tar failed" }
    New-Item -ItemType Directory (Split-Path $dest) -Force | Out-Null
    Move-Item (Join-Path $tmp "webrtc-sys-$version") $dest
} finally {
    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
}

# Inside a repository git apply reads patch paths from the repository root
# and silently skips the rest, so point it at the vendored directory.
$top = git -C $PSScriptRoot rev-parse --show-toplevel
$prefix = git -C $PSScriptRoot rev-parse --show-prefix
git -C $top apply --whitespace=nowarn --directory="${prefix}vendor/webrtc-sys" $patch
if ($LASTEXITCODE -ne 0) {
    Remove-Item $dest -Recurse -Force
    throw "applying $patch failed"
}
Write-Host "Patched webrtc-sys $version is in $dest"
