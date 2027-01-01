# Run on Windows x64 with Git for Windows, the Windows SDK and NSIS 3.
# A unique compile-time identity keeps the installer, HKCU and Start menu
# separate from real installs. Never launch the actual desktop app here.
$ErrorActionPreference = 'Stop'
$id = [guid]::NewGuid().ToString('N')
$name = "Ripcord-Test-$id"
$install = "$env:LOCALAPPDATA\Programs\$name"
$registration = "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$name"
$shortcut = "$([Environment]::GetFolderPath('Programs'))\$name.lnk"
$alternate = "$([Environment]::GetFolderPath('Programs'))\$name Desktop.lnk"
$legacy = "$([Environment]::GetFolderPath('Programs'))\$name (Legacy).lnk"
$electron = "HKCU:\Software\$name-Electron"
$root = Join-Path ([IO.Path]::GetTempPath()) "Ripcord test $id"
$out = "$root\target\release"
$package = "$root\scripts\desktop-windows.ps1"
$openssl = "$env:ProgramFiles\Git\usr\bin\openssl.exe"
$target, $preview, $password = $env:CARGO_TARGET_DIR, $env:RIPCORD_PREVIEW_URL, $env:RIPCORD_PFX_PASSWORD
$temp, $tmp = $env:TEMP, $env:TMP

function Build-Package($version) {
    Set-Content "$root\crates\desktop\Cargo.toml" "version = `"$version`"" -Encoding ascii
    # A relaunch leaves evidence of which payload actually ran.
    Set-Content "$root\fixture.cs" @"
using System.IO;
class Fixture {
    static void Main() {
        File.AppendAllText(@"$root\launches", "$version");
    }
}
"@ -Encoding UTF8
    & "$env:windir\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /platform:x64 /target:winexe "/out:$out\ripcord-desktop.exe" "$root\fixture.cs"
    if ($LASTEXITCODE) { throw 'Compiling fixture failed' }
    & $package -Installer -Prebuilt -InstallerTestId $id -PfxPath "$root\test.pfx" | Out-Host
    $setup = "$out\Ripcord-$version-windows-x64-setup.exe"
    if ((Get-Item $setup).VersionInfo.ProductName -ne $name) {
        throw 'Refusing to run an installer without the isolated test identity'
    }
    $zip = "$out\Ripcord-$version-windows-x64.zip"
    Expand-Archive $zip "$root\$version"
    $portable = "$root\$version\Ripcord"
    if ((Test-Path "$portable\server.txt") -or (Test-Path "$portable\ripcord-installed.txt")) {
        throw 'Stable portable ZIP contains private configuration or an install marker'
    }
    foreach ($file in $setup, "$portable\Ripcord.exe") {
        $signature = Get-AuthenticodeSignature -LiteralPath $file
        if ($signature.SignerCertificate.Subject -ne "CN=$name" -or $signature.Status -eq 'HashMismatch') {
            throw "Missing or corrupt test signature: $file"
        }
    }
    return $setup
}

function Check-Install($version) {
    if ((Get-ItemProperty $registration).DisplayVersion -ne $version -or
        (Get-Content "$install\ripcord-installed.txt" -Raw).Trim() -ne $version -or
        !(Test-Path $shortcut) -or (Test-Path "$install\server.txt")) {
        throw "Wrong registration or installed files for $version"
    }
    foreach ($file in 'Ripcord.exe','Figtree-LICENSE.txt','LiveKit-H264-LICENSE.txt','DPDFNet-LICENSE.txt','NOTICE.txt','onnxruntime-LICENSE.txt') {
        if ((Get-FileHash "$install\$file").Hash -ne (Get-FileHash "$root\$version\Ripcord\$file").Hash) {
            throw "Installed $file does not match $version"
        }
    }
}

function Run-Setup($path, $options, [switch]$Reject) {
    $process = Start-Process $path -ArgumentList "/S $options" -PassThru
    if (!$process.WaitForExit(60000) -or ($process.ExitCode -ne 0) -ne $Reject.IsPresent) {
        throw "Unexpected setup result: $path $options (exit $($process.ExitCode))"
    }
}

$backup = "$install.setup-00ACD123"
$disposable = $registration, $shortcut, $alternate, $legacy, $electron, $install, $backup, $root
if (Test-Path -LiteralPath $disposable | Where-Object { $_ }) { throw 'Test identity collision' }
New-Item -ItemType Directory $out | Out-Null
Push-Location $root
try {
    $env:CARGO_TARGET_DIR = "$root\target"
    $env:RIPCORD_PREVIEW_URL = 'https://private.example.test'
    $env:RIPCORD_PFX_PASSWORD = [guid]::NewGuid().ToString('N')
    foreach ($path in 'scripts\desktop-windows.ps1','scripts\desktop-windows.nsi','scripts\preview\check-url.sh',
        'assets\fonts\figtree\OFL.txt','assets\voice-filter\*.txt','crates\desktop\windows-h264\LICENSE') {
        New-Item -Force -ItemType Directory (Split-Path $path) | Out-Null
        Copy-Item "$PSScriptRoot\..\$path" (Split-Path $path)
    }
    # Neither import nor trust the disposable signing certificate.
    & $openssl req -x509 -newkey rsa:2048 -nodes -quiet -days 1 -subj "/CN=$name" -addext extendedKeyUsage=codeSigning -keyout key.pem -out cert.pem
    if ($LASTEXITCODE) { throw 'Creating test certificate failed' }
    & $openssl pkcs12 -export -inkey key.pem -in cert.pem -out test.pfx -passout env:RIPCORD_PFX_PASSWORD
    if ($LASTEXITCODE) { throw 'Creating test PFX failed' }

    $first = Build-Package '0.9.9'
    $next = Build-Package '0.10.0'
    $last = Build-Package '1.0.0'
    $env:RIPCORD_PFX_PASSWORD = $null
    & $package -Preview -Prebuilt | Out-Host
    Expand-Archive "$out\Ripcord Preview-1.0.0-windows-x64.zip" preview
    if ((Get-Content 'preview\Ripcord Preview\server.txt' -Raw) -ne $env:RIPCORD_PREVIEW_URL) {
        throw 'Preview lost its HTTPS origin'
    }

    # NSIS launches a temporary copy of the uninstaller. Concurrent runs
    # must not share its ~nsu*.tmp directories, even with different test IDs.
    $env:TEMP = $env:TMP = $root
    New-Item -ItemType Directory $install | Out-Null
    Set-Content "$install\Ripcord.exe" 'other install'
    Run-Setup $first '' -Reject
    if ((Get-Content "$install\Ripcord.exe") -ne 'other install') { throw 'Overwrote another install' }
    Remove-Item "$install\Ripcord.exe"
    Remove-Item $install

    # A matching executable name alone doesn't make a shortcut Electron's.
    New-Item $electron | Out-Null
    Set-ItemProperty $electron ShortcutName $name
    Set-ItemProperty $electron InstallLocation "$root\0.10.0\Ripcord"
    $shell = New-Object -ComObject WScript.Shell
    $other = $shell.CreateShortcut($shortcut)
    $other.TargetPath = "$root\0.9.9\Ripcord\Ripcord.exe"
    $other.Save()
    $original = (Get-FileHash $shortcut).Hash
    Copy-Item $shortcut $alternate
    Run-Setup $first '' -Reject
    if ((Test-Path $registration) -or (Test-Path $install) -or
        (Get-FileHash $alternate).Hash -ne $original) { throw 'Claimed an occupied shortcut' }
    Remove-Item $alternate

    Run-Setup $first ''
    Run-Setup $next ''
    if ((Get-ItemProperty $registration).DisplayName -ne "$name Desktop" -or
        $shell.CreateShortcut($alternate).TargetPath -ne "$install\Ripcord.exe" -or
        (Get-FileHash $shortcut).Hash -ne $original) { throw 'Wrong shortcut after side-by-side upgrade' }
    Start-Process "$install\Uninstall.exe" '/S' -Wait
    if ((Test-Path $alternate) -or (Test-Path $registration) -or (Test-Path $install) -or
        (Get-FileHash $shortcut).Hash -ne $original) { throw 'Removed the wrong shortcut on uninstall' }

    # Electron's uninstaller builds both shortcut paths from ShortcutName.
    Set-ItemProperty $electron InstallLocation "$root\0.9.9\Ripcord"
    Move-Item $shortcut $legacy # Manual rename leaves Electron claiming the old name.
    Run-Setup $first ''
    if ((Test-Path $shortcut) -or !(Test-Path $alternate) -or (Get-FileHash $legacy).Hash -ne $original) {
        throw 'Claimed a shortcut still reserved by Electron'
    }
    Start-Process "$install\Uninstall.exe" '/S' -Wait
    Move-Item $legacy $shortcut

    Copy-Item $shortcut "$root\$name.lnk"
    New-Item $registration | Out-Null # Force failure after creating the new shortcut.
    Run-Setup $first '' -Reject
    if ((Get-FileHash $shortcut).Hash -ne $original -or (Test-Path $legacy) -or
        (Get-ItemProperty $electron).ShortcutName -ne $name -or !(Test-Path "$root\$name.lnk")) {
        throw 'Failed setup did not restore Electron shortcuts'
    }
    # Keep both links under the one name Electron will use on uninstall.
    foreach ($locked in 'menu', 'desktop') {
        $signal = "$root\$name-lock-$locked"
        New-Item -ItemType File $signal | Out-Null
        Run-Setup $first '' -Reject
        Remove-Item $signal
        if ((Get-ItemProperty $electron).ShortcutName -ne "$name (Legacy)" -or
            (Get-FileHash $legacy).Hash -ne $original -or
            (Get-FileHash "$root\$name (Legacy).lnk").Hash -ne $original -or
            (Test-Path "$root\$name.lnk") -or (Test-Path $install)) {
            throw "Inconsistent Electron shortcuts after blocked $locked rollback"
        }
        if ($locked -eq 'menu') {
            if ($shell.CreateShortcut($shortcut).TargetPath -ne "$install\Ripcord.exe") {
                throw 'Rollback overwrote the locked Start menu shortcut'
            }
            Remove-Item $shortcut
        }
        Move-Item $legacy $shortcut
        Move-Item "$root\$name (Legacy).lnk" "$root\$name.lnk"
        Set-ItemProperty $electron ShortcutName $name
    }
    Remove-Item $registration
    Run-Setup $first ''
    Check-Install '0.9.9'
    Run-Setup $next ''
    if ((Get-ItemProperty $registration).DisplayName -ne $name -or
        $shell.CreateShortcut($shortcut).TargetPath -ne "$install\Ripcord.exe" -or
        (Get-ItemProperty $electron).ShortcutName -ne "$name (Legacy)" -or
        (Get-FileHash "$root\$name (Legacy).lnk").Hash -ne $original -or
        (Get-FileHash $legacy).Hash -ne $original) { throw 'Incorrect Electron migration' }
    Start-Process "$install\Uninstall.exe" '/S' -Wait
    if ((Test-Path $shortcut) -or (Get-FileHash $legacy).Hash -ne $original) {
        throw 'Uninstall did not preserve Electron'
    }

    Run-Setup $first '/RESTART' -Reject
    Run-Setup $first ''
    Check-Install '0.9.9'

    # Simulate a setup interrupted just after taking the old app out of service.
    New-Item -ItemType Directory $backup | Out-Null
    Set-Content "$install\ripcord-setup.txt" '00ACD123:0.9.9' -NoNewline -Encoding ascii
    Set-Content "$backup\previous.txt" "${name}:00ACD123:0.9.9" -NoNewline -Encoding ascii
    Move-Item "$install\Ripcord.exe" "$backup\Ripcord.exe.old"
    Run-Setup $first '' -Reject
    Check-Install '0.9.9'
    if (Test-Path $backup) { throw 'Setup left an interrupted transaction behind' }
    Run-Setup $next ''
    Check-Install '0.10.0'
    Remove-Item "$install\Ripcord.exe"
    Start-Process "$install\Uninstall.exe" '/S' -Wait
    if ((Test-Path $install) -or (Test-Path $registration) -or (Test-Path $shortcut)) {
        throw 'Could not uninstall after app quarantine'
    }

    Run-Setup $first ''
    Remove-Item $install -Force -Recurse
    Run-Setup $next '/UPDATEPID=4294967295' -Reject
    Run-Setup $first ''
    Check-Install '0.9.9'
    Set-Content "$install\keep.txt" 'user data'
    $lock = [IO.File]::OpenRead("$install\NOTICE.txt")
    try { Run-Setup $next '' -Reject } finally { $lock.Dispose() }
    Check-Install '0.9.9'

    Remove-Item "$install\NOTICE.txt"
    $quitting = Start-Process powershell.exe '-NoProfile -Command Start-Sleep 3' -WorkingDirectory $temp -WindowStyle Hidden -PassThru
    Run-Setup $next "/UPDATEPID=$($quitting.Id)"
    if (!$quitting.HasExited) { throw 'Setup did not wait for quit' }
    Check-Install '0.10.0'
    Run-Setup $next "/UPDATEPID=$($quitting.Id) /RESTART" -Reject
    Run-Setup $first '' -Reject
    Run-Setup $last '/UPDATEPID=invalid /RESTART' -Reject
    Check-Install '0.10.0'
    if (Test-Path launches) { throw 'Unrequested restart' }

    Run-Setup $last "/UPDATEPID=$($quitting.Id) /RESTART"
    Check-Install '1.0.0'
    for ($i = 0; $i -lt 100 -and !(Test-Path launches); $i++) { Start-Sleep -Milliseconds 100 }
    # The fixture writes launches before it releases Ripcord.exe. Uninstall rejects a running app.
    Get-Process -Name Ripcord -ErrorAction SilentlyContinue |
        Where-Object { $_.Path -eq "$install\Ripcord.exe" } | Wait-Process -Timeout 10
    if ((Get-Content launches -Raw) -ne '1.0.0') { throw 'Wrong app launched after update' }
    Start-Process "$install\Uninstall.exe" '/S' -Wait
    if ((Get-Content "$install\keep.txt") -ne 'user data' -or (Get-ChildItem $install -Force).Count -ne 1 -or
        (Test-Path $registration) -or (Test-Path $shortcut)) { throw 'Uninstall left files or removed user data' }
    Run-Setup $last "/UPDATEPID=$($quitting.Id) /RESTART" -Reject
    if (Test-Path "$install\Ripcord.exe") { throw 'Stale update restored an uninstalled app' }
    Write-Host 'Windows installer checks passed'
} finally {
    Pop-Location
    $env:TEMP, $env:TMP = $temp, $tmp
    $env:CARGO_TARGET_DIR, $env:RIPCORD_PREVIEW_URL, $env:RIPCORD_PFX_PASSWORD = $target, $preview, $password
    foreach ($path in $disposable) {
        if (Test-Path -LiteralPath $path) { Remove-Item -LiteralPath $path -Recurse -Force }
    }
}
