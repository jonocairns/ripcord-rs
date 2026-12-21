#!/usr/bin/env bash
# Preview uses a private DNS name on port 443. Never echo the configured URL.
set -eu
export LC_ALL=C
url=${RIPCORD_PREVIEW_URL:?Missing Preview HTTPS origin}
if [[ ! $url =~ ^https://([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}$ || ${#url} -gt 261 ]]; then
  echo 'Expected a Preview HTTPS origin with a lowercase DNS name and no path or port' >&2
  exit 1
fi
