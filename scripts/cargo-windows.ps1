# Windows desktop build/test entry point. Keep stdout for Cargo's JSON messages.
$ErrorActionPreference = 'Stop'
if ($env:OS -ne 'Windows_NT') { throw 'Requires Windows' }
if ($args[0] -notin 'build', 'test' -or $args -notcontains '--locked') {
    throw 'Expected build or test with --locked'
}

# Include every path as well as its bytes. Check the extracted tree after
# applying the patch and on cache hits (including Actions cache restores).
function Get-TreeHash($directory) {
    $files = [IO.Directory]::GetFiles($directory, '*', 'AllDirectories')
    [Array]::Sort($files, [StringComparer]::Ordinal)
    $lines = foreach ($file in $files) {
        $file.Substring($directory.Length) + ':' + (Get-FileHash -LiteralPath $file).Hash
    }
    $bytes = [Text.Encoding]::UTF8.GetBytes($lines -join "`n")
    [BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash($bytes)).Replace('-', '')
}

Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    $crate = 'webrtc-sys-0.4.0'
    $checksum = '18083241b90ba273fb00d16629897f0dffb5614b5cc7e0a2f9efe4e628d4799b'
    $expected = '10B03FDECBF07F3CA5AFA6C392CD2F4FCA15CA090188D9B801FA8BFB94248093'
    $lock = (Get-Content Cargo.lock -Raw).Replace("`r", '')
    $entry = @"
[[package]]
name = "webrtc-sys"
version = "0.4.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "$checksum"
"@
    if (!$lock.Contains($entry.Replace("`r", ''))) { throw "$crate does not match Cargo.lock" }

    $source = (Get-Item crates/desktop/windows-h264).FullName
    $patch = Join-Path $source webrtc-sys.patch
    if ((Get-FileHash $patch).Hash -ne '18643F143130CC94E7E90D90312DB63EF090D2094B780D7194E4889A9EE7139F') {
        throw "Unexpected $crate patch"
    }
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
    $target = (New-Item -Force -ItemType Directory $target).FullName
    $overlay = Join-Path $target "$crate-$($expected.Substring(0, 12))"
    # rust-cache can prune every file while retaining the directory tree.
    # Any remaining file, even nested or hidden, requires full verification.
    if (!(Test-Path -LiteralPath $overlay) -or
        [IO.Directory]::GetFiles($overlay, '*', 'AllDirectories').Length -eq 0) {
        # Let Cargo populate its normal cache. Never modify registry sources.
        cargo tree --locked -p ripcord-desktop -i webrtc-sys --depth 0 | Out-Null
        if ($LASTEXITCODE) { throw 'Could not resolve locked desktop dependencies' }
        $cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$HOME\.cargo" }
        $archive = Join-Path $cargoHome "registry\cache\index.crates.io-1949cf8c6b5b557f\$crate.crate"
        if ((Get-FileHash $archive).Hash -ne $checksum) { throw "Unexpected $crate archive" }
        $temp = New-Item -ItemType Directory (Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid()))
        try {
            & "$env:SystemRoot\System32\tar.exe" -xf $archive -C $temp.FullName
            if ($LASTEXITCODE) { throw "Cannot extract $crate" }
            $stage = Join-Path $temp.FullName $crate
            git -c core.autocrlf=false -C $stage apply --no-index $patch
            if ($LASTEXITCODE) { throw "Cannot patch $crate" }
            Copy-Item "$source\mf" "$stage\src" -Recurse
            $actual = Get-TreeHash $stage
            if ($actual -ne $expected) { throw "Unexpected patched $crate sources: $actual" }
            New-Item -Force -ItemType Directory $overlay | Out-Null
            Copy-Item "$stage\*" $overlay -Recurse -Force
        } finally {
            Remove-Item $temp.FullName -Recurse -Force
        }
    }
    if ((Get-TreeHash $overlay) -ne $expected -or
        (Get-TreeHash "$source\mf") -ne (Get-TreeHash "$overlay\src\mf")) {
        throw "Unexpected staged $crate sources in $overlay or windows-h264/mf"
    }

    $config = "paths=['$($overlay.Replace('\','/'))']"
    $resolved = cargo --config $config tree --locked --color never -p ripcord-desktop -i webrtc-sys --depth 0
    if ($LASTEXITCODE -or "$resolved" -ne "webrtc-sys v0.4.0 ($overlay)") {
        throw "Cargo did not select $overlay (resolved: $resolved)"
    }
    # GPUI's test-support records selector bounds only with debug assertions.
    # Its macros must use the same setting to provide inspector reflection.
    $testProfile = @()
    if ($args[0] -eq 'test' -and $args -contains '--release') {
        $testProfile = @(
            '--config', 'profile.release.package.gpui-pre.debug-assertions=true',
            '--config', 'profile.release.package.gpui-pre-macros.debug-assertions=true'
        )
    }
    cargo --config $config @testProfile @args
    if ($LASTEXITCODE) { throw "Windows desktop cargo $($args[0]) failed ($LASTEXITCODE)" }
} finally {
    Pop-Location
}
