import json
import os
import struct
import subprocess
import sys
import threading
import time
import wave
from pathlib import Path
from types import SimpleNamespace

import pytest

import meet.recorder as recorder
from meet import events
from meet.recorder import (
    LOCK_NAME,
    WavWriter,
    _acquire_lock,
    _make_converter,
    _pid_alive,
    record,
)

windows_only = pytest.mark.skipif(sys.platform != "win32", reason="поведение Windows")


# --- конвертация PCM к каноническому формату дорожки ---


def test_converter_passthrough_when_formats_match():
    conv = _make_converter(16000, 1, 16000, 1)
    data = struct.pack("<4h", 1, -2, 3, -4)
    assert conv(data) == data
    conv2 = _make_converter(48000, 2, 48000, 2)
    assert conv2(data) == data


def test_converter_averages_stereo_to_mono():
    conv = _make_converter(48000, 2, 48000, 1)
    data = struct.pack("<4h", 100, 200, -100, -300)  # 2 стерео-фрейма
    assert struct.unpack("<2h", conv(data)) == (150, -200)


def test_converter_duplicates_mono_to_stereo():
    conv = _make_converter(48000, 1, 48000, 2)
    data = struct.pack("<2h", 7, -9)
    assert struct.unpack("<4h", conv(data)) == (7, 7, -9, -9)


def test_converter_resamples_rate():
    conv = _make_converter(32000, 1, 16000, 1)
    out = conv(b"\x00\x00" * 3200)  # 0.1 с на 32 кГц
    assert abs(len(out) // 2 - 1600) <= 16  # ~0.1 с на 16 кГц


def test_converter_resample_state_carries_between_calls():
    # Нарастающий сигнал двумя вызовами: длины кусков должны сойтись к половине
    conv = _make_converter(32000, 1, 16000, 1)
    ramp = struct.pack("<320h", *range(320))
    total = len(conv(ramp)) + len(conv(ramp))
    assert abs(total // 2 - 320) <= 4


def test_converter_takes_first_two_channels_of_many():
    conv = _make_converter(16000, 4, 16000, 1)
    # 2 фрейма по 4 канала: моно = среднее первых двух каналов
    data = struct.pack("<8h", 10, 20, 999, 999, 30, 40, 999, 999)
    assert struct.unpack("<2h", conv(data)) == (15, 35)


def test_converter_many_to_stereo_needs_no_audioop(monkeypatch):
    # >2 каналов режутся array — на Python 3.13 (без audioop) должно работать
    import builtins

    real_import = builtins.__import__

    def no_audioop(name, *args, **kwargs):
        if name == "audioop":
            raise ModuleNotFoundError("No module named 'audioop'")
        return real_import(name, *args, **kwargs)

    monkeypatch.setattr(builtins, "__import__", no_audioop)
    conv = _make_converter(48000, 4, 48000, 2)
    data = struct.pack("<8h", 1, 2, 999, 999, 3, 4, 999, 999)
    assert struct.unpack("<4h", conv(data)) == (1, 2, 3, 4)


def test_converter_needs_no_audioop_for_any_conversion(monkeypatch):
    """Смена устройства с другой частотой и числом каналов работает и на
    Python 3.13, где модуля audioop нет."""
    import builtins

    real_import = builtins.__import__

    def no_audioop(name, *args, **kwargs):
        if name == "audioop":
            raise ModuleNotFoundError("No module named 'audioop'")
        return real_import(name, *args, **kwargs)

    monkeypatch.setattr(builtins, "__import__", no_audioop)
    for formats in ((48000, 2, 16000, 1), (16000, 1, 48000, 2), (44100, 6, 48000, 2)):
        conv = _make_converter(*formats)
        src_rate, src_ch, dst_rate, dst_ch = formats
        out = conv(b"\x01\x00" * (src_ch * src_rate // 10))  # 0,1 с
        assert abs(len(out) // (2 * dst_ch) - dst_rate // 10) <= 2


# Эталон — audioop (Python 3.12): numpy-конвертер даёт то же самое.


def _signal(rate: int, channels: int, seconds: float, seed: int = 1) -> bytes:
    """Речь-подобный тест: две синусоиды разной частоты по каналам плюс шум."""
    import numpy as np

    n = int(rate * seconds)
    t = np.arange(n) / rate
    rng = np.random.default_rng(seed)
    chans = [8000 * np.sin(2 * np.pi * (220 + 110 * c) * t) + rng.normal(0, 500, n)
             for c in range(channels)]
    return np.clip(np.stack(chans, axis=1), -32768, 32767).astype("<i2").tobytes()


def _chunks(data: bytes, frame: int, frames: int = 1024):
    step = frame * frames
    return [data[i:i + step] for i in range(0, len(data), step)]


def _audioop_reference(src_rate, src_ch, dst_rate, dst_ch):
    """Прежний конвертер на audioop: первые два канала, моно/стерео, ratecv с
    состоянием между вызовами."""
    import array
    import warnings

    with warnings.catch_warnings():
        warnings.simplefilter("ignore", DeprecationWarning)
        audioop = pytest.importorskip("audioop")
    state = None

    def convert(data: bytes) -> bytes:
        nonlocal state
        ch = src_ch
        if ch > 2:
            samples = array.array("h", data)
            frames = len(samples) // ch
            stereo = array.array("h", bytes(4 * frames))
            stereo[0::2] = samples[0: frames * ch: ch]
            stereo[1::2] = samples[1: frames * ch: ch]
            data, ch = stereo.tobytes(), 2
        if ch == 2 and dst_ch == 1:
            data = audioop.tomono(data, 2, 0.5, 0.5)
        elif ch == 1 and dst_ch == 2:
            data = audioop.tostereo(data, 2, 1, 1)
        if src_rate != dst_rate:
            data, state = audioop.ratecv(data, 2, dst_ch, src_rate, dst_rate, state)
        return data

    return convert


def _samples(data: bytes):
    import numpy as np

    return np.frombuffer(data, dtype="<i2").astype(np.int32)


@pytest.mark.parametrize("formats", [
    (48000, 2, 16000, 1),  # гарнитура → дорожка микрофона
    (16000, 1, 48000, 2),  # обратно, с повтором каналов
    (44100, 1, 48000, 1),  # некратные частоты
    (48000, 6, 16000, 2),  # 5.1 → первые два канала
])
def test_converter_matches_audioop_in_1024_frame_chunks(formats):
    src_rate, src_ch, dst_rate, dst_ch = formats
    ref = _audioop_reference(*formats)
    conv = _make_converter(*formats)
    data = _signal(src_rate, src_ch, 1.0)
    chunks = _chunks(data, 2 * src_ch)
    got = b"".join(conv(c) for c in chunks)
    want = b"".join(ref(c) for c in chunks)
    assert abs(len(got) // (2 * dst_ch) - dst_rate) <= 2  # длительность та же
    assert len(got) == len(want)
    assert abs(_samples(got) - _samples(want)).max() <= 2  # расхождение — округление


def test_converter_carries_state_across_chunks_without_seams():
    """Поток кусками по 1024 кадра даёт то же, что и одним куском: на стыках
    нет ни пропущенных, ни лишних отсчётов (щелчков)."""
    data = _signal(48000, 2, 2.0, seed=7)
    whole = _make_converter(48000, 2, 16000, 1)(data)
    conv = _make_converter(48000, 2, 16000, 1)
    chunked = b"".join(conv(c) for c in _chunks(data, 4))
    assert len(chunked) == len(whole)
    assert abs(_samples(chunked) - _samples(whole)).max() <= 1
    odd = _make_converter(44100, 1, 16000, 1)
    src = _signal(44100, 1, 1.0, seed=3)
    pieces = [src[i:i + 2 * 333] for i in range(0, len(src), 2 * 333)]  # 333 кадра
    assert b"".join(odd(p) for p in pieces) == _make_converter(44100, 1, 16000, 1)(src)


# --- WavWriter (легаси-формат, транскрибируется как прежде) ---


def test_closed_file_is_valid_wav(tmp_path):
    path = tmp_path / "out.wav"
    w = WavWriter(path, channels=2, rate=48000)
    w.write(b"\x00\x00" * 2 * 480)  # 480 стерео-фреймов int16
    w.close()
    with wave.open(str(path), "rb") as wf:
        assert wf.getnchannels() == 2
        assert wf.getframerate() == 48000
        assert wf.getsampwidth() == 2
        assert wf.getnframes() == 480


def test_unclosed_file_has_streamable_header(tmp_path):
    path = tmp_path / "crash.wav"
    w = WavWriter(path, channels=1, rate=16000)
    w.write(b"\x00\x00" * 160)
    w._f.flush()  # имитация сбоя: данные на диске, close() не вызван
    raw = path.read_bytes()
    assert raw[:4] == b"RIFF" and raw[8:12] == b"WAVE"
    assert struct.unpack("<I", raw[4:8])[0] == 0xFFFFFFFF  # placeholder, не 0
    assert len(raw) == 44 + 320


# --- lock-файл записи ---


def _finished_pid() -> int:
    """PID уже завершившегося процесса. Именно subprocess.run, не Popen:
    Popen держит хэндл процесса, и Windows сохраняет объект процесса живым
    (OpenProcess на «мёртвый» pid сработал бы) — run() закрывает хэндл.

    IMPORTANT: после выхода объект процесса освобождается не мгновенно, и
    OpenProcess ещё несколько миллисекунд отдаёт хэндл на завершившийся pid.
    Поэтому ждём здесь, а не в каждом тесте: иначе они флейкают в общем прогоне.
    """
    out = subprocess.run(
        [sys.executable, "-c", "import os; print(os.getpid())"],
        capture_output=True,
        text=True,
    )
    pid = int(out.stdout.strip())
    deadline = time.monotonic() + 2.0
    while _pid_alive(pid) and time.monotonic() < deadline:
        time.sleep(0.02)
    return pid


def test_pid_alive_for_self():
    assert _pid_alive(os.getpid()) is True


def test_pid_alive_for_dead_process():
    # ожидание освобождения объекта процесса — внутри _finished_pid
    assert _pid_alive(_finished_pid()) is False


def test_acquire_lock_writes_pid_and_folder(tmp_path):
    lock = _acquire_lock(tmp_path, tmp_path / "rec1")
    data = json.loads(lock.read_text(encoding="utf-8"))
    assert data["pid"] == os.getpid()
    assert data["folder"].endswith("rec1")


def test_acquire_lock_refuses_when_pid_alive(tmp_path):
    (tmp_path / LOCK_NAME).write_text(
        json.dumps({"pid": os.getpid(), "folder": "x"}), encoding="utf-8"
    )
    with pytest.raises(SystemExit, match="уже идёт"):
        _acquire_lock(tmp_path, tmp_path / "rec2")


def test_acquire_lock_overwrites_stale(tmp_path):
    (tmp_path / LOCK_NAME).write_text(
        json.dumps({"pid": _finished_pid(), "folder": "x"}), encoding="utf-8"
    )
    lock = _acquire_lock(tmp_path, tmp_path / "rec3")
    assert json.loads(lock.read_text(encoding="utf-8"))["pid"] == os.getpid()


# --- фейки аудио-стека ---
# _FakePyAudio моделирует ключевое свойство PortAudio: снимок устройств
# делается в момент создания инстанса и дальше не обновляется.


class _FakeAudioStream:
    def __init__(self, callback=None, autostart=True):
        self.callback = callback
        self.active = autostart
        self.closed = False

    def start_stream(self):
        self.active = True

    def is_active(self):
        return self.active

    def stop_stream(self):
        self.active = False

    def close(self):
        self.closed = True

    def pump(self, data: bytes):
        """Впрыснуть PCM через callback, как это делает PortAudio."""
        return self.callback(data, len(data) // 2, None, 0)


class _FakePyAudio:
    devices: dict = {}  # {"render": {...}|None, "capture": {...}|None}
    # Остальные устройства WASAPI по индексу (≥ 2): закрепляемые микрофоны и
    # loopback'и. Ключ "isLoopbackDevice" — как у pyaudiowpatch.
    extras: dict = {}
    live: list = []  # незатерминированные инстансы
    streams: list = []  # все открытые стримы по порядку
    fail_open: set = set()  # роли, у которых устройство есть, но open падает

    def __init__(self):
        cls = type(self)
        self.snapshot = {k: dict(v) if v else None for k, v in cls.devices.items()}
        self.extras_snapshot = {i: dict(v) for i, v in cls.extras.items()}
        self.terminated = False
        cls.live.append(self)

    def get_host_api_info_by_type(self, t):
        return {"index": 0, "defaultOutputDevice": 0, "defaultInputDevice": 1}

    def get_device_count(self):
        return max([1, *self.extras_snapshot]) + 1

    def get_device_info_by_index(self, i):
        if i >= 2:
            dev = self.extras_snapshot.get(i)
            if dev is None:
                raise OSError("устройства нет в снимке")
            return {"index": i, "hostApi": 0, "isLoopbackDevice": False, **dev}
        dev = self.snapshot["render" if i == 0 else "capture"]
        if dev is None:
            raise OSError("устройства нет в снимке")
        return {"index": i, "hostApi": 0, "isLoopbackDevice": True, **dev}

    def get_loopback_device_info_generator(self):
        for i in sorted(self.extras_snapshot):
            info = self.get_device_info_by_index(i)
            if info["isLoopbackDevice"]:
                yield info

    def open(self, **kwargs):
        index = kwargs["input_device_index"]
        if index >= 2:
            current = type(self).extras.get(index)
            if current is None or current["name"] != self.extras_snapshot[index]["name"]:
                raise OSError("устройство недоступно")
        else:
            role = "render" if index == 0 else "capture"
            current = type(self).devices[role]
            # устройство из устаревшего снимка не откроется, как в WASAPI
            if current is None or current["name"] != self.snapshot[role]["name"]:
                raise OSError("устройство недоступно")
            if role in type(self).fail_open:
                raise OSError("устройство занято")
        stream = _FakeAudioStream(
            callback=kwargs.get("stream_callback"),
            autostart=kwargs.get("start", True),
        )
        stream.device_index = index
        type(self).streams.append(stream)
        return stream

    def terminate(self):
        self.terminated = True
        type(self).live.remove(self)


class _FakeEndpoints:
    """ids() из текущего состояния _FakePyAudio.devices — как настоящий COM,
    который видит систему, а не снимок PortAudio."""

    broken = False

    def ids(self):
        if type(self).broken:
            return None
        return tuple(
            (dev or {}).get("name")
            for dev in (_FakePyAudio.devices["render"], _FakePyAudio.devices["capture"])
        )

    def close(self):
        pass


class _DummyWriter:
    instances: list = []

    def __init__(self, path, channels, rate):
        self.channels, self.rate = channels, rate
        self.closed = False
        self.data = b""
        _DummyWriter.instances.append(self)

    def write(self, data):
        self.data += data

    def close(self):
        self.closed = True


def _dev(name, rate=16000, ch=1):
    return {"name": name, "defaultSampleRate": rate, "maxInputChannels": ch}


_UNSET = object()


def _fake_audio(monkeypatch, render=_UNSET, capture=_UNSET):
    _FakePyAudio.devices = {
        "render": _dev("Колонки") if render is _UNSET else render,
        "capture": _dev("Микрофон") if capture is _UNSET else capture,
    }
    _FakePyAudio.extras = {}
    _FakePyAudio.live = []
    _FakePyAudio.streams = []
    _FakePyAudio.fail_open = set()
    _FakeEndpoints.broken = False
    _DummyWriter.instances = []
    monkeypatch.setattr(
        recorder,
        "pyaudio",
        SimpleNamespace(
            PyAudio=_FakePyAudio, paWASAPI=13, paInt16=8, paContinue=0, paAbort=2
        ),
    )
    monkeypatch.setattr(recorder, "OpusWriter", _DummyWriter)
    monkeypatch.setattr(recorder, "_DefaultEndpoints", _FakeEndpoints)
    monkeypatch.setattr(recorder, "RESTART_MIN_S", 0.0)
    monkeypatch.setattr(recorder, "RETRY_S", 0.0)


def _session(monkeypatch, tmp_path, mic_device=None, output_device=None,
             extras=None, bus=None, **kw):
    _fake_audio(monkeypatch, **kw)
    _FakePyAudio.extras = dict(extras or {})
    s = recorder._Session(tmp_path, bus, mic_device=mic_device,
                          output_device=output_device)
    s.start()
    return s


# --- _Track: тишина в паузу ---


def _bare_track(tmp_path):
    t = recorder._Track("mic.opus", lambda p: None, 1, tmp_path, log=lambda m: None)
    t.writer = _DummyWriter("x", 1, 16000)
    t.rate, t.channels = 16000, 1
    return t


def test_pad_silence_fills_wall_clock_gap(tmp_path):
    t = _bare_track(tmp_path)
    t.bytes_written = 2 * 16000 * 2  # в ffmpeg ушло 2 с звука
    t.started = time.monotonic() - 5.0  # а по стенным часам прошло 5 с
    t._pad_silence()
    assert set(t.writer.data) == {0}
    padded_s = len(t.writer.data) / (2 * 16000)
    assert 2.8 <= padded_s <= 3.3  # ~3 с тишины
    assert t.bytes_written == 2 * 16000 * 2 + len(t.writer.data)


def test_pad_silence_ignores_capture_latency(tmp_path):
    t = _bare_track(tmp_path)
    t.bytes_written = 0
    t.started = time.monotonic() - 0.01
    t._pad_silence()
    assert t.writer.data == b""


def test_pad_silence_survives_negative_gap(tmp_path):
    t = _bare_track(tmp_path)
    t.bytes_written = 16000 * 2 * 10  # «записано» больше, чем прошло времени
    t.started = time.monotonic() - 1.0
    t._pad_silence()
    assert t.writer.data == b""


def test_tick_pad_fills_stalled_track(tmp_path):
    t = _bare_track(tmp_path)
    t.started = time.monotonic() - 3.0
    t.tick_pad()
    assert len(t.writer.data) >= 2 * int(2.8 * 16000)
    assert t._stalled is True


def test_tick_pad_leaves_healthy_track_alone(tmp_path):
    t = _bare_track(tmp_path)
    t.started = time.monotonic() - 0.5  # дефицит меньше TICK_PAD_S
    t.tick_pad()
    assert t.writer.data == b""
    assert t._stalled is False


def test_close_pads_tail_and_finalizes_writer(tmp_path):
    t = _bare_track(tmp_path)
    t.started = time.monotonic() - 3.0
    t.close()
    assert len(t.writer.data) >= 2 * int(2.8 * 16000)  # хвост залит тишиной
    assert t.writer.closed


def test_close_pads_only_up_to_the_stop_click(tmp_path):
    """Поток записи добрался до закрытия позже «Стоп» (нагруженная машина) —
    хвост тишины всё равно до момента нажатия, а не до момента закрытия."""
    t = _bare_track(tmp_path)
    t.started = time.monotonic() - 3.0
    t.close(until=t.started + 1.0)
    padded_s = len(t.writer.data) / (2 * 16000)
    assert 0.95 <= padded_s <= 1.05
    assert t.writer.closed


def test_stop_event_remembers_the_click():
    stop = recorder.StopEvent()
    assert stop.at is None and not stop.is_set()
    before = time.monotonic()
    stop.set()
    first = stop.at
    assert first is not None and before <= first <= time.monotonic()
    stop.set()  # повторное «Стоп» момент не сдвигает
    assert stop.at == first and stop.is_set()


def test_close_finalizes_writer_even_if_padding_fails(tmp_path):
    t = _bare_track(tmp_path)
    t.rate = None  # ломаем арифметику паддинга
    with pytest.raises(TypeError):
        t.close()
    assert t.writer.closed  # ffmpeg всё равно финализирован


# --- _Session: восстановление после смерти стрима и смены устройства ---


def test_session_restarts_dead_stream(tmp_path, monkeypatch):
    s = _session(monkeypatch, tmp_path)
    sys_stream, mic_stream = _FakePyAudio.streams
    mic_stream.active = False  # микрофонный стрим умер
    s.tick()
    mic = s.tracks[1]
    assert mic.stream is not None and mic.stream is not mic_stream
    assert mic.stream.is_active()
    assert len(_FakePyAudio.live) == 1  # старый инстанс терминирован


def test_session_migrates_on_default_device_change(tmp_path, monkeypatch):
    s = _session(monkeypatch, tmp_path)
    old_streams = list(_FakePyAudio.streams)
    _FakePyAudio.devices["capture"] = _dev("Наушники")
    s.tick()
    assert s.tracks[1].device_name == "Наушники"
    assert all(st.closed or not st.is_active() for st in old_streams)
    assert len(_FakePyAudio.live) == 1
    # повторный такт без изменений — стримы не трогаются
    count = len(_FakePyAudio.streams)
    s.tick()
    assert len(_FakePyAudio.streams) == count


def test_session_waits_for_absent_device_then_recovers(tmp_path, monkeypatch):
    s = _session(monkeypatch, tmp_path)
    mic = s.tracks[1]
    mic.started = time.monotonic() - 3.0  # для проверки паддинга ниже
    _FakePyAudio.devices["capture"] = None  # устройство пропало
    _FakePyAudio.streams[1].active = False
    s.tick()
    assert mic.stream is None  # ждём, не падаем
    opened = len(_FakePyAudio.streams)
    s.tick()  # устройства всё нет — здоровая дорожка не перезапускается
    assert len(_FakePyAudio.streams) == opened
    _FakePyAudio.devices["capture"] = _dev("Наушники")
    s.tick()
    assert mic.stream is not None and mic.device_name == "Наушники"
    assert len(mic.writer.data) >= 2 * int(2.8 * 16000)  # пауза залита тишиной
    assert set(mic.writer.data) == {0}


def test_windows_stream_without_callbacks_is_not_reopened(tmp_path, monkeypatch):
    """Вне macOS живой поток без вызовов — не смерть (loopback без звука в
    системе молчит штатно): только долив тишиной, без переоткрытия."""
    s = _session(monkeypatch, tmp_path)
    for t in s.tracks:
        t.last_callback = time.monotonic() - 30
    count = len(_FakePyAudio.streams)
    s.tick()
    assert len(_FakePyAudio.streams) == count


def test_session_recovers_by_death_when_com_broken(tmp_path, monkeypatch):
    s = _session(monkeypatch, tmp_path)
    _FakeEndpoints.broken = True
    _FakePyAudio.streams[1].active = False
    s.tick()
    assert s.tracks[1].stream is not None and s.tracks[1].stream.is_active()


def test_session_converts_migrated_device_format(tmp_path, monkeypatch):
    s = _session(monkeypatch, tmp_path)  # канонический формат mic: 16000/1ch
    _FakePyAudio.devices["capture"] = _dev("Наушники", rate=32000, ch=2)
    s.tick()
    mic = s.tracks[1]
    written = len(mic.writer.data)
    # 0.1 с стерео 32 кГц → должно стать ~0.1 с моно 16 кГц
    mic.stream.pump(b"\x01\x00\x01\x00" * 3200)
    got = len(mic.writer.data) - written
    assert abs(got // 2 - 1600) <= 16
    assert mic.bytes_written >= got


def test_session_keeps_single_writer_across_restarts(tmp_path, monkeypatch):
    s = _session(monkeypatch, tmp_path)
    for name in ("Наушники", "Колонки-2"):
        _FakePyAudio.devices["capture"] = _dev(name)
        s.tick()
    assert len(_DummyWriter.instances) == 2  # по одному ffmpeg на дорожку


def test_session_survives_failing_stream_close_and_terminate(tmp_path, monkeypatch):
    s = _session(monkeypatch, tmp_path)

    def boom():
        raise OSError("устройство пропало")

    for st in _FakePyAudio.streams:
        st.stop_stream = boom
        st.close = boom
        st.active = False
    broken_p = s.p
    broken_p._streams = {object()}
    orig_terminate = _FakePyAudio.terminate

    def bad_terminate(self):
        if self is broken_p and self._streams:
            raise OSError("stream close failed")
        orig_terminate(self)

    monkeypatch.setattr(_FakePyAudio, "terminate", bad_terminate)
    s.tick()  # не падает, реестр стримов вычищается, дорожки переоткрыты
    assert broken_p not in _FakePyAudio.live
    assert all(t.stream is not None for t in s.tracks)


def test_session_backs_off_when_reopen_keeps_failing(tmp_path, monkeypatch):
    # Устройство есть, но open устойчиво падает (занято exclusive-режимом):
    # ретраи не должны рвать здоровую дорожку каждые 5 с — backoff растёт.
    s = _session(monkeypatch, tmp_path)  # _fake_audio внутри ставит RETRY_S=0.0
    monkeypatch.setattr(recorder, "RETRY_S", 0.2)
    s.retry_wait = 0.2
    _FakePyAudio.fail_open = {"capture"}
    _FakePyAudio.streams[1].active = False  # микрофонный стрим умер
    s.tick()  # рестарт: mic не открылся, backoff удвоился
    assert s.tracks[1].stream is None
    assert s.retry_wait == pytest.approx(0.4)
    sys_streams = len(_FakePyAudio.streams)
    s.tick()  # рано для ретрая — здоровую дорожку не трогаем
    assert len(_FakePyAudio.streams) == sys_streams
    s.last_restart -= 1.0  # «прошло время»
    s.tick()  # ретрай по backoff'у: снова неудача, ждём ещё дольше
    assert s.retry_wait == pytest.approx(0.8)
    _FakePyAudio.fail_open = set()
    s.last_restart -= 1.0
    s.tick()  # устройство освободилось — открылись, backoff сброшен
    assert s.tracks[1].stream is not None
    assert s.retry_wait == pytest.approx(0.2)


def test_callback_exception_aborts_stream(tmp_path, monkeypatch):
    s = _session(monkeypatch, tmp_path)
    mic = s.tracks[1]
    mic.writer.write = None  # сломать writer: callback должен вернуть paAbort
    result = mic.stream.pump(b"\x00\x00" * 100)
    assert result == (None, 2)  # paAbort из фейкового pyaudio


# --- record(): запуск, остановка, восстановление ---


def test_record_writes_log_file_next_to_tracks(tmp_path, monkeypatch):
    _fake_audio(monkeypatch)
    ev = threading.Event()
    ev.set()
    out_dir = record(str(tmp_path), stop_event=ev)
    log = (out_dir / "record.log").read_text(encoding="utf-8")
    assert "sys.opus" in log and "mic.opus" in log  # устройства обеих дорожек
    assert "Колонки" in log and "Микрофон" in log
    assert "запись остановлена штатно" in log  # маркер штатного завершения


def test_watchdog_events_land_in_log_file(tmp_path, monkeypatch):
    s = _session(monkeypatch, tmp_path)
    _FakePyAudio.devices["capture"] = _dev("Наушники")
    s.tick()  # миграция на новое дефолтное устройство
    s.close()
    log = (tmp_path / "record.log").read_text(encoding="utf-8")
    assert "сменилось дефолтное аудио-устройство" in log
    assert "запись возобновлена: Наушники" in log


def test_log_survives_unwritable_file(tmp_path, monkeypatch):
    log = recorder._RecordLog(tmp_path / "нет_такой_папки")
    log("строка в никуда")  # файл не открылся — не падаем, только stdout
    log.close()


def test_record_stops_on_event_and_cleans_lock(tmp_path, monkeypatch):
    _fake_audio(monkeypatch)
    ev = threading.Event()
    ev.set()  # взведённое событие: цикл выходит на первом же такте
    out_dir = record(str(tmp_path), stop_event=ev)
    assert out_dir.exists()
    assert not (tmp_path / LOCK_NAME).exists()  # lock снят в finally
    assert _DummyWriter.instances and all(w.closed for w in _DummyWriter.instances)
    assert not _FakePyAudio.live  # PyAudio терминирован


def test_record_refuses_second_start(tmp_path, monkeypatch):
    _fake_audio(monkeypatch)
    (tmp_path / LOCK_NAME).write_text(
        json.dumps({"pid": os.getpid(), "folder": "x"}), encoding="utf-8"
    )
    with pytest.raises(SystemExit, match="уже идёт"):
        record(str(tmp_path), stop_event=threading.Event())


def test_record_cleans_up_when_second_track_fails(tmp_path, monkeypatch):
    _fake_audio(monkeypatch, capture=None)  # микрофона нет — start() падает
    with pytest.raises(OSError):
        record(str(tmp_path), stop_event=threading.Event())
    assert not (tmp_path / LOCK_NAME).exists()
    assert _DummyWriter.instances[0].closed  # ffmpeg первой дорожки закрыт
    assert not _FakePyAudio.live


def _wait(cond, timeout=5.0):
    deadline = time.monotonic() + timeout
    while not cond():
        assert time.monotonic() < deadline, "не дождались условия"
        time.sleep(0.05)


def test_record_reopens_dead_stream(tmp_path, monkeypatch):
    _fake_audio(monkeypatch)
    ev = threading.Event()
    th = threading.Thread(
        target=record, args=(str(tmp_path),), kwargs={"stop_event": ev}
    )
    th.start()
    try:
        _wait(lambda: len(_FakePyAudio.streams) >= 2)  # обе дорожки открылись
        _FakePyAudio.streams[1].active = False  # микрофонный стрим «умер»
        _wait(lambda: len(_FakePyAudio.streams) >= 3)  # вотчдог переоткрыл
    finally:
        ev.set()
        th.join(timeout=10)
    assert not th.is_alive()
    assert len(_DummyWriter.instances) == 2  # writer не пересоздавался
    assert not _FakePyAudio.live


@windows_only
def test_opus_writer_spawns_ffmpeg_without_console_window(monkeypatch):
    # meet-tray — GUI-процесс без консоли: без CREATE_NO_WINDOW каждый
    # ffmpeg-подпроцесс открывал собственное окно терминала (приёмка 02.07)
    captured = {}

    class _FakeProc:
        stdin = None

    def fake_popen(cmd, **kwargs):
        captured.update(kwargs)
        return _FakeProc()

    monkeypatch.setattr(recorder.subprocess, "Popen", fake_popen)
    recorder.OpusWriter(Path("x.opus"), channels=1, rate=16000)
    assert captured["creationflags"] & recorder.subprocess.CREATE_NO_WINDOW


# --- уровни дорожек и события для UI ---


def test_peak_scales_int16_to_unit():
    loud = struct.pack("<4h", 32767, -32768, 0, 0)
    assert recorder._peak(loud, stride=1) == pytest.approx(1.0, abs=0.001)


def test_peak_of_silence_is_zero():
    assert recorder._peak(b"\x00\x00" * 512) == 0.0


def test_peak_survives_odd_buffer():
    # битый буфер не должен ронять аудио-callback
    assert recorder._peak(b"\x00\x01\x00") >= 0.0


def test_peak_reads_sparsely():
    # шаг выборки пропускает сэмплы между отсчётами — это осознанный компромисс:
    # метру нужен масштаб, а callback'у дешевизна
    data = struct.pack("<4h", 0, 32767, 0, 0)
    assert recorder._peak(data, stride=4) == 0.0


def test_callback_updates_track_level(tmp_path, monkeypatch):
    s = _session(monkeypatch, tmp_path)
    mic = s.tracks[1]
    assert mic.level == 0.0
    mic.stream.pump(struct.pack("<2h", 16000, -16000))
    assert mic.level > 0.4


def test_take_level_returns_peak_and_resets(tmp_path):
    t = _bare_track(tmp_path)
    t.level = 0.7
    assert t.take_level() == 0.7
    assert t.take_level() == 0.0  # пик за интервал, а не накопленный максимум


def test_session_levels_snapshot_both_tracks(tmp_path, monkeypatch):
    s = _session(monkeypatch, tmp_path)
    s.tracks[0].level = 0.3
    assert s.levels() == {"sys.opus": 0.3, "mic.opus": 0.0}


def test_log_lines_mirror_to_bus(tmp_path):
    bus = recorder.events.EventBus()
    seen = []
    bus.subscribe(seen.append)
    log = recorder._RecordLog(tmp_path, bus)
    log("строка журнала")
    log.close()
    assert [e.data["text"] for e in seen] == ["строка журнала"]


def test_record_emits_started_and_stopped(tmp_path, monkeypatch):
    _fake_audio(monkeypatch)
    bus = recorder.events.EventBus()
    seen = []
    bus.subscribe(seen.append)
    ev = threading.Event()
    ev.set()
    out_dir = record(str(tmp_path), stop_event=ev, bus=bus)
    kinds = [e.kind for e in seen]
    assert kinds.index("record.started") < kinds.index("record.stopped")
    started = next(e for e in seen if e.kind == "record.started")
    assert started.data["folder"] == str(out_dir)
    assert {t["track"] for t in started.data["tracks"]} == {"sys.opus", "mic.opus"}
    stopped = next(e for e in seen if e.kind == "record.stopped")
    # длительность не должна быть монотонным временем машины (дорожки только что
    # открылись, у неоткрытых started == 0.0)
    assert 0.0 <= stopped.data["duration_s"] < 60.0


def test_record_writes_events_jsonl_next_to_tracks(tmp_path, monkeypatch):
    _fake_audio(monkeypatch)
    ev = threading.Event()
    ev.set()
    out_dir = record(str(tmp_path), stop_event=ev)
    lines = (out_dir / "events.jsonl").read_text(encoding="utf-8").splitlines()
    kinds = [json.loads(x)["kind"] for x in lines]
    assert "record.started" in kinds and "record.stopped" in kinds
    assert "record.level" not in kinds  # уровни в историю не пишем


def test_device_migration_emits_event(tmp_path, monkeypatch):
    bus = recorder.events.EventBus()
    seen = []
    bus.subscribe(seen.append)
    _fake_audio(monkeypatch)
    s = recorder._Session(tmp_path, bus)
    s.start()
    _FakePyAudio.devices["capture"] = _dev("Наушники")
    s.tick()
    s.close()
    device = [e for e in seen if e.kind == "record.device"]
    assert any(e.data.get("reason") for e in device)  # причина перезапуска
    assert any(e.data.get("device") == "Наушники" for e in device)  # и возобновление


def test_silence_padding_emits_event_once(tmp_path):
    bus = recorder.events.EventBus()
    seen = []
    bus.subscribe(seen.append)
    t = recorder._Track("mic.opus", lambda p: None, 1, tmp_path,
                        log=lambda m: None, bus=bus)
    t.writer = _DummyWriter("x", 1, 16000)
    t.rate, t.channels = 16000, 1
    t.started = time.monotonic() - 5.0
    t.tick_pad()
    t.tick_pad()  # повторный такт того же простоя не должен спамить событиями
    silence = [e for e in seen if e.kind == "record.silence"]
    assert len(silence) == 1 and silence[0].data["gap_s"] >= 4.0


# --- микрофон без разрешения: ровные нули ---


def _pump_seconds(stream, seconds: float, sample=lambda i: 0, rate: int = 16000, buf: int = 1024):
    """Отдать дорожке `seconds` звука буферами по `buf` кадров; `sample(i)` — отсчёт i."""
    total = int(round(seconds * rate))
    for start in range(0, total, buf):
        k = min(buf, total - start)
        stream.pump(struct.pack(f"<{k}h", *(sample(start + i) for i in range(k))))


def _mic_silent(seen):
    return [e for e in seen if e.kind == events.RECORD_MIC_SILENT]


def _bus():
    bus = events.EventBus()
    seen = []
    bus.subscribe(seen.append)
    return bus, seen


def test_mic_of_exact_zeros_is_reported_once_per_stretch(tmp_path, monkeypatch):
    """Нет разрешения на микрофон (macOS) — поток живой, но отдаёт ровные нули:
    дольше 3 с — событие и строка журнала, один раз на отрезок."""
    bus, seen = _bus()
    s = _session(monkeypatch, tmp_path, bus=bus)
    mic = s.tracks[1].stream
    _pump_seconds(mic, 2.5)
    s.tick()
    assert _mic_silent(seen) == []  # 2,5 с — ещё не повод
    _pump_seconds(mic, 1.0)  # 3,5 с ровных нулей
    s.tick()
    s.tick()
    _pump_seconds(mic, 2.0)
    s.tick()  # отрезок тот же — второго события нет
    silent = _mic_silent(seen)
    assert len(silent) == 1
    assert silent[0].data["track"] == "mic.opus" and silent[0].data["state"] == "silent"
    assert silent[0].data["silent_s"] >= 3.0
    logs = [e.data["text"] for e in seen if e.kind == events.LOG]
    assert any("mic.opus" in text and "нули" in text for text in logs)

    _pump_seconds(mic, 0.5, sample=lambda i: 300 if i % 2 else -300)  # микрофон ожил
    s.tick()
    assert [e.data["state"] for e in _mic_silent(seen)] == ["silent", "restored"]
    # Короткая пауза ровными нулями (шумодав / Voice Isolation на macOS) после
    # того, как звук уже приходил, не вызывает ложного срабатывания «нет разрешения».
    _pump_seconds(mic, 5.0)
    s.tick()
    assert [e.data["state"] for e in _mic_silent(seen)] == ["silent", "restored"]
    # Долгая тишина (> MIC_SILENT_AFTER_SOUND_S) всё равно сообщается (микрофон выключен).
    _pump_seconds(mic, recorder.MIC_SILENT_AFTER_SOUND_S)
    s.tick()
    assert [e.data["state"] for e in _mic_silent(seen)] == ["silent", "restored", "silent"]
    last_log = [e.data["text"] for e in seen if e.kind == events.LOG][-1]
    assert "нет разрешения" not in last_log and "выключен" in last_log


def test_quiet_but_live_mic_is_not_reported(tmp_path, monkeypatch):
    """Тихий живой микрофон: шум ±2 отсчёта — нулей подряд нет, события нет."""
    bus, seen = _bus()
    s = _session(monkeypatch, tmp_path, bus=bus)
    _pump_seconds(s.tracks[1].stream, 5.0, sample=lambda i: (i % 5) - 2)
    s.tick()
    assert _mic_silent(seen) == []


def test_silent_system_audio_is_not_reported(tmp_path, monkeypatch):
    """Ровные нули системного звука — обычная тишина собеседников, не сбой."""
    bus, seen = _bus()
    s = _session(monkeypatch, tmp_path, bus=bus)
    _pump_seconds(s.tracks[0].stream, 5.0)
    s.tick()
    assert _mic_silent(seen) == []


def test_snapshot_shows_the_silent_mic_while_recording(monkeypatch, tmp_path):
    from meet import tray, tray_control

    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path))
    control = tray_control.TrayControl(tray.TrayApp())
    control.tray.recording = True
    assert control.snapshot()["mic_silent"] is False
    control.bus.emit(events.RECORD_MIC_SILENT, track="mic.opus", state="silent", silent_s=3.5)
    assert control.snapshot()["mic_silent"] is True
    control.bus.emit(events.RECORD_MIC_SILENT, track="mic.opus", state="restored")
    assert control.snapshot()["mic_silent"] is False
    control.bus.emit(events.RECORD_MIC_SILENT, track="mic.opus", state="silent", silent_s=3.5)
    control.bus.emit(events.RECORD_STOPPED, folder="x", duration_s=1.0)
    assert control.snapshot()["mic_silent"] is False
    control.bus.emit(events.RECORD_MIC_SILENT, track="mic.opus", state="silent", silent_s=3.5)
    control.tray.recording = False  # не записывает — плашки нет
    assert control.snapshot()["mic_silent"] is False


# --- закреплённые устройства: микрофон и вывод по имени ---

_USB_MIC = {"name": "USB-микрофон", "defaultSampleRate": 48000, "maxInputChannels": 1}
_HEADSET_LB = {"name": "Наушники [Loopback]", "defaultSampleRate": 48000,
               "maxInputChannels": 2, "isLoopbackDevice": True}


def _fallbacks(bus_events):
    return [e for e in bus_events if e.kind == events.RECORD_DEVICE_FALLBACK]


def _bus():
    bus = events.EventBus()
    seen: list = []
    bus.subscribe(seen.append)
    return bus, seen


def test_pinned_mic_is_used_when_present(tmp_path, monkeypatch):
    bus, seen = _bus()
    s = _session(monkeypatch, tmp_path, mic_device="USB-микрофон",
                 extras={2: _USB_MIC}, bus=bus)
    assert s.tracks[1].device_name == "USB-микрофон"
    assert s.tracks[0].device_name == "Колонки"  # вывод — системный
    assert _fallbacks(seen) == []


def test_unset_device_follows_system_even_if_others_exist(tmp_path, monkeypatch):
    s = _session(monkeypatch, tmp_path, extras={2: _USB_MIC, 3: _HEADSET_LB})
    assert s.tracks[1].device_name == "Микрофон"
    assert s.tracks[0].device_name == "Колонки"


def test_absent_pinned_mic_falls_back_to_system_and_says_so_once(tmp_path, monkeypatch):
    bus, seen = _bus()
    s = _session(monkeypatch, tmp_path, mic_device="USB-микрофон", bus=bus)
    mic = s.tracks[1]
    assert mic.device_name == "Микрофон"
    texts = [e.data["text"] for e in seen if e.kind == events.LOG]
    assert "Выбранный микрофон USB-микрофон не найден — запись идёт с системного" in texts
    got = _fallbacks(seen)
    assert len(got) == 1
    assert got[0].data["role"] == "mic" and got[0].data["wanted"] == "USB-микрофон"
    # перезапуск дорожек (стрим умер) — снова с системного, но без повтора
    _FakePyAudio.streams[1].active = False
    s.tick()
    assert mic.stream is not None and mic.device_name == "Микрофон"
    assert len(_fallbacks(seen)) == 1
    log = (tmp_path / "record.log").read_text(encoding="utf-8")
    assert log.count("не найден — запись идёт с системного") == 1


def test_pinned_output_uses_its_loopback(tmp_path, monkeypatch):
    s = _session(monkeypatch, tmp_path, output_device="Наушники",
                 extras={3: _HEADSET_LB})
    assert s.tracks[0].device_name == "Наушники [Loopback]"


def test_absent_pinned_output_falls_back_with_its_own_text(tmp_path, monkeypatch):
    bus, seen = _bus()
    s = _session(monkeypatch, tmp_path, output_device="Наушники", bus=bus)
    assert s.tracks[0].device_name == "Колонки"
    texts = [e.data["text"] for e in seen if e.kind == events.LOG]
    assert ("Выбранное устройство вывода Наушники не найдено — запись идёт с системного"
            in texts)
    assert _fallbacks(seen)[0].data["role"] == "output"


def test_pinned_mic_ignores_default_change(tmp_path, monkeypatch):
    """Закреплённый микрофон не дёргается от смены системного: перезапуск
    рвал бы обе дорожки ради устройства, которое мы не используем."""
    s = _session(monkeypatch, tmp_path, mic_device="USB-микрофон",
                 extras={2: _USB_MIC})
    opened = len(_FakePyAudio.streams)
    _FakePyAudio.devices["capture"] = _dev("Наушники")
    s.tick()
    assert len(_FakePyAudio.streams) == opened
    assert s.tracks[1].device_name == "USB-микрофон"
    # а смена системного вывода по-прежнему переводит дорожку sys
    _FakePyAudio.devices["render"] = _dev("Колонки-2")
    s.tick()
    assert s.tracks[0].device_name == "Колонки-2"
    assert s.tracks[1].device_name == "USB-микрофон"  # закреплённый переоткрыт по имени


def test_pinned_mic_unplugged_mid_recording_falls_back(tmp_path, monkeypatch):
    bus, seen = _bus()
    s = _session(monkeypatch, tmp_path, mic_device="USB-микрофон",
                 extras={2: _USB_MIC}, bus=bus)
    mic = s.tracks[1]
    del _FakePyAudio.extras[2]  # выдернули
    mic.stream.active = False
    s.tick()
    assert mic.stream is not None and mic.device_name == "Микрофон"
    assert len(_fallbacks(seen)) == 1


def test_fallback_track_follows_system_default(tmp_path, monkeypatch):
    s = _session(monkeypatch, tmp_path, mic_device="USB-микрофон")
    _FakePyAudio.devices["capture"] = _dev("Наушники")
    s.tick()
    assert s.tracks[1].device_name == "Наушники"


def test_pinned_mic_returns_after_restart_when_plugged_back(tmp_path, monkeypatch):
    s = _session(monkeypatch, tmp_path, mic_device="USB-микрофон")
    assert s.tracks[1].device_name == "Микрофон"
    _FakePyAudio.extras[2] = dict(_USB_MIC)  # подключили — Windows сменила дефолт
    _FakePyAudio.devices["capture"] = _dev("USB-микрофон")
    s.tick()
    assert s.tracks[1].device_name == "USB-микрофон"
    assert _FakePyAudio.streams[-1].device_index == 2  # по имени, а не дефолтом


def test_record_passes_pinned_devices_to_session(tmp_path, monkeypatch):
    _fake_audio(monkeypatch)
    _FakePyAudio.extras = {2: dict(_USB_MIC)}
    bus, seen = _bus()
    ev = threading.Event()
    ev.set()
    record(str(tmp_path), stop_event=ev, bus=bus, mic_device="USB-микрофон")
    started = next(e for e in seen if e.kind == events.RECORD_STARTED)
    devices = {t["track"]: t["device"] for t in started.data["tracks"]}
    assert devices["mic.opus"] == "USB-микрофон"


def test_resolve_device_reports_fallback(monkeypatch):
    _fake_audio(monkeypatch)
    _FakePyAudio.extras = {2: dict(_USB_MIC), 3: dict(_HEADSET_LB)}
    p = _FakePyAudio()
    dev, fell_back = recorder.resolve_device(p, "mic", "USB-микрофон")
    assert dev["name"] == "USB-микрофон" and fell_back is False
    dev, fell_back = recorder.resolve_device(p, "mic", "Другой")
    assert dev["name"] == "Микрофон" and fell_back is True
    dev, fell_back = recorder.resolve_device(p, "mic", None)
    assert dev["name"] == "Микрофон" and fell_back is False
    dev, fell_back = recorder.resolve_device(p, "output", "Наушники")
    assert dev["name"] == "Наушники [Loopback]" and fell_back is False
    p.terminate()


def test_wasapi_lists_inputs_and_outputs_with_defaults(monkeypatch):
    """Для окна настроек: микрофоны без loopback'ов, выводы — устройства
    воспроизведения; системные помечены."""
    _fake_audio(monkeypatch)
    _FakePyAudio.extras = {
        2: dict(_USB_MIC),
        3: dict(_HEADSET_LB),
        4: {"name": "Наушники", "defaultSampleRate": 48000, "maxInputChannels": 0,
            "maxOutputChannels": 2},
    }
    p = _FakePyAudio()
    got = recorder.list_devices(p)
    p.terminate()
    assert {"name": "USB-микрофон", "default": False} in got["inputs"]
    assert all("Loopback" not in d["name"] for d in got["inputs"])
    assert {"name": "Наушники", "default": False} in got["outputs"]


def test_record_reads_pinned_devices_from_settings(tmp_path, monkeypatch):
    """Трей, CLI и TUI зовут record() без устройств — выбор берётся из
    настроек на старте каждой записи («применится со следующей записи»)."""
    from meet import settings

    monkeypatch.setenv("MEET_DATA_DIR", str(tmp_path / "data"))
    settings.patch({"recording": {"mic_device": {"name": "USB-микрофон"}}})
    _fake_audio(monkeypatch)
    _FakePyAudio.extras = {2: dict(_USB_MIC)}
    bus, seen = _bus()
    ev = threading.Event()
    ev.set()
    record(str(tmp_path / "rec"), stop_event=ev, bus=bus)
    started = next(e for e in seen if e.kind == events.RECORD_STARTED)
    devices = {t["track"]: t["device"] for t in started.data["tracks"]}
    assert devices == {"sys.opus": "Колонки", "mic.opus": "USB-микрофон"}


def test_pinned_output_matches_by_exact_name_only(tmp_path, monkeypatch):
    """«Наушники» — не «Наушники 2»: по вхождению ищем только системное."""
    other = {**_HEADSET_LB, "name": "Наушники 2 [Loopback]"}
    s = _session(monkeypatch, tmp_path, output_device="Наушники", extras={3: other})
    assert s.tracks[0].device_name == "Колонки"


def test_fallback_and_return_are_noted_each_time(tmp_path, monkeypatch):
    """Выбранное пропало — сказали; вернулось — сказали; пропало снова —
    сказали снова (а не «раз за запись»)."""
    bus, seen = _bus()
    s = _session(monkeypatch, tmp_path, mic_device="USB-микрофон", bus=bus)
    mic = s.tracks[1]
    assert len(_fallbacks(seen)) == 1
    _FakePyAudio.extras[2] = dict(_USB_MIC)  # подключили — Windows сменила дефолт
    _FakePyAudio.devices["capture"] = _dev("USB-микрофон")
    s.tick()
    assert mic.device_name == "USB-микрофон"
    back = [e for e in seen if e.kind == events.RECORD_DEVICE_PINNED]
    assert len(back) == 1 and back[0].data["role"] == "mic"
    texts = [e.data["text"] for e in seen if e.kind == events.LOG]
    assert "Выбранный микрофон USB-микрофон снова доступен — запись идёт с него" in texts
    del _FakePyAudio.extras[2]  # выдернули снова — Windows вернула дефолт
    _FakePyAudio.devices["capture"] = _dev("Микрофон")
    mic.stream.active = False
    s.tick()
    assert mic.device_name == "Микрофон"
    assert len(_fallbacks(seen)) == 2


@pytest.mark.parametrize("wanted, present", [
    ("Микрофон (2- PD100U)", "Микрофон (PD100U)"),
    ("Микрофон (PD100U)", "Микрофон (3- PD100U)"),
    ("Микрофон (2- PD100U)", "Микрофон (12- PD100U)"),
])
def test_pinned_name_ignores_windows_instance_number(monkeypatch, wanted, present):
    """Windows нумерует повторно подключённое устройство: «(2- PD100U)»."""
    _fake_audio(monkeypatch)
    _FakePyAudio.extras = {2: {**_USB_MIC, "name": present}}
    p = _FakePyAudio()
    dev, fell_back = recorder.resolve_device(p, "mic", wanted)
    p.terminate()
    assert dev["name"] == present and fell_back is False


def test_exact_name_wins_over_tolerant_match(monkeypatch):
    _fake_audio(monkeypatch)
    _FakePyAudio.extras = {2: {**_USB_MIC, "name": "Микрофон (2- PD100U)"},
                           3: {**_USB_MIC, "name": "Микрофон (PD100U)"}}
    p = _FakePyAudio()
    dev, _ = recorder.resolve_device(p, "mic", "Микрофон (PD100U)")
    assert dev["index"] == 3
    dev, _ = recorder.resolve_device(p, "mic", "Микрофон (2- PD100U)")
    assert dev["index"] == 2
    p.terminate()


def test_pinned_output_loopback_ignores_instance_number(monkeypatch):
    _fake_audio(monkeypatch)
    _FakePyAudio.extras = {3: {**_HEADSET_LB, "name": "Наушники (WF) [Loopback]"}}
    p = _FakePyAudio()
    dev, fell_back = recorder.resolve_device(p, "output", "Наушники (2- WF)")
    p.terminate()
    assert dev["name"] == "Наушники (WF) [Loopback]" and fell_back is False


# --- общий ноль времени у дорожек ---


def _slow_first_pick(session, delay_s):
    """Выбор устройства первой дорожки занимает `delay_s` с (опрос устройств,
    тёплый старт): вторая дорожка открывается заметно позже."""
    first = session.tracks[0]
    real = first.pick

    def slow(p):
        time.sleep(delay_s)
        return real(p)

    first.pick = slow


def test_both_tracks_count_time_from_one_session_start(tmp_path, monkeypatch):
    _fake_audio(monkeypatch)
    t0 = time.monotonic()
    monkeypatch.setattr(recorder, "_clock", lambda: t0)
    s = recorder._Session(tmp_path, None, mic_device=None, output_device=None)
    _slow_first_pick(s, 0.3)
    s.start()
    sys_track, mic = s.tracks
    assert sys_track.started == mic.started == t0


def test_late_mic_gets_silence_for_the_time_before_its_open(tmp_path, monkeypatch):
    _fake_audio(monkeypatch)
    s = recorder._Session(tmp_path, None, mic_device=None, output_device=None)
    _slow_first_pick(s, 0.4)
    s.start()
    sys_track, mic = s.tracks
    assert mic.started == sys_track.started
    mic._pad_silence()
    padded_s = len(_DummyWriter.instances[1].data) / (2 * 16000)
    assert 0.3 <= padded_s <= 0.6  # время выбора устройства — тишиной перед звуком


def test_reopen_keeps_the_shared_start(tmp_path, monkeypatch):
    s = _session(monkeypatch, tmp_path)
    before = [t.started for t in s.tracks]
    assert before[0] == before[1]
    _FakePyAudio.devices["capture"] = _dev("Наушники")
    s.tick()
    assert [t.started for t in s.tracks] == before


def test_failed_helper_branch_takes_the_shared_start(tmp_path, monkeypatch):
    from meet import audiotap

    monkeypatch.setattr(recorder, "_MAC", True)
    monkeypatch.setattr(recorder, "OpusWriter", _DummyWriter)
    t0 = time.monotonic() - 2.0
    monkeypatch.setattr(recorder, "_clock", lambda: t0 + 99.0)  # не должен понадобиться

    def refuse(p):
        raise audiotap.TapError("помощник отказал")

    track = recorder._Track("sys.opus", refuse, 0, tmp_path, log=lambda m: None)
    track.first_open(object(), t0)
    assert track.missing and track.started == t0
    assert track.bytes_written == 0
    track.tick_pad()  # долив идёт от того же нуля
    padded_s = len(_DummyWriter.instances[-1].data) / (2 * track.rate)
    assert 1.8 <= padded_s <= 2.5  # тишина за время до открытия


def test_duration_counts_from_the_shared_start(tmp_path, monkeypatch):
    seen = []
    bus = events.EventBus()
    bus.subscribe(seen.append)
    _fake_audio(monkeypatch)
    s = recorder._Session(tmp_path, bus, mic_device=None, output_device=None)
    _slow_first_pick(s, 0.3)
    s.start()
    t0 = s.tracks[0].started
    s.close(until=t0 + 10.0)
    stopped = next(e for e in seen if e.kind == events.RECORD_STOPPED)
    assert stopped.data["duration_s"] == 10.0


def test_new_recording_is_marked_aligned_in_meta(tmp_path, monkeypatch):
    """Запись с общим нолём сразу помечена в meta.json: оценивать её сдвиг нечего."""
    from meet import track_sync

    s = _session(monkeypatch, tmp_path)
    meta = json.loads((tmp_path / "meta.json").read_text(encoding="utf-8"))
    assert meta[track_sync.META_KEY] == track_sync.recorded_mark()
    s.close()


def test_failed_start_leaves_no_alignment_mark(tmp_path, monkeypatch):
    _fake_audio(monkeypatch, capture=None)  # микрофона нет — запись не началась
    s = recorder._Session(tmp_path, None, mic_device=None, output_device=None)
    with pytest.raises(OSError):
        s.start()
    assert not (tmp_path / "meta.json").exists()


# --- долив по времени захвата буфера и мелкими кусками ---


class _Clock:
    """Часы записи (`recorder.time.monotonic`), которые двигает тест."""

    def __init__(self, t: float = 100.0) -> None:
        self.t = t

    def __call__(self) -> float:
        return self.t


class _ChunkWriter(_DummyWriter):
    """Пишет и запоминает размер каждого куска."""

    def __init__(self, *a):
        super().__init__(*a)
        self.chunks = []

    def write(self, data):
        self.chunks.append(len(data))
        super().write(data)


def _clocked_track(tmp_path, monkeypatch, bus=None):
    clock = _Clock()
    monkeypatch.setattr(recorder, "time", SimpleNamespace(monotonic=clock, sleep=time.sleep))
    t = recorder._Track("sys.opus", lambda p: None, 0, tmp_path, log=lambda m: None, bus=bus)
    t.writer = _ChunkWriter("x", 1, 16000)
    t.rate, t.channels = 16000, 1
    t.started = clock.t
    cb = t._callback(lambda data: data, 0, 2)
    return t, clock, cb


def _sound(seconds: float) -> bytes:
    return b"\x01\x00" * int(round(seconds * 16000))


def _info(age: float, base: float = 5000.0) -> dict:
    """time_info PortAudio: часы потока свои (не monotonic), важна разница."""
    return {"input_buffer_adc_time": base, "current_time": base + age, "output_buffer_dac_time": 0.0}


def _silences(data: bytes, rate: int = 16000) -> list:
    """Отрезки тишины (начало, длина) в секундах."""
    runs, start = [], None
    samples = memoryview(data).cast("h")
    for i, v in enumerate(samples):
        if v == 0 and start is None:
            start = i
        elif v != 0 and start is not None:
            runs.append((start / rate, (i - start) / rate))
            start = None
    if start is not None:
        runs.append((start / rate, (len(samples) - start) / rate))
    return runs


def test_sound_after_long_silence_starts_at_its_capture_time(tmp_path, monkeypatch):
    """Loopback молчал 7,3 с (без callback'ов): такт вотчдога доливал тишину
    порциями, а недолитый остаток перед возобновившимся звуком — не больше 0,2 с."""
    t, clock, cb = _clocked_track(tmp_path, monkeypatch)
    start = clock.t
    for i in range(14):  # такты вотчдога каждые 0,5 с — до 7,0 с
        clock.t = start + (i + 1) * 0.5
        t.tick_pad()
    clock.t = start + 7.31  # callback пришёл через 10 мс после захвата
    cb(_sound(0.1), 1600, _info(0.01), 0)
    first = _silences(bytes(t.writer.data))[0]
    assert first[0] == 0.0
    assert 7.3 - 0.2 <= first[1] <= 7.3 + 0.001


def test_late_burst_with_early_capture_times_inserts_no_silence(tmp_path, monkeypatch):
    """Callback'и молчали 0,5 с, потом отдали накопленное пачкой: звук захвачен
    вовремя — тишины не вставлено, длина дорожки равна стенному времени."""
    t, clock, cb = _clocked_track(tmp_path, monkeypatch)
    start = clock.t
    for i in range(10):  # 1 с ровного звука
        clock.t = start + (i + 1) * 0.1
        cb(_sound(0.1), 1600, _info(0.1), 0)
    clock.t = start + 1.5
    t.tick_pad()
    for i in range(5):  # пачка: захвачено на 1,0 … 1,4 с, пришло на 1,5 с
        age = 1.5 - (1.0 + i * 0.1)
        cb(_sound(0.1), 1600, _info(age), 0)
    data = bytes(t.writer.data)
    assert _silences(data) == []
    assert len(data) / (2 * 16000) == pytest.approx(1.5, abs=0.001)


def test_drifting_clock_never_inserts_more_than_a_chunk(tmp_path, monkeypatch):
    """Устройство отдаёт звук медленнее стенных часов: дефицит растёт на 0,05 с за
    такт. Ни одна вставка тишины посреди звука не длиннее 0,2 с."""
    t, clock, cb = _clocked_track(tmp_path, monkeypatch)
    start = clock.t
    for i in range(40):
        clock.t = start + (i + 1) * 0.15  # 0,1 с звука за 0,15 с
        cb(_sound(0.1), 1600, _info(0.01), 0)
        t.tick_pad()
    runs = _silences(bytes(t.writer.data))
    assert runs, "дефицит должен доливаться"
    assert max(length for _, length in runs) <= recorder.CAPTURE_PAD_S + 1 / 16000
    written_s = t.bytes_written / (2 * 16000)
    assert clock.t - start - written_s <= recorder.CAPTURE_PAD_S


def test_small_deficit_is_not_padded(tmp_path, monkeypatch):
    t, clock, cb = _clocked_track(tmp_path, monkeypatch)
    clock.t += 0.15 + 0.01
    cb(_sound(0.1), 1600, _info(0.01), 0)
    assert _silences(bytes(t.writer.data)) == []


def test_capture_time_from_a_sounddevice_struct(tmp_path, monkeypatch):
    """sounddevice отдаёт time_info структурой с полями PortAudio."""
    t, clock, cb = _clocked_track(tmp_path, monkeypatch)
    clock.t += 0.8
    cb(_sound(0.1), 1600, SimpleNamespace(inputBufferAdcTime=7.0, currentTime=7.02), 0)
    first = _silences(bytes(t.writer.data))[0]
    assert first[1] == pytest.approx(0.78, abs=0.06)


@pytest.mark.parametrize("info", [
    None,
    {"input_buffer_adc_time": 0.0, "current_time": 5000.0},  # поле не заполнено
    {"input_buffer_adc_time": 5000.0, "current_time": 4000.0},  # «из будущего»
])
def test_without_a_sane_capture_time_the_callback_does_not_pad(tmp_path, monkeypatch, info):
    t, clock, cb = _clocked_track(tmp_path, monkeypatch)
    clock.t += 0.8
    cb(_sound(0.1), 1600, info, 0)
    assert _silences(bytes(t.writer.data)) == []


def test_tick_pad_writes_small_chunks(tmp_path, monkeypatch):
    t, clock, _ = _clocked_track(tmp_path, monkeypatch)
    clock.t += 3.0
    t.tick_pad()
    assert t.bytes_written == pytest.approx(3.0 * 2 * 16000, abs=2 * 16000 * 0.05)
    assert max(t.writer.chunks) <= int(recorder.PAD_CHUNK_S * 16000) * 2


def test_one_pause_is_one_silence_event(tmp_path, monkeypatch):
    """Пауза 3 с без callback'ов — одно событие record.silence; долив перед
    буфером после короткой паузы событий не шлёт."""
    bus = recorder.events.EventBus()
    seen = []
    bus.subscribe(seen.append)
    t, clock, cb = _clocked_track(tmp_path, monkeypatch, bus=bus)
    start = clock.t
    for i in range(6):
        clock.t = start + (i + 1) * 0.5
        t.tick_pad()
    clock.t += 0.01
    cb(_sound(0.1), 1600, _info(0.01), 0)
    clock.t += 0.6  # короткая пауза: долив перед буфером, не «нет данных»
    cb(_sound(0.1), 1600, _info(0.01), 0)
    silence = [e for e in seen if e.kind == "record.silence"]
    assert len(silence) == 1


# --- запрет сна и отметка о сне машины ---


class _FakeAwake:
    log: list = []

    def __init__(self, log=None):
        self.held = False

    def acquire(self):
        self.held = True
        _FakeAwake.log.append("acquire")
        return True

    def release(self):
        if self.held:
            _FakeAwake.log.append("release")
        self.held = False


def _fake_awake(monkeypatch):
    _FakeAwake.log = []
    monkeypatch.setattr(recorder.keepawake, "KeepAwake", _FakeAwake)


def test_record_keeps_system_awake_until_stop(tmp_path, monkeypatch):
    _fake_audio(monkeypatch)
    _fake_awake(monkeypatch)
    ev = threading.Event()
    ev.set()
    record(str(tmp_path), stop_event=ev)
    assert _FakeAwake.log == ["acquire", "release"]


def test_record_releases_keep_awake_when_start_fails(tmp_path, monkeypatch):
    _fake_audio(monkeypatch, capture=None)  # микрофона нет — start() падает
    _fake_awake(monkeypatch)
    with pytest.raises(OSError):
        record(str(tmp_path), stop_event=threading.Event())
    assert _FakeAwake.log == ["acquire", "release"]


def _wall_clock(monkeypatch, start: float):
    now = [start]
    monkeypatch.setattr(recorder, "_wall", lambda: now[0])
    return now


def test_long_gap_between_ticks_is_noted_as_sleep(tmp_path, monkeypatch):
    from datetime import datetime

    now = _wall_clock(monkeypatch, 1_800_000_000.0)
    s = _session(monkeypatch, tmp_path)
    s.tick()
    now[0] += 0.5
    s.tick()
    now[0] += 300.0  # машина спала 5 минут
    s.tick()
    now[0] += 0.5
    s.tick()
    s.close()
    meta = json.loads((tmp_path / "meta.json").read_text(encoding="utf-8"))
    (gap,) = meta["sleep_gaps"]
    start, end = (datetime.fromisoformat(x).timestamp() for x in gap)
    assert start == pytest.approx(1_800_000_000.5)
    assert end == pytest.approx(1_800_000_300.5)
    assert datetime.fromisoformat(gap[0]).tzinfo is not None  # с поясом: окно покажет местное время
    assert "спал" in (tmp_path / "record.log").read_text(encoding="utf-8")


def test_two_sleeps_are_two_marks_and_short_gaps_none(tmp_path, monkeypatch):
    now = _wall_clock(monkeypatch, 1_800_000_000.0)
    s = _session(monkeypatch, tmp_path)
    s.tick()
    now[0] += 30.0  # полминуты — не сон (нагруженная машина)
    s.tick()
    now[0] += 120.0
    s.tick()
    now[0] += 61.0
    s.tick()
    s.close()
    meta = json.loads((tmp_path / "meta.json").read_text(encoding="utf-8"))
    assert len(meta["sleep_gaps"]) == 2


def test_slow_tick_itself_is_not_sleep(tmp_path, monkeypatch):
    """Долгий перезапуск устройств внутри такта — не сон: считается время между тактами."""
    now = _wall_clock(monkeypatch, 1_800_000_000.0)
    s = _session(monkeypatch, tmp_path)
    s.tick()
    real_restart = s._restart

    def slow_restart(ids, reason):
        now[0] += 90.0
        real_restart(ids, reason)

    monkeypatch.setattr(s, "_restart", slow_restart)
    _FakePyAudio.devices["capture"] = _dev("Наушники")
    now[0] += 0.5
    s.tick()  # перезапуск занял 90 с
    now[0] += 0.5
    s.tick()
    s.close()
    meta = json.loads((tmp_path / "meta.json").read_text(encoding="utf-8"))
    assert "sleep_gaps" not in meta
