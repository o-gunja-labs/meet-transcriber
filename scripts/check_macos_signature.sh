#!/usr/bin/env bash
# Проверка подписи и целостности собранного Meet.app и Meet_<версия>_aarch64.dmg (Meet 1.0).
#
#   bash scripts/check_macos_signature.sh <Meet.app> <Meet_….dmg> <версия>

set -euo pipefail

APP="${1:?путь к Meet.app}"
DMG="${2:?путь к образу .dmg}"
VERSION="${3:?версия}"
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SHA="$(tr '[:upper:]' '[:lower:]' <<<"${MEET_SIGNING_SHA1:-}")"

fail() { echo "ошибка: $*" >&2; exit 1; }
step() { printf '\n==> %s\n' "$*"; }

requirement() {
    codesign -d -r- "$1" 2>/dev/null | sed -n 's/^#* *designated => //p' | head -n 1
}

BUNDLE_ID="$(sed -n 's/^[[:space:]]*"identifier"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' \
    "$ROOT/crates/meet-app/tauri.conf.json" | head -n 1)"
[[ -n "$BUNDLE_ID" ]] || fail "нет identifier в crates/meet-app/tauri.conf.json"

RES_BINARIES=(
    "libonnxruntime.dylib"
    "libsherpa-onnx-c-api.dylib"
    "meet-audiotap"
    "meet"
)

step "Подпись $APP"
codesign -d -r- "$APP"
codesign -dvv "$APP" 2>&1 | grep -E '^(Identifier|Authority|Signature|TeamIdentifier|Format)=' || true
codesign --verify --deep --strict --verbose=2 "$APP"
DR="$(requirement "$APP")"
echo "designated requirement: $DR"
[[ -n "$DR" ]] || fail "codesign не показал designated requirement"

step "Smoke-test meet-audiotap и meet CLI"
"$APP/Contents/Resources/meet-audiotap" --self-test
"$APP/Contents/Resources/meet" --help >/dev/null

step "Info.plist разрешения"
plutil -extract NSMicrophoneUsageDescription raw -o - "$APP/Contents/Info.plist" >/dev/null \
    || fail "нет NSMicrophoneUsageDescription в Info.plist"

if [[ -z "$SHA" ]]; then
    if [[ "${MEET_REQUIRE_SIGNING:-}" == "true" ]]; then
        fail "сборка по тегу подписана ad-hoc (designated requirement: $DR)"
    fi
    echo "::warning title=Подпись macOS::сборка подписана ad-hoc — разрешения macOS не переживут обновление"
else
    if [[ -n "${MACOS_CERT_SHA1:-}" ]]; then
        pinned="$(tr '[:lower:]' '[:upper:]' <<<"${MACOS_CERT_SHA1//:/}")"
        pinned="$(tr '[:upper:]' '[:lower:]' <<<"$pinned")"
        [[ "$SHA" == "$pinned" ]] || fail "подписано сертификатом $SHA, закреплён $pinned"
    fi
    case "$DR" in
        *cdhash*) fail "требование на cdhash, хотя есть сертификат: $DR" ;;
    esac
    LEAF="identifier \"$BUNDLE_ID\" and certificate leaf = H\"$SHA\""
    [[ "$DR" == "$LEAF" ]] || fail "требование не то: $DR (ждали: $LEAF)"
    codesign --verify -R "=$LEAF" "$APP"

    step "Ресурсы и библиотеки"
    for bin in "${RES_BINARIES[@]}"; do
        item_dr="$(requirement "$APP/Contents/Resources/$bin")"
        echo "  $bin: $item_dr"
        expected="identifier \"$BUNDLE_ID.$bin\" and certificate leaf = H\"$SHA\""
        [[ "$item_dr" == "$expected" ]] || fail "$bin: требование не то (ждали: $expected)"
    done
fi

step "Проверка образа DMG"
MOUNT="$(mktemp -d)/mnt"
mkdir -p "$MOUNT"
hdiutil attach -nobrowse -readonly -noautoopen -mountpoint "$MOUNT" "$DMG" >/dev/null
trap 'hdiutil detach "$MOUNT" -quiet || hdiutil detach "$MOUNT" -force -quiet || true' EXIT
[[ -d "$MOUNT/Meet.app" && ! -L "$MOUNT/Meet.app" ]] || fail "в образе нет Meet.app"
codesign --verify --deep --strict -R "=$DR" "$MOUNT/Meet.app"
IMAGE_VERSION="$(plutil -extract CFBundleShortVersionString raw -o - "$MOUNT/Meet.app/Contents/Info.plist")"
echo "  версия в образе: $IMAGE_VERSION"
[[ "$IMAGE_VERSION" == "$VERSION" ]] || fail "версия в образе $IMAGE_VERSION, выпуск $VERSION"
if xattr -p com.apple.quarantine "$MOUNT/Meet.app" >/dev/null 2>&1; then
    fail "у Meet.app в образе карантин"
fi
echo "Образ $DMG проверен успешно"
