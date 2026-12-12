#!/usr/bin/env bash
set -euo pipefail
archive="$RUNNER_TEMP/Preview.xcarchive"
key="$RUNNER_TEMP/AuthKey.p8"
trap 'rm -f "$key"' EXIT
signing=(CODE_SIGNING_ALLOWED=NO)
if [[ -n ${ASC_PRIVATE_KEY:-} ]]; then
  umask 077
  printf '%s\n' "$ASC_PRIVATE_KEY" >"$key"
  unset ASC_PRIVATE_KEY
  auth=(-allowProvisioningUpdates -authenticationKeyPath "$key" -authenticationKeyID "${ASC_KEY_ID:?}"
    -authenticationKeyIssuerID "${ASC_ISSUER_ID:?}")
  signing=("${auth[@]}" "DEVELOPMENT_TEAM=${APPLE_TEAM_ID:?}")
fi

xcodebuild -quiet -project ios/Ripcord.xcodeproj -scheme Ripcord -configuration Release \
  -destination 'generic/platform=iOS' -archivePath "$archive" "${signing[@]}" \
  "CURRENT_PROJECT_VERSION=$GITHUB_RUN_NUMBER" "RIPCORD_PREVIEW_URL=${RIPCORD_PREVIEW_URL:?}" archive
app="$archive/Products/Applications/Ripcord.app"
value() { plutil -extract "$1" raw "$app/Info.plist"; }
test "$(value CFBundleIdentifier)" = io.github.jonocairns.ripcord.preview
test "$(value CFBundleVersion)" = "$GITHUB_RUN_NUMBER"
test "$(value RipcordInitialServer)" = "$RIPCORD_PREVIEW_URL"
test "$(value ITSAppUsesNonExemptEncryption)" = false
test -n "$(value NSCameraUsageDescription)"
if [[ ! -f $key ]]; then
  echo '::warning::Verified unsigned Preview archive. Set the preview environment Apple credentials to enable TestFlight.'
  exit 0
fi
codesign --verify --strict --deep "$app"
head=$(gh api "repos/$GITHUB_REPOSITORY/git/ref/heads/main" --jq .object.sha)
test "$head" = "$GITHUB_SHA" || exit 0
options="$RUNNER_TEMP/export.plist"
plutil -create xml1 "$options"
plutil -insert method -string app-store-connect "$options"
plutil -insert destination -string upload "$options"
plutil -insert signingStyle -string automatic "$options"
plutil -insert teamID -string "$APPLE_TEAM_ID" "$options"
plutil -insert manageAppVersionAndBuildNumber -bool NO "$options"
plutil -insert testFlightInternalTestingOnly -bool YES "$options"
xcodebuild -exportArchive -archivePath "$archive" -exportOptionsPlist "$options" \
  -exportPath "$RUNNER_TEMP/upload" "${auth[@]}"
echo "uploaded_version=$(value CFBundleShortVersionString)" >> "$GITHUB_OUTPUT"
