"""Сборка для macOS (экспериментально) и её место в выпуске — без Mac.

Сама сборка идёт только в CI (job `macos` в release.yml); здесь проверяется
то, что ломается незаметно: закреплённые версии и хэши, LGPL-конфигурация
ffmpeg, лицензии в ресурсах, пробный прогон без Windows и без публикации,
неизменность Windows-сборки, Info.plist и протокол помощника."""

import json
import os
import plistlib
import re
import shutil
import subprocess
import sys
from pathlib import Path

import pytest

from meet import audiotap, engine

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = (ROOT / "scripts" / "build_release_macos.sh").read_text(encoding="utf-8")
WORKFLOW = (ROOT / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")
TAURI = ROOT / "app" / "src-tauri"


def _sh_value(name: str) -> str:
    found = re.search(rf'^{name}="([^"]*)"', SCRIPT, re.MULTILINE)
    assert found, name
    return found.group(1)


def test_pins_match_the_windows_build_and_the_engine():
    ps1 = (ROOT / "scripts" / "build_release.ps1").read_text(encoding="utf-8-sig")
    uv = re.search(r"\$UvVersion = '([^']+)'", ps1).group(1)
    assert _sh_value("UV_VERSION") == uv
    specs = re.search(r"^TORCH_SPECS=\(([^)]*)\)", SCRIPT, re.MULTILINE).group(1)
    assert re.findall(r'"([^"]+)"', specs) == list(engine.TORCH_SPECS)
    assert "--extra engine-mac --extra gigaam" in SCRIPT
    assert "constraints-mac.txt" in SCRIPT
    assert "aarch64-apple-darwin" in SCRIPT


def test_every_download_is_hash_pinned():
    pins = {}
    for line in (ROOT / "scripts" / "macos.sha256").read_text(encoding="utf-8").splitlines():
        if line.strip() and not line.startswith("#"):
            digest, name = line.split()
            pins[name] = digest
    assert set(pins) == {
        "uv-aarch64-apple-darwin.tar.gz",
        f"ffmpeg-{_sh_value('FFMPEG_VERSION')}.tar.xz",
        f"opus-{_sh_value('OPUS_VERSION')}.tar.gz",
    }
    assert all(re.fullmatch(r"[0-9a-f]{64}", digest) for digest in pins.values())
    for url in ("UV_URL", "FFMPEG_URL", "OPUS_URL"):
        assert _sh_value(url).startswith("https://")


def test_ffmpeg_is_built_lgpl_with_licenses_shipped():
    configure = SCRIPT[SCRIPT.index("./configure \\"):]
    configure = configure[: configure.index("make -j")]
    assert "--enable-gpl" not in configure and "--enable-nonfree" not in configure
    assert "--enable-libopus" in configure
    # Набор возможностей не зависит от образа раннера: автоопределение
    # выключено, нужное включено явно.
    for flag in ("--disable-autodetect", "--disable-network", "--enable-zlib", "--enable-bzlib"):
        assert flag in configure
    # Никаких установок на лету (brew — незакреплённая загрузка).
    assert "brew install" not in SCRIPT
    # Исходники FFmpeg и Opus идут в выпуск рядом с образом (LGPL).
    assert 'cp "$FFMPEG_TAR" "$OPUS_TAR" "$SOURCES/"' in SCRIPT
    assert 'echo "sources=$SOURCES"' in SCRIPT
    # Сборку проверяют: без GPL, под LGPL, без библиотек Homebrew.
    assert "--enable-(gpl|nonfree)" in SCRIPT
    assert "Lesser General Public License" in SCRIPT
    assert "otool -L" in SCRIPT
    for name in ("ffmpeg-LICENSE.txt", "uv-LICENSE.txt", "LICENSE", "NOTICE"):
        assert f'"$RESOURCES/{name}"' in SCRIPT
    for part in ("COPYING.LGPLv2.1", "opus-COPYING"):
        assert part in SCRIPT
    notice = (ROOT / "NOTICE").read_text(encoding="utf-8")
    assert "Opus" in notice and "LGPL configuration" in notice


def test_helper_is_built_and_self_tested():
    assert "swiftc -O -swift-version 5 -target arm64-apple-macos13.0" in SCRIPT
    assert "--self-test" in SCRIPT
    assert '"$RESOURCES/meet-audiotap"' in SCRIPT
    sign = (ROOT / "scripts" / "sign_macos.sh").read_text(encoding="utf-8")
    assert 'DMG_NAME="Meet_${VERSION}_aarch64.dmg"' in sign


def test_helper_speaks_the_python_protocol():
    swift = (ROOT / "mac" / "audiotap" / "main.swift").read_text(encoding="utf-8")
    for name, code in (("exitUsage", audiotap.EXIT_USAGE),
                       ("exitUnsupported", audiotap.EXIT_UNSUPPORTED),
                       ("exitFailed", audiotap.EXIT_FAILED),
                       ("exitPermission", audiotap.EXIT_PERMISSION)):
        assert f"let {name}: Int32 = {code}" in swift, name
    assert f"let protocolVersion = {audiotap.PROTOCOL}" in swift
    for mode in ('"--stream"', '"--mic-users"', '"--self-test"', '"--preflight"'):
        assert mode in swift
    # Звук самого Meet исключается: приложение оболочки — в фильтре захвата (0.5).
    assert '"--exclude-pid"' in swift and "excludingApplications: excluded" in swift
    assert '"exclude_pid": true' in swift
    assert '"format": "s16le"' in swift
    # Режимы разрешений: те же ключи и состояния, что разбирает Python.
    for mode in ('"--mic-status"', '"--request-mic"', '"--request-screen"'):
        assert mode in swift
    assert 'printJSON(["microphone": microphoneState()])' in swift
    assert '["screen": CGRequestScreenCaptureAccess() ?' in swift
    for state in audiotap.MIC_STATES:
        assert f'return "{state}"' in swift, state
    for state in audiotap.SCREEN_STATES:
        assert f'"{state}"' in swift, state
    # Помощник дописывает тишину раньше резидента: иначе дописали бы оба.
    from meet import recorder

    gap = float(re.search(r"private let silenceAfter = ([0-9.]+)", swift).group(1))
    limit = float(re.search(r"private let fillLimit = ([0-9.]+)", swift).group(1))
    assert gap < limit < recorder.TICK_PAD_S
    # --preflight: только проверка разрешения, коды 0 / 77.
    assert "exit(CGPreflightScreenCaptureAccess() ? exitOK : exitPermission)" in swift
    assert "private let errorEvery = 5.0" in swift


def test_capture_follows_the_main_display_without_a_new_handshake():
    """Смена мониторов и закрытие крышки: фильтр — по основному дисплею, при смене
    конфигурации или остановке потока захват пересобирается внутри процесса.
    Рукопожатие печатается один раз (резидент второго не ждёт), выход с кодом —
    только при отозванном разрешении."""
    swift = (ROOT / "mac" / "audiotap" / "main.swift").read_text(encoding="utf-8")
    assert "CGMainDisplayID()" in swift
    assert "$0.displayID == main" in swift
    assert re.search(r"CGDisplayRegisterReconfigurationCallback\(\s*displayReconfigured,", swift)
    assert ".beginConfigurationFlag" in swift
    assert swift.count('"meet_audiotap": protocolVersion, "rate": rate') == 1
    start = swift[swift.index("    func start() async {"):]
    start = start[:start.index("\n    }\n")]
    assert "printHandshake(rate: rate, channels: channels)" in start
    rebuild = swift[swift.index("    private func rebuild() async {"):]
    rebuild = rebuild[:rebuild.index("\n    }\n")]
    assert "makeStream()" in rebuild and "meet_audiotap" not in rebuild
    stopped = swift[swift.index("didStopWithError error: Error) {"):]
    stopped = stopped[:stopped.index("\n    }\n")]
    assert "scheduleRebuild()" in stopped
    assert "userDeclinedCode || !CGPreflightScreenCaptureAccess()" in stopped
    # Обратные вызовы смены дисплеев приходят через главный цикл событий.
    run = swift[swift.index("func runStream("):]
    run = run[:run.index("\n}\n")]
    assert "RunLoop.main.run()" in run and "dispatchMain()" not in run


def _block(swift: str, head: str, end: str = "\n}\n") -> str:
    part = swift[swift.index(head):]
    return part[:part.index(end)]


def test_process_tap_speaks_the_python_protocol():
    """Process tap (macOS 14.4+): тот же `--stream` с `--source process_tap` — то же
    рукопожатие и PCM s16le; глобальный перехват без процессов Meet (`--exclude-pid`)
    в частном aggregate-устройстве на встроенном выходе; `--check-tap` — 5 с записи
    и строка {"check", "frames", "peak"}, которую разбирает `audiotap.parse_check`."""
    swift = (ROOT / "mac" / "audiotap" / "main.swift").read_text(encoding="utf-8")
    assert f'"{audiotap.SOURCE_PROCESS_TAP}"' in swift
    for flag in ('"--source"', '"--check-tap"', '"--seconds"'):
        assert flag in swift, flag
    assert '"process_tap": processTap' in swift  # --self-test
    for name in ("AudioHardwareCreateProcessTap", "AudioHardwareDestroyProcessTap",
                 "AudioHardwareCreateAggregateDevice", "AudioHardwareDestroyAggregateDevice",
                 "CATapDescription(stereoGlobalTapButExcludeProcesses:",
                 "kAudioAggregateDeviceIsPrivateKey: true", "kAudioAggregateDeviceTapListKey",
                 "kAudioSubTapUIDKey", "kAudioTapPropertyFormat",
                 "AudioDeviceCreateIOProcIDWithBlock", "AudioDeviceStart", "AudioDeviceStop",
                 "AudioDeviceDestroyIOProcID"):
        assert name in swift, name
    # Выход для aggregate — встроенный, а не системный: тот меняется с наушниками.
    output = _block(swift, "func builtInOutputUID()")
    assert "kAudioDeviceTransportTypeBuiltIn" in output
    assert "kAudioHardwarePropertyDefaultOutputDevice" not in output
    # Процессы Meet (дерево --exclude-pid и службы WebKit, за которые оно отвечает) —
    # мимо перехвата, и начавшие звук позже — тоже.
    assert "kAudioHardwarePropertyProcessObjectList" in _block(swift, "func excludedProcesses(")
    assert "responsibility_get_pid_responsible_for_pid" in swift
    assert "kAudioTapPropertyDescription" in swift
    # Версия: 14.4+ (с 14.2 API есть, но ненадёжно), иначе — код «не поддерживается».
    assert swift.count("#available(macOS 14.4, *)") >= 3
    run = _block(swift, "func runStream(")
    assert 'stringOption("--source"' in run and "== processTapSource" in run
    # Рукопожатие — одна функция на оба источника, печатается один раз за запуск.
    handshake = _block(swift, "func printHandshake(")
    assert '"meet_audiotap": protocolVersion, "rate": rate' in handshake
    assert swift.count("printHandshake(rate: rate, channels: channels)") == 2
    stream = _block(swift, "final class ProcessTapStream", "\n}\n")
    assert "printHandshake(rate: rate, channels: channels)" in stream
    assert "exitPermission" not in stream  # нули и сбой — не «нет разрешения»
    # Тот же PCM: Float32 → s16le общей функцией.
    assert swift.count("appendPCM16(") >= 3
    # Нули во время записи — не повод выходить: process tap не проверяет «Запись экрана».
    tap = _block(swift, "final class ProcessTap", "\n}\n")
    assert "CGPreflightScreenCaptureAccess" not in tap and "exitPermission" not in tap
    # --check-tap: та же строка, что разбирает Python; отказ CoreAudio 'what' — код 77.
    check = _block(swift, "func checkTap(")
    for key in ('"meet_audiotap": protocolVersion', '"check": "process_tap"', '"frames"', '"peak"'):
        assert key in check, key
    assert "kAudioHardwareIllegalOperationError" in swift and "exitPermission" in check
    assert f"default: {audiotap.CHECK_SECONDS})" in check


def test_device_watch_speaks_the_python_protocol():
    """`--watch-devices`: те же ключи, поводы и типы подключения, что разбирает
    `audiotap.parse_devices`; подписка — на смену устройства по умолчанию, списка
    и «живости» выбранного; `--mic-users` — с устройствами ввода процесса."""
    swift = (ROOT / "mac" / "audiotap" / "main.swift").read_text(encoding="utf-8")
    assert '"--watch-devices"' in swift
    assert '"watch_devices": true' in swift  # --self-test
    for key in ('state["meet_audiotap"] = protocolVersion', 'state["watch"] = reason', '"default_input"',
                '"inputs"', '"uid"', '"name"', '"transport"', '"alive"'):
        assert key in swift, key
    for event in audiotap.WATCH_EVENTS:
        assert f'"{event}"' in swift, event
    for transport in (audiotap.TRANSPORT_BLUETOOTH, audiotap.TRANSPORT_BUILTIN):
        assert f'return "{transport}"' in swift, transport
    for name in ("AudioObjectAddPropertyListenerBlock", "AudioObjectRemovePropertyListenerBlock",
                 "kAudioHardwarePropertyDefaultInputDevice", "kAudioHardwarePropertyDevices",
                 "kAudioDevicePropertyDeviceIsAlive", "kAudioDevicePropertyTransportType",
                 "kAudioDeviceTransportTypeBluetooth", "kAudioDeviceTransportTypeBluetoothLE",
                 "kAudioDeviceTransportTypeBuiltIn"):
        assert name in swift, name
    # Кто какой микрофон слушает: Python сверяет UID с устройством по умолчанию.
    assert '"input_devices": inputDevices' in swift
    assert "kAudioProcessPropertyDevices" in swift
    # Выход по концу stdin — как у --stream: резидент закрывает его в конце записи.
    watch = swift[swift.index("func watchDevices()"):]
    assert "Darwin.read(STDIN_FILENO" in watch[:watch.index("\n}\n")]


def test_mic_users_watch_speaks_the_python_protocol():
    """`--watch-mic-users`: строка в формате `--mic-users` сразу и на каждую
    смену состава; поводы перечитать — список процессов CoreAudio, `IsRunning`
    процесса и `DeviceIsRunningSomewhere` устройств ввода и вывода по
    умолчанию, плюс страховка без новых процессов; на `IsRunningInput`
    CoreAudio уведомлений не шлёт, на него не подписываемся."""
    swift = (ROOT / "mac" / "audiotap" / "main.swift").read_text(encoding="utf-8")
    assert '"--watch-mic-users"' in swift
    assert '"watch_mic_users": micUsers' in swift  # --self-test
    usage = next(line for line in swift.splitlines() if 'printError("использование:' in line)
    assert "--watch-mic-users" in usage
    watch = _block(swift, "final class MicUsersWatch", "\n}\n")
    for name in ("kAudioHardwarePropertyProcessObjectList", "kAudioProcessPropertyIsRunning",
                 "kAudioDevicePropertyDeviceIsRunningSomewhere",
                 "kAudioHardwarePropertyDefaultInputDevice",
                 "kAudioHardwarePropertyDefaultOutputDevice",
                 "AudioObjectAddPropertyListenerBlock", "AudioObjectRemovePropertyListenerBlock",
                 "audioProcesses()", "lastState"):
        assert name in watch, name
    assert "kAudioProcessPropertyIsRunningInput" not in watch
    assert "kAudioProcessPropertyIsRunningOutput" not in watch
    # Та же строка, что у --mic-users, — её разбирает audiotap.parse_mic_users.
    assert '"meet_audiotap": protocolVersion, "supported": true, "processes": processes' in swift
    assert re.search(r"private let recheckEvery = 15(\.0)?\b", watch)
    # Выход по концу stdin — как у --watch-devices.
    run = _block(swift, "func watchMicUsers()")
    assert "Darwin.read(STDIN_FILENO" in run
    assert "dispatchMain()" in run


def test_workflow_dry_run_skips_windows_and_publishing():
    assert "workflow_dispatch:" in WORKFLOW
    assert re.search(r"macos_only:\n\s+description: .+\n\s+type: boolean\n\s+default: true", WORKFLOW)
    # Только на теге: и пуш, и ручной запуск без macos_only (ветка с именем
    # вида v1.2.3 выпуск не создаст) — у каждой job Windows (0.5: их четыре).
    for name in WINDOWS_JOBS:
        assert ("if: github.ref_type == 'tag' && (github.event_name == 'push' || "
                "(github.event_name == 'workflow_dispatch' && !inputs.macos_only))") in _job(name), name
    # Пуш в ветку пробного прогона собирает только macOS.
    assert 'branches: ["ci/macos-dry-run"]' in WORKFLOW
    assert "runs-on: macos-15" in WORKFLOW
    assert 'bash scripts/build_release_macos.sh "$VERSION"' in WORKFLOW
    publish = WORKFLOW[WORKFLOW.index("  publish-macos:"):]
    assert "needs: [release, macos]" in publish
    assert "SHA256SUMS.txt" in publish and "--clobber" in publish


WINDOWS_JOBS = ("test-python", "test-app", "build", "release")
JOBS = (*WINDOWS_JOBS, "test-python-macos", "macos", "publish-macos", "publish-macos-dry-run")


def _job(name: str) -> str:
    start = WORKFLOW.index(f"\n  {name}:\n")
    rest = WORKFLOW[start + 1:]
    nxt = [rest.find(f"\n  {j}:\n") for j in JOBS]
    ends = [i for i in nxt if i > 0]
    return rest[: min(ends)] if ends else rest


def test_token_is_read_only_except_for_publishing_jobs():
    """Пробный прогон (пуш в ci/macos-dry-run публичного репозитория) не
    получает пишущего токена: право писать — только у публикующих job."""
    top = "\n".join(line for line in WORKFLOW[: WORKFLOW.index("\njobs:")].splitlines()
                    if not line.startswith("#"))
    assert "permissions:\n  contents: read" in top
    assert "contents: write" not in top
    for job in ("release", "publish-macos"):
        assert "permissions:\n      contents: write" in _job(job), job
    for job in ("test-python", "test-app", "build", "macos", "publish-macos-dry-run"):
        assert "permissions:\n      contents: read" in _job(job), job
        assert "contents: write" not in _job(job), job
    # Публикация — только на теге.
    assert "if: github.ref_type == 'tag' && (github.event_name == 'push' || !inputs.macos_only)" \
        in _job("publish-macos")
    assert "if: github.ref_type != 'tag'" in _job("publish-macos-dry-run")


def test_no_checkout_keeps_the_token_on_disk():
    lines = WORKFLOW.splitlines()
    checkouts = [i for i, line in enumerate(lines) if "uses: actions/checkout@" in line]
    assert len(checkouts) == 8  # 0.5.1: + test-python-macos
    for i in checkouts:
        assert lines[i + 1].strip() == "with:" and lines[i + 2].strip() == "persist-credentials: false"


def test_publish_merges_checksums_and_uploads_the_image_first():
    publish = _job("publish-macos")
    assert "timeout-minutes:" in publish
    assert "scripts/merge_sums.py" in publish
    image = publish.index('gh release upload "$TAG" "$dmg" sources/*')
    sums = publish.index("gh release upload \"$TAG\" merged/SHA256SUMS.txt")
    assert image < sums
    dry = _job("publish-macos-dry-run")
    assert "scripts/merge_sums.py" in dry and "gh release" not in dry
    assert "sha256sum -c" in dry
    # Настоящая публикация не загрузит суммы без строки установщика Windows.
    check = publish.index("_x64-setup\\.exe$' merged/SHA256SUMS.txt")
    assert check < sums


def test_ffmpeg_cache_key_uses_the_runner_image():
    """ImageOS/ImageVersion — переменные машины: в контексте `env` их нет."""
    macos = _job("macos")
    assert 'echo "key=${ImageOS:-unknown}-${ImageVersion:-unknown}"' in macos
    assert "key: ffmpeg-mac-${{ steps.image.outputs.key }}-" in macos
    assert "env.ImageOS" not in WORKFLOW


def test_every_action_is_pinned_to_a_commit():
    for line in WORKFLOW.splitlines():
        if "uses:" in line:
            assert re.search(r"uses: [\w.-]+/[\w.-]+@[0-9a-f]{40} # ", line), line


def test_windows_bundle_config_is_untouched():
    conf = json.loads((TAURI / "tauri.conf.json").read_text(encoding="utf-8"))
    assert conf["productName"] == "meet"
    assert conf["bundle"]["targets"] == ["nsis"]
    assert "macOS" not in conf["bundle"]


def test_mac_bundle_config_and_permission_strings():
    mac = json.loads((TAURI / "tauri.macos.conf.json").read_text(encoding="utf-8"))
    assert mac["productName"] == "Meet"
    assert mac["bundle"]["targets"] == ["app", "dmg"]
    macos = mac["bundle"]["macOS"]
    assert macos["minimumSystemVersion"] == "14.0"
    # ad-hoc без секрета; свой сертификат — через APPLE_SIGNING_IDENTITY
    # (test_signing_*).
    assert macos["signingIdentity"] == "-"
    assert macos["hardenedRuntime"] is False
    plist = plistlib.loads((TAURI / macos["infoPlist"]).read_bytes())
    # Без главного окна — только строка меню (оболочка, `dock.rs`).
    assert plist["LSUIElement"] is True
    assert set(plist["CFBundleLocalizations"]) == {"ru", "en"}
    keys = ("NSMicrophoneUsageDescription", "NSAudioCaptureUsageDescription",
            "NSScreenCaptureUsageDescription")
    for key in keys:
        assert plist[key].startswith("Meet ")
    for target, source in macos["files"].items():
        assert target.startswith("Resources/") and target.endswith("InfoPlist.strings")
        text = (TAURI / source).read_text(encoding="utf-8")
        for key in keys:
            assert f'"{key}" = "Meet ' in text, (source, key)
    for icon in ("icons/icon.icns",):
        assert (TAURI / icon).is_file()


FOLDER_KEYS = ("NSDocumentsFolderUsageDescription", "NSDesktopFolderUsageDescription",
               "NSDownloadsFolderUsageDescription", "NSRemovableVolumesUsageDescription",
               "NSNetworkVolumesUsageDescription")


def _strings(path: Path) -> dict[str, str]:
    """Пары «ключ = значение» из InfoPlist.strings (формат, который пишем сами)."""
    text = path.read_text(encoding="utf-8")
    return dict(re.findall(r'^"(\w+)" = "((?:[^"\\]|\\.)*)";\s*$', text, re.MULTILINE))


def test_folder_and_volume_requests_explain_themselves():
    """Запросы к папкам и дискам (выгрузка в базу знаний, чтение базы агентом,
    движок на внешнем диске) приходят от Meet — у каждого свой текст на обоих языках."""
    mac = json.loads((TAURI / "tauri.macos.conf.json").read_text(encoding="utf-8"))
    macos = mac["bundle"]["macOS"]
    plist = plistlib.loads((TAURI / macos["infoPlist"]).read_bytes())
    sources = {Path(target).parent.name: TAURI / source for target, source in macos["files"].items()}
    assert set(sources) == {"ru.lproj", "en.lproj"}
    ru, en = _strings(sources["ru.lproj"]), _strings(sources["en.lproj"])
    for key in FOLDER_KEYS:
        assert plist[key].startswith("Meet "), key
        # Русский текст — тот же, что в Info.plist (язык разработки — ru).
        assert ru.get(key) == plist[key], key
        assert en.get(key, "").startswith("Meet "), key
        assert re.search("[а-яё]", ru[key], re.IGNORECASE), key
        assert not re.search("[а-яё]", en[key], re.IGNORECASE), key
    # Тексты разные: каждый объясняет свой запрос.
    assert len({plist[key] for key in FOLDER_KEYS}) == len(FOLDER_KEYS)
    assert len({en[key] for key in FOLDER_KEYS}) == len(FOLDER_KEYS)


# --- подпись своим сертификатом ------------------------------------------------------
#
# Сценарии подписи прогоняются настоящим bash с заглушками программ Apple
# (codesign, hdiutil, plutil, …): проверяется поведение, а не написание.

SHA1 = "68e9e1ae56bd808462a1f52fcff5083f544aba73"


def _bash() -> str | None:
    if sys.platform == "win32":
        git_bash = Path(r"C:\Program Files\Git\bin\bash.exe")
        return str(git_bash) if git_bash.is_file() else None
    return shutil.which("bash")


needs_bash = pytest.mark.skipif(_bash() is None, reason="нет bash")

STUBS = {
    "codesign": r"""
last="${@: -1}"
if [[ "$1" == "-d" && "$2" == "-r-" ]]; then
    base="$(basename "$last")"
    case "$base" in
        uv|ffmpeg|meet-audiotap) id="com.meet.desktop.$base" ;;
        *) id="com.meet.desktop" ;;
    esac
    case "${STUB_DR:-leaf}" in
        cdhash) echo '# designated => cdhash H"0011"' ;;
        root) echo "designated => identifier \"$id\" and certificate root = H\"$STUB_SHA\"" ;;
        *) echo "designated => identifier \"$id\" and certificate leaf = H\"$STUB_SHA\"" ;;
    esac
fi
""",
    "hdiutil": r"""
if [[ "$1" == "attach" ]]; then
    while [[ $# -gt 0 ]]; do
        [[ "$1" == "-mountpoint" ]] && mkdir -p "$2/Meet.app/Contents"
        shift
    done
elif [[ "$1" == "create" ]]; then
    touch "${@: -1}"
fi
""",
    "plutil": 'echo "${STUB_VERSION:-0.0.1}"',
    "xattr": "exit 1",
    "ditto": 'cp -R "$1" "$2"',
    "ln": "exit 0",
    "shasum": 'echo "' + "a" * 64 + '  ${@: -1}"',
    "security": "exit 0",
}


class Stubs:
    def __init__(self, tmp_path: Path):
        self.dir = tmp_path / "stubs"
        self.dir.mkdir()
        self.calls = tmp_path / "calls.txt"
        for name, body in STUBS.items():
            path = self.dir / name
            path.write_text(f'#!/bin/bash\necho "{name} $*" >> "$STUB_CALLS"\n{body}\nexit 0\n',
                            encoding="utf-8", newline="\n")
            path.chmod(0o755)
        self.env = tmp_path / "stubs.env"
        self.env.write_text(
            'PATH="$(cygpath -u "$STUB_DIR" 2>/dev/null || echo "$STUB_DIR"):$PATH"\n',
            encoding="utf-8", newline="\n")

    def run(self, script: str, *args: str, **env: str) -> subprocess.CompletedProcess:
        clean = {k: v for k, v in os.environ.items()
                 if not k.startswith(("MACOS_CERT", "MEET_", "GITHUB_"))}
        # Через BASH_ENV: Git Bash на Windows ставит свой /usr/bin перед PATH.
        clean.update(BASH_ENV=str(self.env), STUB_DIR=str(self.dir),
                     STUB_CALLS=str(self.calls), STUB_SHA=SHA1, **env)
        return subprocess.run([_bash(), str(ROOT / "scripts" / script), *args], env=clean,
                              capture_output=True, text=True, encoding="utf-8", timeout=60)

    def called(self, name: str) -> list[str]:
        if not self.calls.is_file():
            return []
        return [line for line in self.calls.read_text(encoding="utf-8").splitlines()
                if line.startswith(name + " ")]


def _fake_app(tmp_path: Path) -> Path:
    app = tmp_path / "bundle" / "macos" / "Meet.app"
    for helper in ("uv", "ffmpeg", "meet-audiotap"):
        (app / "Contents" / "Resources" / "resources").mkdir(parents=True, exist_ok=True)
        (app / "Contents" / "Resources" / "resources" / helper).write_text("x")
    return app


@needs_bash
def test_keychain_without_secret_warns_on_branches_and_fails_on_tags(tmp_path):
    stubs = Stubs(tmp_path)
    branch = stubs.run("macos_keychain.sh", "import")
    assert branch.returncode == 0, branch.stderr
    assert "::warning title=Подпись macOS::" in branch.stdout
    assert not re.search(r"[0-9A-F]{40}", branch.stdout)
    tag = stubs.run("macos_keychain.sh", "import", MEET_REQUIRE_SIGNING="true")
    assert tag.returncode != 0
    assert "сборка по тегу без сертификата" in tag.stderr
    assert not stubs.called("security")


@needs_bash
def test_tag_without_secret_is_not_packaged(tmp_path):
    stubs = Stubs(tmp_path)
    result = stubs.run("sign_macos.sh", str(_fake_app(tmp_path)), "0.0.1",
                       MEET_REQUIRE_SIGNING="true")
    assert result.returncode != 0
    assert not stubs.called("hdiutil") and not stubs.called("codesign")


@needs_bash
def test_branch_without_secret_packages_the_ad_hoc_app(tmp_path):
    stubs = Stubs(tmp_path)
    app = _fake_app(tmp_path)
    out = tmp_path / "out.txt"
    out.write_text("")
    result = stubs.run("sign_macos.sh", str(app), "0.0.1", GITHUB_OUTPUT=str(out))
    assert result.returncode == 0, result.stderr
    assert "::warning title=Подпись macOS::" in result.stdout
    # Без ключа — ничего не переподписывается.
    assert not stubs.called("codesign")
    dmg = tmp_path / "bundle" / "dmg" / "Meet_0.0.1_aarch64.dmg"
    assert dmg.is_file()
    sums = (tmp_path / "bundle" / "dmg" / "SHA256SUMS.txt").read_text(encoding="utf-8")
    assert sums == "a" * 64 + "  Meet_0.0.1_aarch64.dmg\n"
    create = " ".join(stubs.called("hdiutil"))
    assert "create -volname Meet -srcfolder" in create
    # Образ — с ссылкой на «Программы»; сам образ не подписывается.
    assert any("/Applications" in call for call in stubs.called("ln"))
    outputs = out.read_text(encoding="utf-8")
    assert "dmg_name=Meet_0.0.1_aarch64.dmg" in outputs and "sums=" in outputs


def _check(stubs: Stubs, tmp_path: Path, **env: str) -> subprocess.CompletedProcess:
    dmg = tmp_path / "Meet_0.0.1_aarch64.dmg"
    dmg.write_text("dmg")
    return stubs.run("check_macos_signature.sh", str(_fake_app(tmp_path)), str(dmg), "0.0.1",
                     **env)


@needs_bash
def test_signature_check_accepts_only_the_explicit_certificate_requirement(tmp_path):
    stubs = Stubs(tmp_path)
    ok = _check(stubs, tmp_path, MEET_SIGNING_SHA1=SHA1.upper(),
                MACOS_CERT_SHA1="68:E9:E1:AE:56:BD:80:84:62:A1:F5:2F:CF:F5:08:3F:54:4A:BA:73")
    assert ok.returncode == 0, ok.stderr
    assert f'designated => identifier "com.meet.desktop" and certificate leaf = H"{SHA1}"' \
        in ok.stdout
    assert "Meet.app из образа удовлетворяет требованию" in ok.stdout
    # Образ проверяется так же, как в приложении (mac_update.rs).
    attach = next(call for call in stubs.called("hdiutil") if call.startswith("hdiutil attach"))
    assert "-nobrowse -readonly -noautoopen -mountpoint" in attach
    rust = (TAURI / "src" / "mac_update.rs").read_text(encoding="utf-8")
    assert re.search(r'"attach",\s*"-nobrowse",\s*"-readonly",\s*"-noautoopen",\s*"-mountpoint"',
                     rust)
    verify = [call for call in stubs.called("codesign") if "-R" in call.split()]
    assert any("--strict" in call for call in verify)

    for bad in ({"STUB_DR": "cdhash"},                         # ad-hoc при сертификате
                {"STUB_DR": "root"},                           # не наше явное требование
                {"STUB_VERSION": "0.0.0"},                     # в образе не та версия
                {"MACOS_CERT_SHA1": "0" * 40}):                # не закреплённый сертификат
        failed = _check(_fresh(tmp_path), tmp_path, MEET_SIGNING_SHA1=SHA1, **bad)
        assert failed.returncode != 0, bad


def _fresh(tmp_path: Path) -> Stubs:
    fresh = tmp_path / f"run{len(list(tmp_path.glob('run*')))}"
    fresh.mkdir()
    return Stubs(fresh)


@needs_bash
def test_signature_check_without_certificate_warns_on_branches_and_fails_on_tags(tmp_path):
    stubs = Stubs(tmp_path)
    branch = _check(stubs, tmp_path, STUB_DR="cdhash")
    assert branch.returncode == 0, branch.stderr
    assert "::warning title=Подпись macOS::" in branch.stdout
    tag = _check(stubs, tmp_path, STUB_DR="cdhash", MEET_REQUIRE_SIGNING="true")
    assert tag.returncode != 0
    assert "сборка по тегу подписана ad-hoc" in tag.stderr


def _step(job: str, name: str) -> str:
    start = job.index(f"- name: {name}\n")
    nxt = job.find("\n      - ", start + 1)
    return job[start:] if nxt < 0 else job[start:nxt]


def test_key_reaches_only_the_signing_step_after_the_build():
    macos = _job("macos")
    names = ("Build Meet.app (unsigned)", "Sign and package", "Signature check",
             "Remove signing keychain")
    order = [macos.index(f"- name: {name}\n") for name in names]
    assert order == sorted(order)
    sign = _step(macos, "Sign and package")
    assert "MACOS_CERT_P12: ${{ secrets.MACOS_CERT_P12 }}" in sign
    assert "MACOS_CERT_PASSWORD: ${{ secrets.MACOS_CERT_PASSWORD }}" in sign
    assert "bash scripts/sign_macos.sh" in sign
    assert WORKFLOW.count("secrets.MACOS_CERT_P12") == 1
    assert WORKFLOW.count("secrets.MACOS_CERT_PASSWORD") == 1
    # Сборка (чужой код) ни ключа, ни подписи не видит; Tauri подписывает ad-hoc.
    assert "secrets." not in _step(macos, "Build Meet.app (unsigned)")
    for word in ("MACOS_CERT", "security ", "codesign --force", "--bundles app,dmg"):
        assert word not in SCRIPT, word
    assert "--bundles app)" in SCRIPT
    assert "unset APPLE_CERTIFICATE APPLE_CERTIFICATE_PASSWORD APPLE_SIGNING_IDENTITY" in SCRIPT
    cleanup = _step(macos, "Remove signing keychain")
    assert "if: always()" in cleanup and "macos_keychain.sh cleanup" in cleanup
    # Тег без подписи — сбой; закреплён SHA-1 сертификата.
    assert "MEET_REQUIRE_SIGNING: ${{ github.ref_type == 'tag' }}" in macos
    pin = re.search(r'MACOS_CERT_SHA1: "([0-9A-F]{40})"', macos)
    assert pin and pin.group(1).lower() == SHA1
    # Тот же SHA-1 вшивается в приложение при сборке (шаг обновления от
    # администратора проверяет им новую версию), а шаг администратора
    # прогоняется без прав через настоящий osascript.
    build = _step(macos, "Build Meet.app (unsigned)")
    assert "MEET_SIGNING_SHA1: ${{ env.MACOS_CERT_SHA1 }}" in build
    assert 'MEET_REQUIRE_SIGNING:-}" == "true"' in SCRIPT and "MEET_SIGNING_SHA1" in SCRIPT
    dry = _step(macos, "\"Privileged update script: dry run through osascript\"")
    assert "mac_install::tests::admin_script" in dry
    upload = macos[macos.index("actions/upload-artifact@"):]
    assert "steps.package.outputs.dmg" in upload and "steps.package.outputs.sums" in upload


def test_signing_uses_explicit_requirements_and_drops_the_key_at_once():
    sign = (ROOT / "scripts" / "sign_macos.sh").read_text(encoding="utf-8")
    assert '--requirements "=designated => identifier \\"$2\\" and certificate leaf = H\\"$SHA\\""' \
        in sign
    # Ключ удаляется до образа.
    assert sign.index("    keychain_cleanup\n") < sign.index("if hdiutil create")
    assert "trap keychain_cleanup EXIT" in sign


ENTITLEMENTS = ROOT / "app" / "src-tauri" / "macos" / "Meet.entitlements"


def test_entitlements_give_audio_input_and_nothing_wider():
    import plistlib

    rights = plistlib.loads(ENTITLEMENTS.read_bytes())
    assert rights == {"com.apple.security.device.audio-input": True}


def test_hardened_runtime_is_opt_in_and_uses_the_entitlements():
    sign = (ROOT / "scripts" / "sign_macos.sh").read_text(encoding="utf-8")
    assert '[[ "${MEET_HARDENED_RUNTIME:-}" == "1" ]]' in sign
    assert "app/src-tauri/macos/Meet.entitlements" in sign
    assert '--options runtime --entitlements "$ENTITLEMENTS" --timestamp)' in sign
    # Ad-hoc: без метки времени; обычная подпись остаётся прежней.
    assert '--options runtime --entitlements "$ENTITLEMENTS" \\\n        --timestamp=none' in sign
    assert "local extra=(--timestamp=none)" in sign
    # Пробный прогон CI — вручную, не на теге, и проверяет права в подписи.
    macos = _job("macos")
    assert "hardened_trial" in WORKFLOW
    package = _step(macos, "Sign and package")
    assert "github.ref_type != 'tag' && inputs.hardened_trial" in package
    check = _step(macos, "Hardened runtime check (trial)")
    assert "codesign -d --entitlements :-" in check
    assert "com.apple.security.device.audio-input" in check


@needs_bash
def test_hardened_runtime_without_certificate_resigns_ad_hoc_with_entitlements(tmp_path):
    stubs = Stubs(tmp_path)
    result = stubs.run("sign_macos.sh", str(_fake_app(tmp_path)), "0.0.1",
                       MEET_HARDENED_RUNTIME="1")
    assert result.returncode == 0, result.stderr
    calls = stubs.called("codesign")
    assert len(calls) == 4  # три помощника и пакет
    for call in calls:
        assert "--sign -" in call and "--options runtime" in call
        assert "Meet.entitlements" in call and "--timestamp=none" in call
    assert calls[-1].endswith("Meet.app")


@needs_bash
def test_default_signing_never_turns_on_hardened_runtime(tmp_path):
    stubs = Stubs(tmp_path)
    result = stubs.run("sign_macos.sh", str(_fake_app(tmp_path)), "0.0.1")
    assert result.returncode == 0, result.stderr
    assert not stubs.called("codesign")


# --- слияние сумм выпуска (scripts/merge_sums.py) ----------------------------------

def _merge_module():
    import importlib.util

    spec = importlib.util.spec_from_file_location("merge_sums", ROOT / "scripts" / "merge_sums.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


A, B, C = "a" * 64, "b" * 64, "c" * 64


def test_merge_keeps_windows_lines_and_replaces_the_image_line():
    merge = _merge_module().merge
    published = f"\ufeff{A}  meet_0.3.0_x64-setup.exe\r\n{C}  Meet_0.3.0_aarch64.dmg"
    new = f"{B}  Meet_0.3.0_aarch64.dmg\n"
    assert merge(published, new) == (f"{A}  meet_0.3.0_x64-setup.exe\n"
                                     f"{B}  Meet_0.3.0_aarch64.dmg\n")
    # Без перевода строки в конце и в двоичном режиме (`*имя`) — то же.
    assert merge(f"{A} *meet_0.3.0_x64-setup.exe", new).splitlines() == [
        f"{A}  meet_0.3.0_x64-setup.exe", f"{B}  Meet_0.3.0_aarch64.dmg"]
    assert merge("", new) == new


def test_merge_refuses_broken_new_sums(tmp_path):
    module = _merge_module()
    import pytest

    with pytest.raises(ValueError):
        module.merge("", "")
    with pytest.raises(ValueError):
        module.merge("", "not-a-hash  Meet_0.3.0_aarch64.dmg\n")
    published, new, out = tmp_path / "p.txt", tmp_path / "n.txt", tmp_path / "o.txt"
    published.write_bytes(f"{A}  meet_0.3.0_x64-setup.exe\r\n".encode())
    new.write_text(f"{B}  Meet_0.3.0_aarch64.dmg\n", encoding="utf-8")
    assert module.main([str(published), str(new), str(out)]) == 0
    assert out.read_bytes() == (f"{A}  meet_0.3.0_x64-setup.exe\n{B}  Meet_0.3.0_aarch64.dmg\n").encode()


def test_macos_ci_runs_the_full_python_suite_and_a_smoke_test():
    """0.5: живого Mac нет — весь набор Python (сведения, отчёт в сводке и артефактах)
    и смоук собранного приложения (резидент отвечает, окно живёт, снимок экрана)."""
    flow = (ROOT / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")
    # 0.5.1: весь набор — своей job тремя кусками рядом со сборкой (в 0.5.0 он
    # шёл в `macos` 90 минут, завис на 99% и снял сборку образа по таймауту);
    # зависший тест падает по --timeout, медленные — в --durations.
    full = _job("test-python-macos")
    assert "continue-on-error: true" in full and "shard: [1, 2, 3]" in full
    assert "MEET_TEST_SHARD: ${{ matrix.shard }}/3" in full and "-n auto" in full
    assert "pytest-timeout" in full and "--timeout=" in full and "--durations=" in full
    assert "--junitxml=build/macos-report/pytest.xml" in full and "GITHUB_STEP_SUMMARY" in full
    assert "name: macos-python-report-${{ matrix.shard }}" in full
    assert "full suite" not in _job("macos")
    assert "bash scripts/macos_smoke.sh .venv-ci/bin/python \"$APP\" build/macos-smoke" in flow
    smoke = (ROOT / "scripts" / "macos_smoke.sh").read_text(encoding="utf-8")
    assert "--headless" in smoke and "/state" in smoke and "screencapture" in smoke and "MEET_DATA_DIR" in smoke


def test_windows_release_runs_in_parallel_and_publishes_after_everything():
    """0.5: тесты Python — тремя кусками, окно и оболочка — отдельно, установщик —
    сразу; публикует `release`, когда все зелёные, из артефакта сборки."""
    python = _job("test-python")
    assert "shard: [1, 2, 3]" in python and "MEET_TEST_SHARD: ${{ matrix.shard }}/3" in python
    assert "-n auto" in python
    assert "needs:" not in _job("build") and "needs:" not in python and "needs:" not in _job("test-app")
    release = _job("release")
    assert "needs: [test-python, test-app, build]" in release
    assert "name: windows-release" in _job("build") and "name: windows-release" in release
    assert "npm ci" not in release and "cargo" not in release and "uv " not in release
    # Секреты подписи — только у сборки.
    for name in ("test-python", "test-app", "release", "macos"):
        assert "WINDOWS_SIGN" not in _job(name), name
