# On disposable Actions runners only. Use the same compiler in CI and signing.
$ErrorActionPreference = 'Stop'
$zip = Join-Path $env:RUNNER_TEMP nsis.zip
# SourceForge serves a download page to Invoke-WebRequest's browser user agent.
curl.exe -fsSL --retry 3 --max-time 180 'https://downloads.sourceforge.net/project/nsis/NSIS%203/3.13/nsis-3.13.zip' -o $zip
if ($LASTEXITCODE -or (Get-FileHash $zip).Hash -ne 'ba63dffc4410ee89193e1cb5a41989991bd77c61068da17e3156d136b7b0b3d8') {
    throw 'Unexpected NSIS archive'
}
Expand-Archive $zip $env:RUNNER_TEMP
Join-Path $env:RUNNER_TEMP 'nsis-3.13\Bin' >> $env:GITHUB_PATH
