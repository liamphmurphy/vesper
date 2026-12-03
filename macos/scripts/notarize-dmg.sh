#!/usr/bin/env bash
# Signs, notarizes, and staples a macOS .dmg with Apple's notarytool.
#
# Usage:
#   macos/scripts/notarize-dmg.sh <path-to-dmg>
#
# Credentials (pick one):
#   1. Keychain profile (recommended for local Macs):
#        VESPER_NOTARY_PROFILE        profile name from `xcrun notarytool store-credentials`
#   2. App Store Connect API key (recommended for CI):
#        APPLE_API_KEY_ID             10-character key ID
#        APPLE_API_ISSUER_ID          issuer UUID
#        APPLE_API_KEY_P8             path to AuthKey_<id>.p8
#          or APPLE_API_KEY_P8_BASE64 base64-encoded contents of the .p8 file
#   3. Apple ID + app-specific password:
#        APPLE_ID                     Apple ID email
#        APPLE_TEAM_ID                10-character Team ID
#        APPLE_APP_SPECIFIC_PASSWORD  app-specific password
#
# Optional:
#   VESPER_CODESIGN_IDENTITY         Developer ID Application identity to sign the DMG first
set -euo pipefail

log() { printf '==> %s\n' "$*"; }
die() { echo "error: $*" >&2; exit 1; }

[[ $# -eq 1 ]] || die "usage: $0 <path-to-dmg>"
dmg="$1"
[[ -f "${dmg}" ]] || die "DMG not found: ${dmg}"

tmp_key=""
cleanup() {
  if [[ -n "${tmp_key}" && -f "${tmp_key}" ]]; then
    rm -f "${tmp_key}"
  fi
}
trap cleanup EXIT

identity="${VESPER_CODESIGN_IDENTITY:-}"
if [[ -n "${identity}" && "${identity}" != "-" ]]; then
  log "signing DMG with '${identity}'"
  codesign --force --timestamp --sign "${identity}" "${dmg}"
fi

notary_args=()
if [[ -n "${VESPER_NOTARY_PROFILE:-}" ]]; then
  notary_args=(--keychain-profile "${VESPER_NOTARY_PROFILE}")
elif [[ -n "${APPLE_API_KEY_ID:-}" ]]; then
  [[ -n "${APPLE_API_ISSUER_ID:-}" ]] || die "APPLE_API_ISSUER_ID is required with APPLE_API_KEY_ID"
  key_path="${APPLE_API_KEY_P8:-}"
  if [[ -z "${key_path}" ]]; then
    [[ -n "${APPLE_API_KEY_P8_BASE64:-}" ]] || die "set APPLE_API_KEY_P8 or APPLE_API_KEY_P8_BASE64"
    tmp_key="$(mktemp -t vesper-notary-key.XXXXXX.p8)"
    chmod 600 "${tmp_key}"
    printf '%s' "${APPLE_API_KEY_P8_BASE64}" | base64 --decode > "${tmp_key}"
    key_path="${tmp_key}"
  fi
  [[ -f "${key_path}" ]] || die "API key file not found: ${key_path}"
  notary_args=(--key "${key_path}" --key-id "${APPLE_API_KEY_ID}" --issuer "${APPLE_API_ISSUER_ID}")
elif [[ -n "${APPLE_ID:-}" ]]; then
  [[ -n "${APPLE_TEAM_ID:-}" ]] || die "APPLE_TEAM_ID is required with APPLE_ID"
  [[ -n "${APPLE_APP_SPECIFIC_PASSWORD:-}" ]] || die "APPLE_APP_SPECIFIC_PASSWORD is required with APPLE_ID"
  notary_args=(--apple-id "${APPLE_ID}" --team-id "${APPLE_TEAM_ID}" --password "${APPLE_APP_SPECIFIC_PASSWORD}")
else
  die "no notarization credentials set (VESPER_NOTARY_PROFILE, APPLE_API_KEY_ID, or APPLE_ID)"
fi

log "submitting ${dmg} for notarization"
xcrun notarytool submit "${dmg}" "${notary_args[@]}" --wait

log "stapling notarization ticket to ${dmg}"
xcrun stapler staple "${dmg}"
xcrun stapler validate "${dmg}"
log "notarized and stapled ${dmg}"
