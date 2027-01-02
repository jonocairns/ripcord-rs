#!/usr/bin/env bash
set -euo pipefail
archive="$RUNNER_TEMP/Ripcord.xcarchive"
bundle=io.github.jonocairns.ripcord
signing=(CODE_SIGNING_ALLOWED=NO)
if [[ -n ${ASC_PRIVATE_KEY:-}${ASC_KEY_ID:-}${ASC_ISSUER_ID:-}${DISTRIBUTION_P12_BASE64:-}${DISTRIBUTION_P12_PASSWORD:-}${APP_PROFILE_BASE64:-}${WIDGET_PROFILE_BASE64:-} ]]; then
  : "${ASC_PRIVATE_KEY:?}" "${ASC_KEY_ID:?}" "${ASC_ISSUER_ID:?}" "${APPLE_TEAM_ID:?}"
  : "${DISTRIBUTION_P12_BASE64:?}" "${DISTRIBUTION_P12_PASSWORD:?}" "${APP_PROFILE_BASE64:?}" "${WIDGET_PROFILE_BASE64:?}"
  # Only replace the keychain search list on an ephemeral GitHub runner.
  [[ ${RUNNER_ENVIRONMENT:-} == github-hosted ]] || exit 1
  umask 077
  dir=$(mktemp -d "$RUNNER_TEMP/signing.XXXXXX")
  keychain="$dir/preview.keychain-db"
  key="$dir/AuthKey.p8"
  profiles="$HOME/Library/Developer/Xcode/UserData/Provisioning Profiles"
  cleanup() {
    security delete-keychain "$keychain" || true
    rm -rf "$dir"
    if [[ -n ${app_profile:-} ]]; then rm -f "$profiles/$app_profile.mobileprovision"; fi
    if [[ -n ${widget_profile:-} ]]; then rm -f "$profiles/$widget_profile.mobileprovision"; fi
  }
  trap cleanup EXIT
  printf '%s\n' "$ASC_PRIVATE_KEY" >"$key"
  printf '%s' "$DISTRIBUTION_P12_BASE64" | base64 -D >"$dir/distribution.p12"
  unset ASC_PRIVATE_KEY DISTRIBUTION_P12_BASE64
  password=$(openssl rand -hex 32)
  security create-keychain -p "$password" "$keychain"
  security set-keychain-settings -lut 7200 "$keychain"
  security unlock-keychain -p "$password" "$keychain"
  security import "$dir/distribution.p12" -k "$keychain" -P "$DISTRIBUTION_P12_PASSWORD" -T /usr/bin/codesign
  unset DISTRIBUTION_P12_PASSWORD
  security set-key-partition-list -S apple-tool:,apple: -s -k "$password" "$keychain" >/dev/null
  security list-keychains -d user -s "$keychain"

  mkdir -p "$profiles"
  install_profile() {
    local uuid
    printf '%s' "$2" | base64 -D >"$dir/profile.mobileprovision"
    uuid=$(security cms -D -i "$dir/profile.mobileprovision" | plutil -extract UUID raw -)
    mv "$dir/profile.mobileprovision" "$profiles/$uuid.mobileprovision"
    printf -v "$1" '%s' "$uuid"
  }
  install_profile app_profile "$APP_PROFILE_BASE64"
  install_profile widget_profile "$WIDGET_PROFILE_BASE64"
  unset APP_PROFILE_BASE64 WIDGET_PROFILE_BASE64
  signing=("DEVELOPMENT_TEAM=$APPLE_TEAM_ID" "PREVIEW_APP_PROFILE=$app_profile" "PREVIEW_WIDGET_PROFILE=$widget_profile")
fi

xcodebuild -quiet -project ios/Ripcord.xcodeproj -scheme Ripcord -configuration Release \
  -destination 'generic/platform=iOS' -archivePath "$archive" "${signing[@]}" \
  "CURRENT_PROJECT_VERSION=$GITHUB_RUN_NUMBER" archive
app="$archive/Products/Applications/Ripcord.app"
version=$(cat version.txt)
value() { plutil -extract "$1" raw "${2:-$app}/Info.plist"; }
for target in "$app" "$app/PlugIns/VoiceWidget.appex"; do
  test "$(value CFBundleVersion "$target")" = "$GITHUB_RUN_NUMBER"
  test "$(value CFBundleShortVersionString "$target")" = "$version"
done
test "$(value CFBundleIdentifier)" = "$bundle"
test "$(value CFBundleIdentifier "$app/PlugIns/VoiceWidget.appex")" = "$bundle.VoiceWidget"
if plutil -extract RipcordInitialServer xml1 -o - "$app/Info.plist" >/dev/null 2>&1; then
  echo 'TestFlight must not include a preset server' >&2
  exit 1
fi
plutil -lint "$app/PrivacyInfo.xcprivacy"
test "$(value RipcordVoiceAlerts)" = true
test "$(value ITSAppUsesNonExemptEncryption)" = false
test -n "$(value NSCameraUsageDescription)"
if [[ -z ${key:-} ]]; then
  if [[ ${GITHUB_EVENT_NAME:-} == workflow_dispatch ]]; then
    echo 'Internal TestFlight requires Ripcord signing credentials' >&2
    exit 1
  fi
  echo '::warning::Verified unsigned Ripcord archive. Configure signing as described in docs/preview.md to enable TestFlight.'
  exit 0
fi
codesign --verify --strict --deep "$app"
test "$(codesign -d --entitlements - --xml "$app" | plutil -extract aps-environment raw -)" = production
bash scripts/preview/ios-authorized.sh
options="$RUNNER_TEMP/export.plist"
plutil -create xml1 "$options"
plutil -insert method -string app-store-connect "$options"
plutil -insert destination -string upload "$options"
plutil -insert signingStyle -string manual "$options"
plutil -insert signingCertificate -string 'Apple Distribution' "$options"
plutil -insert provisioningProfiles -json "$(jq -nc --arg id "$bundle" --arg app "$app_profile" --arg widget "$widget_profile" \
  '{($id): $app, ($id + ".VoiceWidget"): $widget}')" "$options"
plutil -insert teamID -string "$APPLE_TEAM_ID" "$options"
plutil -insert manageAppVersionAndBuildNumber -bool NO "$options"
# Only a verified release tag can produce an externally testable build.
if [[ $GITHUB_EVENT_NAME == workflow_dispatch ]]; then
  plutil -insert testFlightInternalTestingOnly -bool YES "$options"
fi
xcodebuild -exportArchive -archivePath "$archive" -exportOptionsPlist "$options" \
  -exportPath "$RUNNER_TEMP/upload" -allowProvisioningUpdates -authenticationKeyPath "$key" \
  -authenticationKeyID "$ASC_KEY_ID" -authenticationKeyIssuerID "$ASC_ISSUER_ID"
echo "uploaded_version=$version" >> "$GITHUB_OUTPUT"
