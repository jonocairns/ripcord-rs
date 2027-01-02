# Publishing ripcord.here

The public site is static. It neither hosts communities nor forwards invites to a default server. Keep server addresses, credentials and private packages out of the build and its environment.

## Check a change locally

Use Node 24 with Corepack and Python 3.9 or later. Corepack uses the pnpm version pinned in `website/package.json`. From the repository root:

```sh
cd website
corepack pnpm install --frozen-lockfile --ignore-scripts
corepack pnpm run check
corepack pnpm run build
python3 check-links.py
corepack pnpm run preview
```

The [pnpm policy](../website/pnpm-workspace.yaml) disables install scripts and requires every dependency, including transitive dependencies, to be at least seven days old. For dependency updates, run `corepack pnpm install` in `website/` and commit `pnpm-lock.yaml`. If a release is too new, wait or choose an older compatible release.

Use the preview to try both homepage routes at desktop and phone widths. Check keyboard navigation, opening search, finding a guide and following a result. Search needs the production index. Upload only `website/dist/` to a static host at the origin root.

The [Windows guide](windows-updates.md) links directly to the installer and checksum on `windows-stable`. [Windows publication](windows-release.md) replaces both files without rebuilding the site. Keep these links independent of GitHub's latest release, which may only have Preview notes. If you change the links, download both files from the page and check the SHA-256.

## Set up Cloudflare Pages

Connect the GitHub repository to **one** Pages project. Use the repository root, production branch `main`, and branch previews. Set these for both production and previews:

- Build command: `cd website && corepack pnpm install --frozen-lockfile --ignore-scripts && corepack pnpm run build && python3 check-links.py`
- Output directory: `website/dist`
- [Build environment](https://developers.cloudflare.com/pages/configuration/build-image/): `NODE_VERSION=24`, `SKIP_DEPENDENCY_INSTALL=1` (the command already installs the lockfile)
- **Settings → Build → [Build watch paths](https://developers.cloudflare.com/pages/configuration/build-watch-paths/)**: replace the default `*` with `website/*`, `docs/self-hosting.md` and `docs/windows-updates.md`. Leave excludes empty. One star includes nested directories here.

Check a preview first. Add `ripcord.here` as a custom domain in Pages and follow its DNS and TLS instructions. Leave any server DNS records alone. Pages bypasses path filters for empty pushes, pushes of at least 20 commits or changes to at least 3,000 files.

## Keep site and app checks separate

The PR selector uses [scripts/suites.sh](../scripts/suites.sh) for both. Only site inputs and the site workflow select the website job. GitHub runs `corepack pnpm run check`; Pages builds once and checks the output before publishing. Don't add a second preview deploy or make the conditional Pages deployment a required check. The shared selector always reports, even on a notes-only PR.

When adding an input outside `website/`, update the Pages watch paths, selector and [its tests](../scripts/suites-test.sh), and [Release Please push exclusions](../.github/workflows/release-please.yml) together. The [release manifest configuration](../release-please-config.json) also filters history on the next app push. Release Please matches directories only, so commits confined to the site, docs and workflow directories cannot bump the app or appear in its release notes. A commit that also changes app code still counts. Keep site changes separate from app features when squashing PRs.
