#!/usr/bin/env bash
# The public workflow gets only the recipient certificate. Tycho holds the key.
set -euo pipefail
test "$#" = 2
printf '%s\n' "${PREVIEW_RECIPIENT:?}" >recipient.pem
openssl cms -encrypt -binary -aes-256-gcm -outform DER -in "$1" -out "$2" recipient.pem
rm "$1" recipient.pem
