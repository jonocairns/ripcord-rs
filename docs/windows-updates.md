<!-- page: download -->
# Download Ripcord

Already installed? [Check for updates](#automatic-updates).

## Installing and upgrading

[Download Ripcord for Windows x64](https://github.com/jonocairns/ripcord-rs/releases/download/windows-stable/Ripcord-windows-x64-setup.exe)

Double-click `Ripcord-windows-x64-setup.exe` to install Ripcord. You don't need administrator access.

<details>
<summary>Verify the download with SHA-256 (optional)</summary>

The checksum detects damaged downloads. It can't verify the publisher.

Before opening the installer, save it and the [SHA-256 checksum](https://github.com/jonocairns/ripcord-rs/releases/download/windows-stable/Ripcord-windows-x64-setup.exe.sha256) in a new, empty folder. Keep the original filenames.

Open that folder in File Explorer. Type `powershell` in the address bar and press **Enter**. Paste these lines and press **Enter**:

```powershell
$file = '.\Ripcord-windows-x64-setup.exe'
$hash = (Get-FileHash $file -Algorithm SHA256).Hash
$hash -and $hash -eq ((Get-Content "$file.sha256") -split ' ')[0]
```

`True` means the files match. If you see `False` or an error, **don't run the installer**. Download both files again into a new folder and repeat the check.

</details>

<details>
<summary>Windows says “Unknown publisher” or “Windows protected your PC”</summary>

Ripcord uses a self-signed certificate, so Windows can't confirm the publisher. Only choose **More info → Run anyway** in SmartScreen if you trust the source. If Smart App Control or your organisation blocks setup, stop. Don't disable protections or install a certificate into your trusted roots.

</details>

## Connect to your community

Open **Ripcord** from the Start menu. If you see both **Ripcord** and **Ripcord Desktop**, open **Ripcord Desktop**.

Enter your host's server address, including `https://`, and choose **Continue**. Check the server name and address, then [join with an invite](https://ripcord.here/docs/join/#create-your-account) or **Sign in**.

<details>
<summary>I already have the old Electron app</summary>

Setup renames the old shortcut to **Ripcord (Legacy)** when it can identify it safely. If the new shortcut is missing, open `%LOCALAPPDATA%\Programs\Ripcord\Ripcord.exe`.

If the 0.3.0 or 0.5.0 installer stops at a shortcut conflict, press **Win+R**, enter `shell:programs` and rename the old shortcut to **Ripcord (Legacy)** before retrying.

</details>

## Automatic updates

Ripcord for Windows checks for signed updates automatically. To check now, open **Settings → Desktop updates**. When an update is ready, choose **Restart now** or **Later** to install when you quit.

If you see **Update blocked**, Ripcord couldn't verify the update. Don't install it from another link. Contact the release owner.

Preview, portable and development builds need manual upgrades. Quit Ripcord before running setup. Upgrading or uninstalling keeps your settings and saved sign-in. To remove a saved session, sign out first.
