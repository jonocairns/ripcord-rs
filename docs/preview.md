# Preview deployments

Merge features without waiting for a deployment. Use conventional commit titles (`feat:`, `fix:`) on `main`. Release Please maintains one PR with the next version and changelog. Check that it includes the changes you want and that its CI passed, then merge it as the owner. **That merge publishes public release notes and a tag, and authorizes private Preview delivery.** Keep private details out of commit titles and release notes.

The release PR updates `version.txt`, the Release Please manifest, the Rust crates and lockfile, and both iOS targets. Run `bash scripts/preview/release-test.sh` with Python 3.11+ and jq to check the versions and rehearse the release gates offline.

When the diff contains only those version bumps and a matching changelog entry, PR CI runs the release checks without rebuilding the apps. Any other change, even a dependency edit in the same lockfile, goes through normal suite selection.

For a full release, Preview checks that the exact push merged the release bot’s PR from this repository. Only the owner can push to `main` or rerun delivery. The desktop binaries, iOS Rust framework and generic server image compile alongside Linux and Windows CI. These intermediate Actions artifacts are public and contain no server address. Only after both suites pass can the workflow publish the GitHub Release. Signing and delivery require its tag to resolve to that merge. Run [Apple tests](../README.md#development) before merging affected changes. Preview does not repeat them or need a personal Mac online.

Feature merges leave the release version unchanged, so they do not interrupt delivery. Wait for that delivery to finish before merging another **release** PR. A newer version on `main` blocks the older release’s upload and transfer. Preview runs are serialized.

After the builds pass, the deploy job connects to Tycho over Tailscale and streams three Actions artifacts. GitHub retains them for one day. No release mirror, registry login, SSH key or polling job is required. The image is generic. Both desktop clients include `server.txt`, so the runners encrypt them with Tycho's public certificate before uploading. The signed iOS app goes to [Ripcord in TestFlight](https://appstoreconnect.apple.com/apps/6845740878/testflight/ios) without a preset server. Never publish the decrypted downloads, archive, server address or private keys.

## Upload only to internal TestFlight

As the owner, open **Actions → Preview packages → Run workflow** on `main`. Leave `swift_sha` blank to build `main`, or supply the full reviewed head SHA of your open PR from this repository to `main`. Sync the branch with `main` first. The PR may only edit existing Swift files directly under `ios/Ripcord`. The workflow, signing scripts, project and Rust core always come from `main`.

Review the exact source and run the selected checks before dispatch. This path skips release CI and ships no server changes, so check compatibility with the deployed server. It uses the same build numbers and signing credentials as full releases. If `main` changes before upload, start a new run on the updated base.

The internal Rippers group has automatic access to all builds, including manual runs. Manual builds cannot go to external testers. These runs do not publish a release, package desktop apps or deploy to Tycho. Never retry an upload Apple has accepted.

## Prepare private HTTPS before the first deployment

Get approval before changing Tycho, DNS, certificates or GitHub. A push cannot update the installed receiver. Rehearse with disposable data and a temporary backend name first. Keep the service LAN-only, including when the proxy also serves public sites. Private DNS alone does not restrict access.

1. Point private DNS at **Nginx Proxy Manager (NPM)**. Use a publicly trusted certificate with the full chain, issued via DNS validation. Confirm Tycho can resolve and reach the proxy on 443, even if the proxy has its own LAN address.
2. Create a dedicated Docker bridge named `ripcord-preview` with a non-overlapping `--subnet` and a smaller `--ip-range` for dynamic addresses. Attach NPM **in addition to** its existing network, with a static `--ip` inside the subnet but outside the dynamic range. Keep NPM’s current default route. Only NPM and Preview should join this bridge. On Unraid preserve user-defined networks and persist the second attachment in the container setup. Verify it survives a restart and container replacement.
3. In NPM forward `/` to `http://ripcord-preview:4991` (use the rehearsal container name during staging). Enable WebSockets for `/ws` and `/rtc`. Restrict access to LAN clients including Tycho. Turn **Cache Assets** off, even for images: private attachments must pass through Ripcord on every request. Disable request logging because voice URLs may contain credentials. Allow 2 GiB uploads plus multipart overhead, disable request buffering and follow the [proxy timeouts](self-hosting.md#put-a-reverse-proxy-with-tls-in-front). Check that NPM resolves the container name through Docker DNS after a replacement. `127.0.0.1` inside NPM refers to NPM itself.
4. Preview trusts only NPM’s static bridge address. Configure NPM to use the connecting address as the last entry in `X-Forwarded-For`. Do not trust LAN clients to set `X-Real-IP`. Check the effective configuration for this host, including inherited real-IP and logging rules.

On the disposable instance, verify that changing client-supplied address headers does not reset the login limit and that a second client still gets its own limit. Download a private image while signed in, then request the same URL without credentials and confirm it returns no image. Check login, chat, uploads, downloads, a call and reconnect on desktop and iOS. Check that a bad certificate blocks clients and renewal restores access. Stop on failure.

For cutover, stop and back up the old server and recreate it with its existing image and data bind on the `ripcord-preview` network only. Remove the HTTP port publication. Keep `RIPCORD_RTC_IP` set to **Tycho’s LAN IPv4** and publish port 41000 (TCP and UDP) on that address for media. The swap refuses a published HTTP port. Confirm `/healthz` over HTTPS from Tycho and both clients before and after the swap. Install the reviewed receiver and configuration below before updating the GitHub secret or pushing to `main`.

Schedule the server and client updates together. Keep a separate pre-upgrade backup: first startup expires old activity and sign-ins and clears the legacy Owner token. A container rollback cannot undo those changes. Check **Overview → Access**: upgrading preserves open registration. Tell testers that HTTP stops working and everyone needs to sign in again. Older clients also lack authenticated downloads and the new Owner reset flow. TestFlight processing can outlast the server deployment. Wait for matching builds and check that an updated client can open an existing attachment. Do not re-enable link-only downloads during the gap.

## Configure GitHub

Before enabling Release Please, finish any outstanding legacy Preview run. Keep the owner-only ruleset for `main`. Create a `release` environment restricted to `main` and install a dedicated GitHub App on this repository only, with Contents, Issues, Pull requests and Workflows read/write. Store `RELEASE_BOT_APP_ID` and `RELEASE_BOT_PRIVATE_KEY` as secrets in that environment. Set repository variable `RELEASE_BOT_USER_ID` to the numeric **bot user** ID from `gh api 'users/APP-SLUG[bot]' --jq .id`, not the App or installation ID.

The App opens PRs so they trigger regular CI. Only the publication job requests Workflows write: [GitHub requires it](https://docs.github.com/en/rest/releases/releases#create-a-release) to tag the approved commit if a subsequent merge changed a workflow. The job publishes the checked-in version and first changelog entry at the exact merge SHA. It ignores edits to the PR title and body.

Before merging the first release PR, install the reviewed `release-sha.sh` and updated `receive.sh` together on Tycho as described below. Keep the existing Preview environment and Tailscale identity. The setup PR itself does not deploy.

Restrict the `preview` environment to the `main` branch. Set secret `RIPCORD_PREVIEW_URL` to the exact private HTTPS origin (lowercase DNS name, no port, path or trailing slash), variable `PREVIEW_RECIPIENT` to the PEM certificate from Tycho, and variable `APPLE_TEAM_ID` to the signing team ID.

For TestFlight, add environment secrets `ASC_PRIVATE_KEY` (the complete .p8 file), `ASC_KEY_ID` and `ASC_ISSUER_ID` for an App Store Connect team key with upload and build read access. Apple team keys apply across apps. The key authenticates uploads. It does not sign the app.

Use one reusable **Apple Distribution** identity for both targets. In [Apple Developer](https://developer.apple.com/account/resources/certificates/list), use an existing certificate whose private key you hold, or create one using a CSR from Keychain Access. Export the identity with its private key as a password-protected `.p12`. Create two **App Store Connect** provisioning profiles with that same certificate, one for `io.github.jonocairns.ripcord` and one for `io.github.jonocairns.ripcord.VoiceWidget`. Register the explicit widget ID first if missing.

Enable Push Notifications on the app ID before generating the app profile. The archive check requires `aps-environment` set to `production` even if the server has not enabled delivery yet. The widget does not need push. When migrating from Ripcord Preview, keep the existing distribution identity and add only the two new profile secrets.

From the repo on a trusted Mac, use your own paths outside the checkout. Enter the export password at the hidden prompt. Keep the files and password out of Git, artifacts and logs.

```sh
gh secret set -e preview DISTRIBUTION_P12_PASSWORD
base64 -i ~/Downloads/Distribution.p12 | gh secret set -e preview DISTRIBUTION_P12_BASE64
base64 -i ~/Downloads/Ripcord.mobileprovision | gh secret set -e preview RIPCORD_APP_PROFILE_BASE64
base64 -i ~/Downloads/VoiceWidget.mobileprovision | gh secret set -e preview RIPCORD_WIDGET_PROFILE_BASE64
```

The hosted runner imports the identity into a temporary keychain and selects each profile by UUID for archive and export. Refresh the profiles before expiry and replace both when changing certificates. No project edits are needed for rotation. With no Apple secrets the workflow verifies an unsigned device archive and warns. A partial configuration fails before archiving.

The `ios` job uploads `io.github.jonocairns.ripcord` using the workflow run number as the build number. The separate `testflight` job waits up to 30 minutes for Apple to process that release build and checks that it can be selected for external testing. If processing takes longer, rerun only `testflight`. Do not repeat an upload Apple already accepted.

The workflow never invites testers or submits a build for review. In App Store Connect, resolve export compliance, select the release build for Friends or Public Beta, and provide Apple with a working reviewer account and server instructions. Enable a public link only after Beta App Review. A TestFlight invitation does not grant server access.

## Give the deploy job access to one port

1. Define `tag:ripcord-preview-ci` in [Tailscale access controls](https://login.tailscale.com/admin/acls) with admins as owners. Grant it only TCP 9492 on Tycho's Tailscale IPv4. Check for overlapping wildcard rules: grants add together. Do not grant SSH, subnet routes or access to the app. Store that IPv4 as `TYCHO_TS_IP` in GitHub's `preview` environment secrets.
2. Create a [GitHub OpenID Connect credential](https://login.tailscale.com/admin/settings/trust-credentials) with only `auth_keys` write for that tag. Set the subject to `repo:jonocairns@182836/ripcord-rs@1493314007:environment:preview` and custom claim `workflow_ref` to `jonocairns/ripcord-rs/.github/workflows/preview.yml@refs/heads/main`. GitHub uses immutable IDs for this repository.
3. Save the non-secret client ID and audience as `TS_CLIENT_ID` and `TS_AUDIENCE` in the `preview` environment variables. The runner joins temporarily and logs out after deployment.

## Configure Tycho once

Keep reviewed copies of `receive.sh`, `release-sha.sh`, `check-url.sh` and `tycho.sh` in `/boot/config/ripcord-preview/` with the exact expected HTTPS origin in `url`, Tycho’s LAN IPv4 in `ip`, the NPM container name in `proxy` and the dedicated RSA key and certificate (`recipient.key` and `recipient.pem`). Keep the key on Tycho. The receiver compares the sealed Windows package with this local origin and tests HTTPS through private DNS without following redirects. The existing Preview container and data bind must be present.

On Unraid, add this loopback entry to `/etc/inetd.conf` at boot via `/boot/config/go`. Reload `inetd` with `kill -HUP "$(cat /run/inetd.pid)"` after adding it. Enable Tailscale Serve once with `tailscale serve --bg --tcp=9492 --proxy-protocol=1 tcp://127.0.0.1:9492`. Never enable Funnel.

```text
127.0.0.1:9492 stream tcp nowait root /bin/bash bash /boot/config/ripcord-preview/receive.sh
```

The receiver checks the Tailscale peer's tag and the active deploy job at the published tag for `main`’s `version.txt`. It checks GitHub's numeric IDs for the repository, pusher and rerun actor as well as their names. It reads the exact file sizes and SHA-256 digests from GitHub. Only verified artifacts reach decryption or Docker.

Tycho verifies the image tag, ID and revision, checks the LAN bindings, backs up the stopped server's data and starts the replacement with all Linux capabilities dropped and privilege escalation disabled. The job succeeds only after Tycho confirms the running revision and `/healthz` including the database. An unhealthy replacement triggers rollback. The previous container stays stopped after a successful upgrade.

The private ZIP, DMG and `revision` are in `/mnt/cache/appdata/ripcord-preview-deploy/latest/`. Copy them from a trusted machine with `scp 'tycho:/mnt/cache/appdata/ripcord-preview-deploy/latest/Ripcord-Preview-*' .`. No download port is exposed.

### Enable Preview notifications on Tycho

The server sends to one APNs topic at a time. When moving from Ripcord Preview, test a push to regular Ripcord on a separate instance first. Preserve the installed receiver's paths and rollback configuration when applying the [swap script](../scripts/preview/tycho.sh) changes. Switching the topic stops notifications for Preview. Keep Preview available until sign-in and push work on the replacement.

**Keep the APNs key on Tycho**, separate from the App Store Connect upload key, GitHub secrets, downloads and database backups. Use a production APNs signing key authorized for `io.github.jonocairns.ripcord`. Allow outbound HTTPS to `api.push.apple.com` on port 443.

Create a root-only directory at `/mnt/cache/appdata/ripcord-preview-deploy/apns` with three files: `AuthKey_<key-id>.p8` (the private key, mode 600), `team-id` and `key-id` (each a single ten-character ID). The next swap mounts just the key read-only and sets the Ripcord topic. A missing directory leaves push off on a new installation. An incomplete configuration blocks the swap.

To rotate, add the new key file and change `key-id`. To disable delivery on the next swap, create an empty file named `disabled` in that directory. Remove the marker to re-enable. Keep the old key file in place until neither the current nor previous container references it. Docker needs the original file to restart a container during rollback.

Check [notification preferences](self-hosting.md#optional-ios-notifications) on a physical TestFlight device. With Ripcord in the background, send a DM and a mention from another account. Check the banners, tap destinations and a muted channel. Keep the same chat open in the foreground and check that it stays quiet.

The [local iOS project](../ios/screen.yml) declares development push alongside the screen-sharing App Group. It does not provision or sign the app. The default project omits push. [TestFlight](../ios/preview.yml) uses production push and a different bundle ID.

For local checks, `RIPCORD_E2E_ONLY='voice alerts' scripts/e2e.sh` tests message and voice delivery against an isolated loopback HTTP/2 receiver. `RIPCORD_IOS_SHARD=push scripts/e2e-ios.sh` exercises synthetic permission, token and tap flows and discards pushes. Neither check requires Apple credentials or registers a device with Apple.

## Recover a failed deployment

Retry only the release merge matching `version.txt` on `main`. If a CI check failed transiently, use **Re-run failed jobs** on the Preview packages run. If the tag already exists, confirm `bash scripts/preview/release-sha.sh` prints that run’s commit. A tagged PR can resume delivery without republishing. If the bot missed a subsequent feature merge, rerun Release Please to refresh the PR.

`linux-native` and `linux-docker` share binaries from `linux` that expire after one day. After expiry, rerun `linux` and its dependent jobs on a PR. If either test blocked Preview before publication, use **Re-run all jobs** on that Preview packages run to rebuild both the test binaries and the other expired build artifacts. Never rerun a successful TestFlight upload.

If the release exists but labelling failed, retry the failed job. It verifies the tag and repairs the labels. Stop if the tag points elsewhere or lacks a published release. Never move a published tag.

If CI cannot pass on the merge, first confirm that neither the tag nor the GitHub Release exists and no publishing job is running. To abandon that unpublished batch, the owner should revert just the release PR’s version and changelog changes through a reviewed PR, remove `autorelease: pending` from the failed release PR, then merge the fix and rerun Release Please. Check that the replacement PR includes the entire unreleased batch. Leaving a merged PR marked pending blocks the next release PR.

For a failed transfer, check the `deploy` job and Unraid's syslog for `ripcord-preview`. Fix the cause and rerun just `deploy` while the artifacts are available. An identical healthy image requires no restart. After the one-day retention window, cut a new release for fresh packages and a new TestFlight build number. Never rerun a successful TestFlight upload.

For manual rollback, wait for any active deploy to finish, stop and rename the failed `ripcord-preview`, rename `ripcord-preview-previous` back to `ripcord-preview`, start it and verify `/healthz`.

Container rollback keeps the current data. For manual data recovery, Tycho keeps the last two pre-swap snapshots in `/mnt/cache/appdata/`: `ripcord-preview.backup.tgz` (newest) and `ripcord-preview.backup.previous.tgz` (one swap earlier). Each attempted swap rotates them, even if the new container fails. Stop Preview and save the current data separately before restoring either snapshot.
