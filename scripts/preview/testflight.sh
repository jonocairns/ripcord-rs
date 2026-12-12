#!/usr/bin/env bash
set -euo pipefail
umask 077
key="$RUNNER_TEMP/AuthKey_${ASC_KEY_ID:?}.p8"
trap 'rm -f "$key"' EXIT
printf '%s\n' "${ASC_PRIVATE_KEY:?}" >"$key"
unset ASC_PRIVATE_KEY

app=6846299752
group=afc97b9e-6741-4a04-b37a-dadb3ea93536
api=https://api.appstoreconnect.apple.com/v1
query="filter[app]=$app&filter[preReleaseVersion.platform]=IOS&filter[preReleaseVersion.version]=${APP_VERSION:?}&filter[version]=${GITHUB_RUN_NUMBER:?}"
for attempt in {1..16}; do
  # Apple can take longer to process a build than the lifetime of one token.
  token=$(xcrun altool --generate-jwt --api-key "$ASC_KEY_ID" --api-issuer "${ASC_ISSUER_ID:?}" \
    --p8-file-path "$key" 2>&1 | grep '^eyJ')
  auth="Authorization: Bearer $token"
  builds=$(curl -gfsS --max-time 30 -H "$auth" "$api/builds?$query&include=betaGroups")
  state=$(jq -r '.data[0].attributes.processingState // "PENDING"' <<<"$builds")
  echo "Ripcord Preview $APP_VERSION ($GITHUB_RUN_NUMBER): $state"
  case "$state" in
    VALID) break ;;
    PENDING|PROCESSING) test "$attempt" -lt 16 && sleep 120 ;;
    *) exit 1 ;;
  esac
done

build=$(jq -er 'select(.data | length == 1) | .data[0] | select(.attributes.processingState == "VALID" and
  .attributes.buildAudienceType == "INTERNAL_ONLY" and .attributes.expired == false) | .id' <<<"$builds")
if jq -e --arg group "$group" 'any(.data[0].relationships.betaGroups.data[]?; .id == $group)' <<<"$builds" >/dev/null; then
  echo 'Already in the Ripcord Preview group'
  exit 0
fi
curl -fsS --max-time 30 -H "$auth" -H 'Content-Type: application/json' \
  --data "$(jq -nc --arg id "$build" '{data:[{type:"builds",id:$id}]}')" \
  "$api/betaGroups/$group/relationships/builds"
echo "Added build $GITHUB_RUN_NUMBER to the Ripcord Preview group"
