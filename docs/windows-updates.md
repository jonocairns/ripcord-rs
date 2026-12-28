# Windows installation and updates

The public Windows x64 installer has no preconfigured server. Ask your host privately for the HTTPS address and enter it at first sign-in. [Preview](preview.md) uses a separate profile and can contain a private address. Never upload Preview packages, a configured directory or its `server.txt` to a public release.

## Installing and upgrading

Download [Ripcord 0.3.0 for Windows x64](https://github.com/jonocairns/ripcord-rs/releases/download/v0.3.0/Ripcord-0.3.0-windows-x64-setup.exe). Ripcord signs the app and setup with a self-signed certificate, so Windows may show **Unknown publisher**. Before running setup, open PowerShell in the download folder and run:

```powershell
Get-FileHash .\Ripcord-0.3.0-windows-x64-setup.exe -Algorithm SHA256
```

The hash for **0.3.0 only** must match `026faa43a4d94d1c012e6901b0d41cea192c9c4034cbdd542cfe515310bee6d2` (ignore letter case). If it differs, don't run the file. Don't install a certificate into your trusted roots.

If SmartScreen shows **Windows protected your PC**, choose **More info → Run anyway** only after verifying the hash. If Smart App Control or your organisation blocks setup, stop. Don't disable security protections to install Ripcord.

Setup installs for the current user in `%LOCALAPPDATA%\Programs\Ripcord`, adds a Start menu shortcut and registers an uninstaller. It doesn't need administrator access. Close Ripcord before upgrading manually. If an older Electron installation owns the same location or shortcut, resolve that conflict first. Setup won't replace an unknown installation.

Ripcord keeps settings and session metadata in `%APPDATA%\Ripcord` and credentials in the Windows vault. Upgrades and uninstall leave them alone. Sign out first to remove a saved session. Preview has a separate profile. Portable ZIPs, Preview builds, development builds, macOS and Linux require manual upgrades.

Installed stable x64 builds with a trusted key check on startup and every six hours. Ripcord downloads newer verified versions in the background and retries temporary failures after 15, 30 and 45 seconds.

Hover over or tab to the update icon beside Settings (in the title bar when signed out) to see download progress or preview the release notes. Open **Settings → Desktop updates** for the full notes or to check manually. When the icon shows a check mark, select it and choose **Restart now** to install immediately. **Later** keeps Ripcord running and installs on normal quit without reopening. Closing a pop-out isn't quitting.

An ordinary download failure lets you retry or open the verified release's installer link. **Update blocked** means Ripcord couldn't verify the update. Don't install a copy from another link. Check with the release owner. If setup fails, check for another running copy and enough disk space, then reopen Ripcord and check again.

## Test without publishing

Use an x64 Windows developer shell with Visual Studio C++ Build Tools, Windows SDK, rustup, Git for Windows and NSIS 3 on `PATH`. From the repo root:

```powershell
./scripts/test-windows-installer.ps1
./scripts/desktop-windows.ps1 -Installer
```

The first command uses a temporary signing certificate, a small test app and a unique installation identity. The second builds the actual **unsigned** ZIP and setup in `target/release`. Without [public keys](../crates/desktop/update-keys.txt) the app never polls. Use `-Prebuilt` only with a fresh stable release executable from that same revision. `-Preview` stays ZIP-only. Run `bash scripts/windows/release-test.sh` on Linux with Node, OpenSSL, xxd and jq to test the signature and feed switch against disposable files.

Before rollout, rehearse two actual release builds in an isolated Windows account. Use disposable signing keys, the same `-InstallerTestId` (a fresh 32-digit hexadecimal GUID) for both builds and a scratch `RIPCORD_DESKTOP_DIR`. In the test source copy only, compile in the test public key and point `DOWNLOADS` at a local HTTPS fixture with its own trusted test certificate. Mirror the two paths below. Never add a runtime feed or key override. Sign the final installer bytes with `node scripts/windows/sign-update.mjs dist` from the newer checkout, supplying the test key and `UPDATE_NOTES` through the environment.

1. Install the older build, change an appearance setting and sign in to a test server. Serve changed notes, a wrong signature and then modified installer bytes. Check that each is blocked and that quitting leaves the old installation intact.
2. Serve the original files. Check progress, notes, normal quit with no relaunch, then the installed version and saved settings and session. Repeat from the older build with **Restart now** and check that only one new app opens.
3. Confirm the new app doesn't download itself, and Preview and portable copies don't contact the fixture. Uninstall and check the profile survives. Discard the test keys, packages and account.

## Maintain the stable channel separately

Complete the [public distribution checks](../PRD.md#each-distribution-stage-has-its-own-checks) before release. Restrict the two GitHub environments below to reviewed `main` runs and require owner approval. Use environment secrets, never repository-wide signing secrets.

**Choose how users will trust the first install.** The bundled signing step supports exportable PFX files, like the original private signing setup. A self-signed certificate can trigger an unknown publisher warning. Ed25519 protects subsequent updates only. For a publicly trusted certificate, integrate the provider's hardware-backed or cloud signing step for both the app and setup before rollout. Do not export a hardware key.

1. For private signing, in `windows-authenticode` configure `WINDOWS_PFX_BASE64` (base64 PFX with a code-signing private key), `WINDOWS_PFX_PASSWORD` and the `WINDOWS_TIMESTAMP_URL` variable (RFC 3161).
2. Generate a dedicated Ed25519 key offline. Put the private PKCS#8 PEM in `windows-stable` as `DESKTOP_UPDATE_SIGNING_KEY`. Commit **only** the raw 32-byte public key as 64 lowercase hexadecimal characters per line in `crates/desktop/update-keys.txt` before tagging. For example, extract a public pin with `openssl pkey -in key.pem -pubout -outform der | tail -c 32 | xxd -p -c 32`. Keep the private key outside the checkout and Actions artifacts.
3. Create a public GitHub **prerelease** named `windows-stable` with that tag, separate from version tags and the latest release. This channel holds only `windows-x64.json`. Both the channel and versioned releases must allow asset uploads. Protect release tags against changes.
4. After the normal release PR publishes `vX.Y.Z`, run [Publish stable Windows update](../.github/workflows/windows-stable.yml) from `main` as the owner. Enter the current `X.Y.Z` and public plain-text notes (up to 16 KiB). Approve the reviewed revision and inspect the signed setup artifact before approving publication. This publishes an installer and updates all eligible clients.

The workflow resolves the current published tag on `main`, builds without Preview, then signs the app and setup on a separate Windows runner. A fresh Linux runner signs the metadata without executing the installer. The installer goes to `releases/download/vX.Y.Z/Ripcord-X.Y.Z-windows-x64-setup.exe` first. The workflow reads it back and compares it byte for byte before replacing `releases/download/windows-stable/windows-x64.json`. If the feed switch fails, retry the failed job with the same artifact. A different installer needs a new version. A missing feed delays checks; it doesn't authorise an update.

The [signer](../scripts/windows/sign-update.mjs) and [client](../crates/desktop/src/updates/feed.rs) bind the product, architecture, version, exact filename, SHA-512 of the signed installer and SHA-256 of the UTF-8 notes. The client verifies this Ed25519 signature independently of Authenticode, derives the download URL, checks the bytes and checks again before launch. Servers cannot nominate update sources.

For planned rotation, ship both public keys while signing with the old key. Allow time for adoption before switching. Clients that miss that bridge need a manual upgrade. If a key leaks, stop publication, revoke access and distribute a trusted replacement installer out of band. Removing a key from the repository cannot revoke it inside installed copies.
