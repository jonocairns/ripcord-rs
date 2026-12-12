# Preview deployments

Push trusted changes to `preview`. GitHub Actions builds the Windows x64 ZIP, ad hoc signed Apple Silicon DMG, iOS device archive and Linux amd64 server. Only the owner's pushes and reruns can publish. No Mac needs to stay awake.

The `preview-packages` prerelease is a rolling download mirror. The image is generic. Both desktop clients include `server.txt`, so the runners encrypt them with Tycho's public certificate before uploading. The signed iOS app goes only to internal TestFlight. Never publish the decrypted downloads, archive, server address or private keys.

## Configure GitHub

Restrict the `preview` environment to the `preview` branch. Set secret `RIPCORD_PREVIEW_URL` to the LAN HTTP URL including port 4992, variable `PREVIEW_RECIPIENT` to the PEM certificate from Tycho, and variable `APPLE_TEAM_ID` to the signing team ID.

For TestFlight, add environment secrets `ASC_PRIVATE_KEY` (the complete .p8 file), `ASC_KEY_ID` and `ASC_ISSUER_ID` for an App Store Connect team key with automatic signing and upload access. Without the key the workflow verifies an unsigned device archive and warns instead of uploading. The workflow run number is the build number. Avoid rerunning an upload Apple already accepted. Only `io.github.jonocairns.ripcord.preview` can be exported, for internal testing only. Check processing in [App Store Connect](https://appstoreconnect.apple.com/apps/6846299752/testflight/ios). Enable automatic distribution for the internal Ripcord Preview group or add builds to it manually.

## Tycho pulls over HTTPS

Unraid runs `bash /boot/config/ripcord-preview/pull.sh` every five minutes via `/boot/config/plugins/dynamix/ripcord-preview.cron`. This uses public GitHub API metadata and release assets, with no SSH or registry credentials in CI. It requires the existing Preview bridge container and data bind. The installed directory contains reviewed copies of `pull.sh` and `tycho.sh`, the private LAN IPv4 in `ip`, and a dedicated RSA key and certificate (`recipient.key` and `recipient.pem`). Keep the key on Tycho. After changing these scripts, review and copy them to Tycho separately. A push never replaces the root scripts.

Tycho compares every download with the SHA-256 digest of the matching raw Actions artifact from the successful push at the branch head. It verifies the image tag, ID and revision, checks the LAN bindings, backs up the stopped server's data and starts the replacement. An unhealthy `/healthz` or failed database check triggers rollback. The previous container stays stopped after a successful upgrade.

The private ZIP, DMG and `revision` are in `/mnt/cache/appdata/ripcord-preview-deploy/latest/`. Copy them from a trusted machine with `scp 'tycho:/mnt/cache/appdata/ripcord-preview-deploy/latest/Ripcord-Preview-*' .`. No download port is exposed.

## Recover a failed deployment

Check Unraid's syslog for `ripcord-preview`. Network and download failures retry. Once a swap begins, a failed revision pauses until the next push or removal of `/mnt/cache/appdata/ripcord-preview-deploy/attempt` after fixing the cause. Run the installed pull script to check immediately. An identical healthy image requires no restart.

For manual rollback, pause the cron entry, stop and rename the failed `ripcord-preview`, rename `ripcord-preview-previous` back to `ripcord-preview`, start it and verify `/healthz`. Restore `/mnt/cache/appdata/ripcord-preview.backup.tgz` only with Preview stopped. Keep the current data separately to avoid losing new writes. Run `update_cron` after changing the cron file.
