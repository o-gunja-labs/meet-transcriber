"""Старт ассистента под резидентом: этапы, сбои до готовности, повтор.

Ребёнок — та же заглушка, что в test_live_control (настоящий процесс):
по новому протоколу он публикует порт сразу (`ready: false`, `stage`), потом
«захват звука» (`capturing`), потом готовность (`ready: true`). Шаги
заглушка делает по файлам-разрешениям теста (`capture`, `ready`, `crash`).
"""

import json
import sys
import time
import urllib.request

import pytest

from meet import events, live_control, pcm_tap

# Заглушка ребёнка и фикстуры — общие с test_live_control.
from test_live_control import (  # noqa: F401  (фикстуры pytest)
    Recorder,
    Stub,
    _active,
    _idle,
    _wait_for,
    data_dir,
    make_live,
)

windows_only = pytest.mark.skipif(sys.platform != "win32", reason="поведение Windows")


def _allow(stub, name: str) -> None:
    (stub.notes / name).write_text("", encoding="utf-8")


def _log(data_dir) -> str:
    return (data_dir / "logs" / "live.log").read_text(encoding="utf-8")


def test_staged_start_reports_stages_capture_and_readiness(make_live, tmp_path):
    live, stub, rec = make_live("staged")
    live.start(tmp_path / "recordings")
    # Порт известен сразу: этап виден в статусе, ассистент ещё не пишет.
    _wait_for(lambda: live.status()["stage"] == "подключаюсь к записи…")
    status = live.status()
    assert status["starting"] is True and status["active"] is False
    assert status["ready"] is False
    assert live_control.LIVE_STAGE in rec.kinds()
    # Захват звука пошёл — это уже запись (active), но ассистент ещё не готов.
    _allow(stub, "capture")
    _wait_for(lambda: _active(live))
    status = live.status()
    assert status["ready"] is False and status["starting"] is False
    assert status["stage"] == "загружаю модель распознавания…"
    assert status["folder"].endswith("2026-10-01_10-00")
    assert status["started_at"] is not None  # часы записи — с захвата
    assert rec.last(live_control.LIVE_STARTED).data["folder"] == status["folder"]
    _allow(stub, "ready")
    _wait_for(lambda: live.status()["ready"])
    assert live.status()["stage"] is None
    assert rec.last(live_control.LIVE_STAGE).data == {"stage": None, "ready": True, "loading": None}


def test_what_still_loads_after_ready_reaches_the_status_and_events(make_live, tmp_path):
    """Готов — со звуком; распознавание и агент догружаются после: резидент
    читает `loading` из файла эндпоинта и после готовности, отдаёт его в
    status() и событием `live.stage` на каждую смену."""
    live, stub, rec = make_live("loading")
    live.start(tmp_path / "recordings")
    _wait_for(lambda: live.status()["ready"])
    _wait_for(lambda: (live.status()["loading"] or {}).get("asr") == {"state": "loading"})
    _allow(stub, "asr")
    _wait_for(lambda: live.status()["loading"]["asr"] == {"state": "ready"})
    _allow(stub, "agent")
    _wait_for(lambda: live.status()["loading"]["agent"]["state"] == "error")
    assert live.status()["loading"]["agent"]["error"] == "вход в Claude Code не выполнен (claude auth login)"
    seen = [e.data.get("loading") for e in rec.events if e.kind == live_control.LIVE_STAGE]
    assert {"asr": {"state": "ready"}, "agent": {"state": "loading"}} in seen
    assert seen[-1]["agent"]["state"] == "error"
    live.stop()
    _wait_for(lambda: _idle(live))
    assert live.status()["loading"] is None


def test_old_style_endpoint_means_ready(make_live, tmp_path):
    live, _, _ = make_live()
    live.start(tmp_path / "recordings")
    _wait_for(lambda: _active(live))
    assert live.status()["ready"] is True and live.status()["stage"] is None


def test_stage_progress_extends_the_start_deadline(make_live, tmp_path):
    """Медленный, но идущий старт не убивают: таймаут — на этап, а не на весь старт."""
    # start_timeout — с запасом: старт настоящего процесса под нагрузкой бывает дольше секунды;
    # тугой здесь только этапный таймаут.
    # Каждый этап длится 2,5 с при этапном таймауте 4 с (запас 1,5 с на машину CI
    # под нагрузкой), а весь старт — 5 с, дольше этапного таймаута.
    live, stub, rec = make_live("staged", start_timeout=10.0, stage_timeout=4.0)
    live.start(tmp_path / "recordings")
    _wait_for(lambda: live.status()["stage"] == "подключаюсь к записи…")
    time.sleep(2.5)  # меньше этапного таймаута — жив
    _allow(stub, "capture")
    _wait_for(lambda: _active(live))
    time.sleep(2.5)
    assert live.busy() and live_control.LIVE_FAILED not in rec.kinds()
    _allow(stub, "ready")
    _wait_for(lambda: live.status()["ready"])


def test_stalled_stage_is_killed_with_its_name_in_the_error_and_log(make_live, data_dir,
                                                                   tmp_path):
    live, stub, rec = make_live("stall", stage_timeout=0.5, max_attempts=1)
    live.start(tmp_path / "recordings")
    _wait_for(lambda: live_control.LIVE_FAILED in rec.kinds())
    error = rec.last(live_control.LIVE_FAILED).data["error"]
    assert "не запустился" in error and "подключаюсь к записи" in error
    assert stub.processes[0].poll() is not None
    log = _log(data_dir)
    assert error in log  # причина — в live.log, а не только в журнале резидента


@windows_only
def test_silent_native_crash_leaves_its_code_in_live_log(make_live, data_dir, tmp_path):
    live, _, rec = make_live("native-crash", max_attempts=1)
    live.start(tmp_path / "recordings")
    _wait_for(lambda: live_control.LIVE_FAILED in rec.kinds())
    error = rec.last(live_control.LIVE_FAILED).data["error"]
    assert "0xC0000005" in error
    assert "0xC0000005" in _log(data_dir)


def test_failed_start_is_retried_once(make_live, data_dir, tmp_path):
    live, stub, rec = make_live("fail-once")
    live.start(tmp_path / "recordings")
    _wait_for(lambda: _active(live))
    assert len(stub.processes) == 2
    assert live_control.LIVE_FAILED not in rec.kinds()
    assert live.status()["error"] is None
    log = _log(data_dir)
    assert "RuntimeError: модель не загрузилась" in log
    assert "повторяю запуск" in log


def test_retry_is_attempted_only_once(make_live, data_dir, tmp_path):
    live, stub, rec = make_live("native-crash")
    live.start(tmp_path / "recordings")
    _wait_for(lambda: live_control.LIVE_FAILED in rec.kinds())
    assert len(stub.processes) == 2
    assert not live.busy()


def test_fatal_error_is_not_retried(make_live, data_dir, tmp_path):
    live, stub, rec = make_live("fatal")
    live.start(tmp_path / "recordings")
    _wait_for(lambda: live_control.LIVE_FAILED in rec.kinds())
    assert len(stub.processes) == 1
    assert rec.last(live_control.LIVE_FAILED).data["error"] == \
        "Авторизация Claude не прошла: войдите заново"


def test_crash_after_capture_of_own_recording_is_not_retried(make_live, data_dir, tmp_path):
    """Своя запись уже пишется (папка с дорожками) — повтор начал бы другую
    папку: сообщаем об ошибке, запись остаётся в библиотеке."""
    live, stub, rec = make_live("crash-loading")
    live.start(tmp_path / "recordings")
    _allow(stub, "capture")
    _wait_for(lambda: _active(live))
    _allow(stub, "crash")
    _wait_for(lambda: live_control.LIVE_FAILED in rec.kinds())
    failed = rec.last(live_control.LIVE_FAILED).data
    assert failed["error"] == "OSError: модель повреждена"
    assert failed["folder"].endswith("2026-10-01_10-00")
    assert len(stub.processes) == 1
    assert "OSError: модель повреждена" in _log(data_dir)


def test_stop_during_staged_start_is_graceful(make_live, tmp_path):
    """Порт известен — остановка во время загрузки модели штатная (/stop):
    уже идущая запись дописывается, а не убивается."""
    live, stub, rec = make_live("staged")
    live.start(tmp_path / "recordings")
    _allow(stub, "capture")
    _wait_for(lambda: _active(live))
    live.stop(wait=True)
    assert stub.note("stop") == [""]
    assert stub.note("stopped_before_ready") == [""]
    stopped = rec.last(live_control.LIVE_STOPPED).data
    assert stopped["error"] is None and stopped["complete"] is True
    assert stopped["folder"].endswith("2026-10-01_10-00")


def test_crash_mid_meeting_is_reported_in_live_log(make_live, data_dir, tmp_path):
    live, stub, rec = make_live()
    live.start(tmp_path / "recordings")
    _wait_for(lambda: _active(live))
    try:
        urllib.request.urlopen(urllib.request.Request(
            f"http://127.0.0.1:{live._port}/crash", data=b"{}", method="POST"),
            timeout=5).close()
    except OSError:
        pass  # заглушка умирает, не дописав ответ, — так и задумано
    _wait_for(lambda: live_control.LIVE_FAILED in rec.kinds())
    assert len(stub.processes) == 1  # посреди встречи — не повтор, а сообщение
    log = _log(data_dir)
    assert "ассистент завершился" in log and "код 3" in log


def _hub():
    hub = pcm_tap.TapHub()
    hub.begin(1)
    hub.configure(0, "mic.opus", 16000, 1)
    return hub


def test_attached_retry_gets_a_fresh_tap(make_live, tmp_path):
    live, stub, rec = make_live("fail-once")
    hub = _hub()
    folder = tmp_path / "rec" / "f"
    folder.mkdir(parents=True)
    first = pcm_tap.TapServer(hub)
    made = []

    def reopen():
        made.append(pcm_tap.TapServer(hub))
        return made[-1]

    live.start(tmp_path / "rec", attach={"folder": str(folder), "server": first,
                                         "reopen": reopen})
    _wait_for(lambda: _active(live))
    assert len(made) == 1 and first.closed
    argv = stub.argv
    assert argv[argv.index("--tap-port") + 1] == str(made[0].port)
    assert stub.note("env_token")[-1] == made[0].token
    live.stop(wait=True)
    _wait_for(lambda: made[0].closed)


def test_attached_start_without_reopen_is_not_retried(make_live, tmp_path):
    live, stub, rec = make_live("fail-once")
    folder = tmp_path / "rec" / "f"
    folder.mkdir(parents=True)
    live.start(tmp_path / "rec", attach={"folder": str(folder),
                                         "server": pcm_tap.TapServer(_hub())})
    _wait_for(lambda: live_control.LIVE_FAILED in rec.kinds())
    assert len(stub.processes) == 1


def test_stage_reaches_the_resident_log_once_per_change(data_dir, tmp_path):
    stub = Stub(tmp_path, "staged")
    bus = events.EventBus()
    rec = Recorder(bus)
    logged = []
    live = live_control.LiveControl(bus, spawn=stub, log=logged.append)
    try:
        live.start(tmp_path / "recordings")
        _wait_for(lambda: live.status()["stage"] == "подключаюсь к записи…")
        _allow(stub, "capture")
        _wait_for(lambda: _active(live))
        _allow(stub, "ready")
        _wait_for(lambda: live.status()["ready"])
        stages = [e.data.get("stage") for e in rec.events if e.kind == live_control.LIVE_STAGE]
        assert stages == ["подключаюсь к записи…", "загружаю модель распознавания…", None]
        assert any("слушает" in line for line in logged)
    finally:
        live.stop(wait=True)
        stub.cleanup()


def test_endpoint_reading_keeps_new_fields(tmp_path):
    path = tmp_path / "live.json"
    path.write_text(json.dumps({"port": 5, "pid": 7, "folder": "F", "ready": False,
                                "stage": "x"}), encoding="utf-8")
    assert live_control._read_endpoint(path, 7)["stage"] == "x"


@windows_only
def test_silent_crash_after_a_progress_line_is_not_shown_as_that_line(make_live, data_dir,
                                                                      tmp_path):
    """Последняя строка вывода — ход работы, а не ошибка: в окне — «аварийно
    завершился» с кодом, а не «старт: модель … загружена»."""
    live, _, rec = make_live("progress-crash", max_attempts=1)
    live.start(tmp_path / "recordings")
    _wait_for(lambda: live_control.LIVE_FAILED in rec.kinds())
    error = rec.last(live_control.LIVE_FAILED).data["error"]
    assert error == "Ассистент аварийно завершился (код 0xC0000005)"
    assert "0xC0000005" in _log(data_dir)


def test_child_error_classification(tmp_path):
    log = tmp_path / "live.log"

    def error(text, code):
        log.write_text(text, encoding="utf-8")
        return live_control._child_error(log, 0, code)

    assert error("старт: импорты\nRuntimeError: модель повреждена\n", 1) == \
        "RuntimeError: модель повреждена"
    assert error("Traceback (most recent call last):\n  File x\ngigaam.Unavailable: нет\n", 1) \
        == "gigaam.Unavailable: нет"
    assert error("Подключите Claude Code или Codex в настройках\n", live_control.EXIT_FATAL) == \
        "Подключите Claude Code или Codex в настройках"
    assert error("живые подсказки: calm\n", 1) == "Ассистент аварийно завершился (код 1)"
    assert error("", -1073741819) == "Ассистент аварийно завершился (код 0xC0000005)"


def test_stage_timeout_while_capturing_stops_gracefully_and_keeps_the_recording(make_live,
                                                                               tmp_path):
    """Своя запись уже пишется, а модель так и не загрузилась: не убийство, а
    штатная остановка — запись дописана и уходит в расшифровку, причина видна."""
    live, stub, rec = make_live("staged", stage_timeout=1.0, max_attempts=1)
    live.start(tmp_path / "recordings")
    _wait_for(lambda: live.status()["stage"] == "подключаюсь к записи…")
    _allow(stub, "capture")
    _wait_for(lambda: live_control.LIVE_STOPPED in rec.kinds(), timeout=20)
    stopped = rec.last(live_control.LIVE_STOPPED).data
    assert stub.note("stop") == [""] and stub.note("stopped_before_ready") == [""]
    assert stopped["complete"] is True
    assert "не запустился" in stopped["error"] and "загружаю модель" in stopped["error"]
    assert live.status()["ended_by"] == live_control.ENDED_CRASH


def test_attached_stage_timeout_while_capturing_says_the_recording_goes_on(make_live, tmp_path):
    live, stub, rec = make_live("staged", stage_timeout=1.0, max_attempts=1)
    folder = tmp_path / "rec" / "f"
    folder.mkdir(parents=True)
    live.start(tmp_path / "rec", attach={"folder": str(folder),
                                         "server": pcm_tap.TapServer(_hub())})
    _wait_for(lambda: live.status()["stage"] == "подключаюсь к записи…")
    _allow(stub, "capture")
    _wait_for(lambda: live_control.LIVE_FAILED in rec.kinds(), timeout=20)
    error = rec.last(live_control.LIVE_FAILED).data["error"]
    assert error.startswith("Ассистент не запустился за ") and "загружаю модель" in error
    assert error.endswith(" — запись продолжается")
    assert error.count("Ассистент") == 1  # без двойного «не запустился»
    assert stub.note("stop") == [""]  # штатно, а не убийство


def test_whole_start_is_capped(make_live, tmp_path):
    live, stub, rec = make_live("staged", start_timeout=10.0, stage_timeout=10.0,
                                start_max=2.0, max_attempts=1)
    live.start(tmp_path / "recordings")
    _wait_for(lambda: live_control.LIVE_FAILED in rec.kinds(), timeout=20)
    assert "не запустился за 2 с" in rec.last(live_control.LIVE_FAILED).data["error"]


@windows_only
def test_attached_crash_says_the_recording_goes_on(make_live, tmp_path):
    live, stub, rec = make_live("native-crash", max_attempts=1)
    folder = tmp_path / "rec" / "f"
    folder.mkdir(parents=True)
    live.start(tmp_path / "rec", attach={"folder": str(folder),
                                         "server": pcm_tap.TapServer(_hub())})
    _wait_for(lambda: live_control.LIVE_FAILED in rec.kinds())
    assert rec.last(live_control.LIVE_FAILED).data["error"] == (
        "Ассистент аварийно завершился (код 0xC0000005) — запись продолжается")


def test_stop_rereads_the_endpoint_before_killing(make_live, tmp_path, monkeypatch):
    """Ребёнок опубликовал порт в паузе опроса: остановка — /stop, не убийство."""
    live, stub, rec = make_live("staged", poll_s=5.0)
    live.start(tmp_path / "recordings")
    _wait_for(lambda: (live_control.endpoint_path()).exists())
    _allow(stub, "capture")
    time.sleep(0.3)
    live.stop(wait=True)
    assert stub.note("stop") == [""]


def test_watch_thread_failure_is_reported_not_silent(make_live, tmp_path, monkeypatch):
    live, stub, rec = make_live("fail-once")

    def broken(*a, **kw):
        raise ValueError("сломалось")

    monkeypatch.setattr(live, "_retry", broken)
    live.start(tmp_path / "recordings")
    _wait_for(lambda: live_control.LIVE_FAILED in rec.kinds())
    assert "сломалось" in rec.last(live_control.LIVE_FAILED).data["error"]
    assert not live.busy()


def test_child_and_resident_agree_on_the_no_retry_code():
    from meet.assist import app

    assert app.EXIT_FATAL == live_control.EXIT_FATAL
    assert live_control.EXIT_FATAL != 3  # 3 — abort()/std::terminate у MSVC CRT


def test_each_failure_is_stamped_so_the_window_sees_a_repeat(make_live, tmp_path):
    live, stub, rec = make_live("fatal")
    live.start(tmp_path / "recordings")
    _wait_for(lambda: live_control.LIVE_FAILED in rec.kinds())
    first = live.status()["error_at"]
    assert isinstance(first, float)
    live.start(tmp_path / "recordings")
    assert live.status()["error_at"] is None  # новый старт — ошибки нет
    _wait_for(lambda: live.status()["error_at"] not in (None, first))
    assert live.status()["error"] == "Авторизация Claude не прошла: войдите заново"


def test_recording_goes_on_wording_never_doubles():
    goes_on = live_control.recording_goes_on
    assert goes_on("RuntimeError: x", ready=True) == \
        "Ассистент упал — запись продолжается: RuntimeError: x"
    assert goes_on("Ассистент не запустился: модель распознавания не скачана", ready=False) == \
        "Ассистент не запустился — запись продолжается: модель распознавания не скачана"
    assert goes_on("Ассистент не запустился за 121 с: этап «x» не закончился", ready=False) == \
        "Ассистент не запустился за 121 с: этап «x» не закончился — запись продолжается"
    done = "Ассистент упал — запись продолжается: RuntimeError: x"
    assert goes_on(done, ready=True) == done


def test_only_the_last_traceback_makes_the_last_line_an_error(tmp_path):
    log = tmp_path / "live.log"
    log.write_text("\n".join([
        "Traceback (most recent call last):",
        '  File "web.py", line 1',
        "ConnectionResetError: клиент ушёл",
        "старт: модель загружена — за 4.0 с",
    ]) + "\n", encoding="utf-8")
    assert live_control._child_error(log, 0, -1073741819) == \
        "Ассистент аварийно завершился (код 0xC0000005)"
    log.write_text("\n".join([
        "старт: импорты",
        "Traceback (most recent call last):",
        '  File "x.py", line 2',
        "    load()",
        "gigaam.Unavailable: нет файла",
    ]) + "\n", encoding="utf-8")
    assert live_control._child_error(log, 0, 1) == "gigaam.Unavailable: нет файла"
