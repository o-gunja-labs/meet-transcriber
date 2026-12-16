#!/usr/bin/env bash
# Подпись Meet.app и упаковка Meet_<версия>_aarch64.dmg (macOS, Meet 1.0).
#
#   bash scripts/sign_macos.sh <путь к Meet.app> <версия x.y.z>
#
# Порядок подписи (изнутри наружу):
#  1. Contents/Resources/libonnxruntime.dylib
#  2. Contents/Resources/libsherpa-onnx-c-api.dylib
#  3. Contents/Resources/meet-audiotap
#  4. Meet.app
#
# В $GITHUB_ENV — MEET_SIGNING_SHA1; в $GITHUB_OUTPUT — dmg, dmg_name.

set -euo pipefail

APP="${1:?путь к Meet.app}"
VERSION="${2:?версия}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=scripts/macos_keychain.sh
source "$ROOT/scripts/macos_keychain.sh"

fail() { echo "ошибка: $*" >&2; exit 1; }
step() { printf '\n==> %s\n' "$*"; }

[[ -d "$APP/Contents" ]] || fail "нет пакета $APP"
BUNDLE_ID="$(sed -n 's/^[[:space:]]*"identifier"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' \
    "$ROOT/crates/meet-app/tauri.conf.json" | head -n 1)"
[[ -n "$BUNDLE_ID" ]] || fail "нет identifier в crates/meet-app/tauri.conf.json"

RES_BINARIES=(
    "libonnxruntime.dylib"
    "libsherpa-onnx-c-api.dylib"
    "meet-audiotap"
    "meet"
)
for bin in "${RES_BINARIES[@]}"; do
    [[ -f "$APP/Contents/Resources/$bin" ]] || fail "нет ресурса в пакете: $APP/Contents/Resources/$bin"
done
chmod +x "$APP/Contents/Resources/meet-audiotap" "$APP/Contents/Resources/meet"

HARDENED=false
[[ "${MEET_HARDENED_RUNTIME:-}" == "1" ]] && HARDENED=true
ENTITLEMENTS="$ROOT/crates/meet-app/macos/Meet.entitlements"
if $HARDENED && [[ ! -f "$ENTITLEMENTS" ]]; then
    fail "нет файла прав $ENTITLEMENTS"
fi

sign_item() {  # sign_item <путь> <идентификатор>
    local extra=(--timestamp=none)
    if $HARDENED; then
        extra=(--options runtime --entitlements "$ENTITLEMENTS" --timestamp)
    fi
    codesign --force --sign "$SIGNING_IDENTITY" --keychain "$SIGNING_KEYCHAIN" \
        "${extra[@]}" --identifier "$2" \
        --requirements "=designated => identifier \"$2\" and certificate leaf = H\"$SHA\"" \
        "$1"
}

sign_adhoc_hardened() {  # sign_adhoc_hardened <путь> <идентификатор>
    codesign --force --sign - --options runtime --entitlements "$ENTITLEMENTS" \
        --timestamp=none --identifier "$2" "$1"
}

step "Подпись"
trap keychain_cleanup EXIT
keychain_import
if [[ -n "$SIGNING_IDENTITY" ]]; then
    SHA="$(tr '[:upper:]' '[:lower:]' <<<"$SIGNING_IDENTITY")"
    for bin in "${RES_BINARIES[@]}"; do
        sign_item "$APP/Contents/Resources/$bin" "$BUNDLE_ID.$bin"
    done
    sign_item "$APP" "$BUNDLE_ID"
    keychain_cleanup
    codesign -d -r- "$APP"
    if [[ -n "${GITHUB_ENV:-}" ]]; then
        echo "MEET_SIGNING_SHA1=$SHA" >> "$GITHUB_ENV"
    fi
elif $HARDENED; then
    echo "Пробная подпись: ad-hoc с hardened runtime и правами из $(basename "$ENTITLEMENTS")"
    for bin in "${RES_BINARIES[@]}"; do
        sign_adhoc_hardened "$APP/Contents/Resources/$bin" "$BUNDLE_ID.$bin"
    done
    sign_adhoc_hardened "$APP" "$BUNDLE_ID"
else
    echo "Подпись остаётся ad-hoc (переподписываем ресурсы и пакет целиком)"
    for bin in "${RES_BINARIES[@]}"; do
        codesign --force --sign - --timestamp=none --identifier "$BUNDLE_ID.$bin" \
            "$APP/Contents/Resources/$bin"
    done
    codesign --force --sign - --timestamp=none --identifier "$BUNDLE_ID" "$APP"
fi
trap - EXIT

step "Образ диска"
OUT="$(cd "$(dirname "$APP")/.." && pwd)/dmg"
mkdir -p "$OUT"
DMG_NAME="Meet_${VERSION}_aarch64.dmg"
DMG="$OUT/$DMG_NAME"
STAGING="$(mktemp -d)/Meet"
mkdir -p "$STAGING"
ditto "$APP" "$STAGING/Meet.app"
ln -s /Applications "$STAGING/Applications"
rm -f "$DMG"
for attempt in 1 2 3 4 5; do
    if hdiutil create -volname Meet -srcfolder "$STAGING" -fs HFS+ -format UDZO -ov "$DMG"; then
        break
    fi
    [[ $attempt -lt 5 ]] || fail "hdiutil create не сработал"
    echo "hdiutil create: повтор через 5 с" >&2
    sleep 5
done
rm -rf "$(dirname "$STAGING")"
HASH="$(shasum -a 256 "$DMG" | awk '{print $1}')"
echo "  образ:   $DMG"
echo "  SHA-256: $HASH"
if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
    {
        echo "dmg=$DMG"
        echo "dmg_name=$DMG_NAME"
    } >> "$GITHUB_OUTPUT"
fi
