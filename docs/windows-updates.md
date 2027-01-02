<!-- page: download -->
# Download Ripcord

Windows x64 is the only platform with a public installer. Newer [release notes](https://github.com/jonocairns/ripcord-rs/releases) don’t always come with a download. There’s no browser client.

## Installing and upgrading

[Download Ripcord for Windows x64](https://github.com/jonocairns/ripcord-rs/releases/download/windows-stable/Ripcord-windows-x64-setup.exe)

[Download the SHA-256 checksum](https://github.com/jonocairns/ripcord-rs/releases/download/windows-stable/Ripcord-windows-x64-setup.exe.sha256) from the same GitHub release. It detects a damaged or mismatched download, but it can't verify the publisher. If you already have Ripcord, use its [signed automatic updates](#automatic-updates) instead.

**Check the installer before opening it.** Save both files in an empty folder so your browser keeps the original filenames. Open PowerShell there and run:

```powershell
$file = '.\Ripcord-windows-x64-setup.exe'
$hash = (Get-FileHash $file -Algorithm SHA256).Hash
$hash -and $hash -eq ((Get-Content "$file.sha256") -split ' ')[0]
```

If you see `False` or an error, don't run the installer. Download both files again into an empty folder and retry. If the result is `True` and you trust the source, open only `Ripcord-windows-x64-setup.exe` from that folder.

Ripcord uses a self-signed certificate, so Windows may show **Unknown publisher**. If SmartScreen shows **Windows protected your PC**, choose **More info → Run anyway** only if you trust the source and the checksum matches. If Smart App Control or your organisation blocks setup, stop. Don't disable security protections or install a certificate into your trusted roots.

Setup installs for the current user in `%LOCALAPPDATA%\Programs\Ripcord`, adds a Start menu shortcut and registers an uninstaller. It doesn't need administrator access. Close Ripcord before upgrading manually. Setup won't replace another app in the same installation folder.

### If you already have the Electron app

The **0.3.0 and 0.5.0 installers** stop if the older app already has a **Ripcord** Start menu shortcut. Press **Win+R**, enter `shell:programs`, and rename the older app's shortcut to **Ripcord (Legacy)** before running setup. After a manual rename, uninstalling Electron may remove the new shortcut. You can still open `%LOCALAPPDATA%\Programs\Ripcord\Ripcord.exe`.

Installers with automatic shortcut migration keep **Ripcord** for the new app and rename verified Electron shortcuts in the Start menu and on the desktop to **Ripcord (Legacy)**. If setup can't verify ownership or would overwrite a shortcut, it leaves existing shortcuts alone and tries **Ripcord Desktop** for the new app. A later Electron update can reclaim the original shortcut name.

## Connect to your community

Open Ripcord from the Start menu. The installer has no preset server. Enter the HTTPS address your host sent you privately and choose **Continue**. [Join with an invite](https://ripcord.here/docs/join/#create-your-account) or sign in to your existing account.

## Automatic updates

Ripcord keeps settings and session metadata in `%APPDATA%\Ripcord` and credentials in the Windows vault. Upgrades and uninstall leave them alone. Sign out first to remove a saved session. Portable and development builds require manual upgrades.

Installed stable x64 builds with a trusted key check on startup and every six hours. Ripcord downloads newer verified versions in the background and retries temporary failures after 15, 30 and 45 seconds.

Hover over or tab to the update icon beside Settings (in the title bar when signed out) to see download progress or read the release notes. Open **Settings → Desktop updates** for the full notes or to check manually. When the icon shows a check mark, select it and choose **Restart now** to install immediately. **Later** keeps Ripcord running and installs on normal quit without reopening. Closing a pop-out isn't quitting.

After upgrading, check your saved sign-in and settings, then open a conversation and a private attachment. If prompted, sign in again with your password and two-factor code.

An ordinary download failure lets you retry or open the verified release's installer link. **Update blocked** means Ripcord couldn't verify the update. Don't install a copy from another link. Check with the release owner. If setup fails, check for another running copy and enough disk space, then reopen Ripcord and check again.
