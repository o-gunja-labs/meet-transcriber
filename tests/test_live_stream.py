"""Живой поток GigaAM-v4: текст по ходу речи, строка — на паузе.

Поддельный поток вместо модели: каждые законченные 0,5 с звука отрезка дают
слово, какое — по громкости звука (так видно, звук какой дорожки попал в
какое состояние потока)."""

from types import SimpleNamespace

import numpy as np
import pytest

from meet import live as live_mod
from meet import live_asr
from meet.live import LiveEngine

SR = 16000
STEP = 0.25
BLOCK = 0.5
# Громкость звука (доли 1000 из int16) → слово, которое «услышит» поток.
WORDS = {1: "Добрый", 2: "день", 3: "ранний", 4: "раз", 5: "два", 6: "Спасибо за просмотр!"}


class FakeStream:
    """Состояние потока одной дорожки (протокол `live_asr._TrackStream`)."""

    def __init__(self, born: list, fail: int = 0):
        self.fed = np.zeros(0, dtype=np.float32)
        self.sent = 0  # сколько блоков уже отдано словами
        self.any = False  # в отрезке уже были слова: следующее — через пробел
        self.fail = fail
        self.pushes = 0  # сколько кусков звука ушло в поток
        born.append(self)

    def _words(self, final: bool) -> tuple[str, list]:
        blocks = len(self.fed) / (BLOCK * SR)
        upto = int(np.ceil(blocks)) if final else int(blocks)
        words = []
        for k in range(self.sent, upto):
            part = self.fed[int(k * BLOCK * SR):int((k + 1) * BLOCK * SR)]
            level = int(round(float(np.mean(np.abs(part))) * 32768 / 1000)) if len(part) else 0
            if level in WORDS:
                words.append(SimpleNamespace(text=WORDS[level], start=k * BLOCK + 0.05,
                                             end=k * BLOCK + 0.45))
        self.sent = max(self.sent, upto)
        text = ""
        for w in words:
            text += (" " if self.any else "") + w.text
            self.any = True
        return text, words

    def partial(self, audio):
        self.pushes += 1
        if self.fail:
            self.fail -= 1
            raise RuntimeError("поток сломался")
        self.fed = np.concatenate([self.fed, np.asarray(audio, dtype=np.float32)])
        return self._words(final=False)

    def flush(self):
        return self._words(final=True)

    def reset(self):
        self.fed = np.zeros(0, dtype=np.float32)
        self.sent = 0
        self.any = False


def _vad(audio, sr):
    return [(0.0, len(audio) / sr)] if np.any(audio) else []


class Clock:
    def __init__(self):
        self.now = 1000.0

    def __call__(self):
        return self.now


def _stream_asr(born=None, *, fail=0, fallback=None, log=None, vad=_vad):
    born = [] if born is None else born
    asr = live_asr.GigaamStream("v4_rnnt", "cpu", model=object(), vad=vad,
                                stream_factory=lambda: FakeStream(born, fail=fail),
                                fallback=fallback, log=(log.append if log is not None else lambda _l: None))
    asr.load()
    return asr


def _pcm(seconds: float, level: int) -> bytes:
    return (np.zeros(int(seconds * SR), dtype=np.int16) + level * 1000).tobytes()


def _engine(tmp_path, asr, **kw):
    clock = kw.pop("clock", Clock())
    partials, entries = [], []
    engine = LiveEngine(tmp_path, asr, clock=clock, speaker_name="Вы",
                        on_partial=lambda *a: partials.append(a),
                        on_entry=lambda line, entry: entries.append(entry), **kw)
    engine.register_track("sys.wav", rate=SR, channels=1, normalize=False)
    engine.register_track("mic.wav", rate=SR, channels=1, normalize=False)
    return engine, clock, partials, entries


def _say(engine, clock, track: str, pieces: list[tuple[float, int]]) -> None:
    """Звук дорожки по такту живого режима: кусками по 0,25 с, шаг за куском."""
    for seconds, level in pieces:
        for _ in range(int(round(seconds / STEP))):
            engine._tracks[track]["buffer"].push(_pcm(STEP, level))
            clock.now += STEP
            engine.step()


def test_words_show_as_partial_then_one_line_at_the_pause(tmp_path):
    engine, clock, partials, entries = _engine(tmp_path, _stream_asr())

    _say(engine, clock, "sys.wav", [(0.5, 1), (0.5, 2), (1.0, 0)])

    shown = [p for p in partials if p[2]]
    assert [p[2] for p in shown] == ["Добрый", "Добрый день"]
    assert all(p[0] == "sys" and p[1] == "Собеседник" for p in shown)
    assert len(entries) == 1
    line = entries[0]
    assert line["text"] == "Добрый день" and line["speaker"] == "Собеседник"
    assert line["t"] == 0.05 and line["end"] == 0.95
    # Строка встала — частичная строка дорожки убрана.
    assert partials[-1][0] == "sys" and partials[-1][2] == ""
    text = (tmp_path / "live_transcript.md").read_text(encoding="utf-8")
    assert text.strip() == "[00:00:00] Собеседник: Добрый день"


NOISE = 300  # шум микрофона (int16): не ноль, но и не речь


def _speech_vad(audio, sr):
    """VAD по кадрам 32 мс (как Silero): речь — кадр громче шума."""
    frame = 512
    loud = [k for k in range(0, len(audio), frame)
            if float(np.mean(np.abs(audio[k:k + frame]))) > 0.02]
    return [(loud[0] / sr, len(audio) / sr)] if loud else []


def _noise(seconds: float) -> bytes:
    return (np.zeros(int(seconds * SR), dtype=np.int16) + NOISE).tobytes()


def test_noise_without_speech_does_not_reach_the_stream(tmp_path):
    """Шум микрофона без речи модель потока не занимает: кусок без речи по
    VAD отрезок не открывает."""
    born: list = []
    engine, clock, partials, entries = _engine(tmp_path, _stream_asr(born, vad=_speech_vad))
    warm = len(born)  # прогрев при загрузке
    for _ in range(40):
        engine._tracks["mic.wav"]["buffer"].push(_noise(STEP))
        clock.now += STEP
        engine.step()
    assert sum(s.pushes for s in born[warm:]) == 0
    assert entries == [] and partials == []
    assert engine._tracks["mic.wav"].get("utt") is None


def test_speech_after_noise_opens_a_segment_with_the_preroll(tmp_path):
    """Речь после шума: отрезок начинается с кусочка звука перед ней, чтобы
    первый слог не обрезался."""
    born: list = []
    engine, clock, _partials, entries = _engine(tmp_path, _stream_asr(born, vad=_speech_vad))
    warm = len(born)
    for _ in range(8):  # 2 с шума
        engine._tracks["mic.wav"]["buffer"].push(_noise(STEP))
        clock.now += STEP
        engine.step()
    _say(engine, clock, "mic.wav", [(1.0, 1)])

    stream = born[warm]
    pre = int(live_mod.STREAM_PREROLL_S * SR)
    assert 0 < pre <= 2 * SR
    assert np.allclose(stream.fed[:pre], NOISE / 32768)  # первым в поток ушёл звук перед речью
    assert np.allclose(stream.fed[pre:pre + int(STEP * SR)], 1000 / 32768)
    utt = engine._tracks["mic.wav"]["utt"]
    assert utt["start"] == pytest.approx(2.0 - live_mod.STREAM_PREROLL_S)  # с начала кусочка
    _say(engine, clock, "mic.wav", [(1.0, 0)])
    assert len(entries) == 1 and entries[0]["t"] >= round(utt["start"], 2)


def test_partial_text_is_throttled_to_four_per_second(tmp_path):
    asr = _stream_asr()
    engine, clock, partials, _entries = _engine(tmp_path, asr)
    # Шаги без хода часов: новый текст копится, а не уходит каждым куском.
    for level in (1, 1, 2, 2):
        engine._tracks["sys.wav"]["buffer"].push(_pcm(STEP, level))
        engine.step()
    assert len([p for p in partials if p[2]]) == 1
    clock.now += STEP
    engine.step()
    assert [p[2] for p in partials if p[2]][-1] == "Добрый день"


def test_speech_without_a_pause_is_closed_after_fifteen_seconds(tmp_path):
    engine, clock, _partials, entries = _engine(tmp_path, _stream_asr())

    _say(engine, clock, "sys.wav", [(14.5, 1)])
    assert entries == []
    _say(engine, clock, "sys.wav", [(1.0, 1)])

    assert len(entries) == 1
    assert entries[0]["t"] == 0.05 and entries[0]["end"] <= live_asr.STREAM_MAX_S
    assert entries[0]["text"].split()[0] == "Добрый"


def test_stream_line_goes_through_the_window_path(tmp_path):
    """Чистка галлюцинаций, правила замены и голос — как у строки окна."""

    class Voices:
        def assign(self, track, audio, start, end):
            return SimpleNamespace(voice="v1", speaker="Анна", role=None)

        def drain(self):
            return {}

        def drain_notes(self):
            return []

    matcher = SimpleNamespace(enabled=True, live_voices=lambda speakers, log=None: Voices())
    fixes = live_asr.TextFixes([{"from": "день", "to": "вечер"}], [], latin=False)
    engine, clock, _partials, entries = _engine(tmp_path, _stream_asr(), text_fixes=fixes,
                                                voice_matcher=matcher)
    engine.register_track("sys.wav", rate=SR, channels=1, normalize=False, identify=True)

    _say(engine, clock, "sys.wav", [(0.5, 6), (1.0, 0)])  # «Спасибо за просмотр!» — галлюцинация
    assert entries == []
    _say(engine, clock, "sys.wav", [(0.5, 1), (0.5, 2), (1.0, 0)])

    assert len(entries) == 1
    assert entries[0]["text"] == "Добрый вечер"
    assert entries[0]["speaker"] == "Анна" and entries[0]["voice"] == "v1"


def test_two_tracks_keep_separate_stream_states(tmp_path):
    born: list = []
    engine, clock, partials, entries = _engine(tmp_path, _stream_asr(born))

    for _ in range(2):
        engine._tracks["sys.wav"]["buffer"].push(_pcm(STEP, 4))
        engine._tracks["mic.wav"]["buffer"].push(_pcm(STEP, 5))
        clock.now += STEP
        engine.step()
    _say(engine, clock, "sys.wav", [(1.0, 0)])
    _say(engine, clock, "mic.wav", [(1.0, 0)])

    by_speaker = {e["speaker"]: e["text"] for e in entries}
    assert by_speaker == {"Собеседник": "раз", "Вы": "два"}
    assert {p[0]: p[2] for p in partials if p[2]} == {"sys": "раз", "mic": "два"}
    assert len(born) >= 3  # прогрев и по состоянию на дорожку


def test_partial_text_is_not_a_line_of_the_journal(tmp_path):
    lines = []
    engine, clock, partials, entries = _engine(tmp_path, _stream_asr(), on_line=lines.append)

    _say(engine, clock, "sys.wav", [(0.5, 1), (0.5, 2)])

    assert [p[2] for p in partials if p[2]] == ["Добрый", "Добрый день"]
    assert lines == [] and entries == []
    assert not (tmp_path / "live_transcript.md").exists()


def test_flush_tail_closes_the_open_stream_segment(tmp_path):
    engine, clock, _partials, entries = _engine(tmp_path, _stream_asr())
    _say(engine, clock, "sys.wav", [(0.5, 1), (0.5, 2)])

    assert engine.flush_tail()

    assert [e["text"] for e in entries] == ["Добрый день"]


def test_three_stream_errors_switch_to_whisper(tmp_path):
    from test_live import FakeTranscriber

    from meet.asr import Segment

    whisper = FakeTranscriber([[Segment(0.0, 0.5, "привет")]])
    whisper.policy = None
    whisper.load = lambda: None
    log: list[str] = []
    asr = _stream_asr(fail=3, fallback=lambda: whisper, log=log)
    engine, clock, _partials, entries = _engine(tmp_path, asr)

    for _ in range(3):
        engine._tracks["sys.wav"]["buffer"].push(_pcm(STEP, 1))
        try:
            engine.step()
        except RuntimeError:
            pass
    assert asr.streaming is False and asr.active is whisper
    assert any("Whisper" in line for line in log)
    engine._tracks["sys.wav"]["buffer"].push(_pcm(1.0, 1))
    engine.process_window()
    assert [e["text"] for e in entries] == ["привет"]


class Reader:
    """Уже записанное начало дорожки для догонялки."""

    def __init__(self, pieces):
        self._audio = np.concatenate([np.frombuffer(_pcm(s, lv), dtype=np.int16) for s, lv in pieces]
                                     ).astype(np.float32) / 32768
        self.eof = False
        self.closed = False

    def read(self, seconds):
        n = int(seconds * SR)
        out, self._audio = self._audio[:n], self._audio[n:]
        if not len(self._audio):
            self.eof = True
        return out

    def close(self):
        self.closed = True


def test_catchup_has_its_own_stream_state_per_track(tmp_path):
    born: list = []
    engine, clock, partials, entries = _engine(tmp_path, _stream_asr(born))
    engine.start_catchup({"sys.wav": ("x", 0.0, 3.0)},
                         reader=lambda *a: Reader([(1.0, 3), (2.0, 0)]))

    # Живой звук и догонялка одной дорожки — по очереди.
    for _ in range(4):
        engine._tracks["sys.wav"]["buffer"].push(_pcm(STEP, 1))
        clock.now += STEP
        engine.step()
        engine.catchup_step(budget_s=0.0)
    while engine.catchup_step(budget_s=0.0):
        pass
    _say(engine, clock, "sys.wav", [(1.0, 0)])

    live = [e["text"] for e in entries if not e.get("catchup")]
    caught = [e["text"] for e in entries if e.get("catchup")]
    assert caught == ["ранний ранний"]
    assert live == ["Добрый Добрый"]
    # Частичная строка — только у живого звука.
    assert all("ранний" not in p[2] for p in partials)


def test_windowed_engine_sends_no_partial_text(tmp_path):
    from test_live import FakeTranscriber

    from meet.asr import Segment

    fake = FakeTranscriber([[Segment(0.0, 0.5, "привет")]])
    engine, clock, partials, entries = _engine(tmp_path, fake)
    _say(engine, clock, "sys.wav", [(1.0, 1)])
    engine.process_window()
    assert partials == []
    assert [e["text"] for e in entries] == ["привет"]


def test_near_silent_hum_does_not_open_stream(tmp_path):
    """Тихий фон ниже STREAM_MIN_RMS (~−48 dBFS) не доходит даже до VAD:
    на нём Silero VAD может дать ложное срабатывание, а flush() GigaAM-v4 —
    выдумать «Да.»."""
    vad_calls = 0

    def always_yes(audio, sr):
        nonlocal vad_calls
        vad_calls += 1
        return [(0.0, len(audio) / sr)]

    born: list = []
    asr = _stream_asr(born, vad=always_yes)
    vad_calls = 0  # без прогрева
    warm = len(born)
    quiet = np.full(int(0.5 * SR), 0.001, dtype=np.float32)
    assert asr.has_speech(quiet) is False
    assert vad_calls == 0

    engine, clock, partials, entries = _engine(tmp_path, asr)
    hum = np.full(int(STEP * SR), 30, dtype=np.int16).tobytes()  # ~0.0009 < STREAM_MIN_RMS
    for _ in range(12):
        engine._tracks["mic.wav"]["buffer"].push(hum)
        clock.now += STEP
        engine.step()
    assert sum(s.pushes for s in born[warm:]) == 0
    assert entries == [] and partials == []


def test_stream_vad_filters_short_clicks(monkeypatch):
    """По умолчанию поток передаёт в Silero VAD ненулевую минимальную
    длительность речи (режет щелчки и одиночные кадры вдоха)."""
    import sys
    import types

    from meet import gigaam_asr

    seen = []

    class FakeVadOptions:
        def __init__(self, **kw):
            self.kw = kw

    def fake_regions(audio, sr, options=None):
        seen.append(options)
        return [(0.0, len(audio) / sr)]

    monkeypatch.setitem(sys.modules, "faster_whisper", types.ModuleType("faster_whisper"))
    monkeypatch.setitem(sys.modules, "faster_whisper.vad", types.SimpleNamespace(VadOptions=FakeVadOptions))
    monkeypatch.setattr(gigaam_asr, "speech_regions", fake_regions)
    asr = live_asr.GigaamStream("v4_rnnt", "cpu", model=object(),
                                stream_factory=lambda: FakeStream([]), log=lambda _l: None)
    loud = np.full(int(0.5 * SR), 0.05, dtype=np.float32)
    assert asr.has_speech(loud) is True
    assert len(seen) == 1 and seen[0].kw == {
        "min_speech_duration_ms": live_asr.STREAM_VAD_MIN_SPEECH_MS,
        "speech_pad_ms": live_asr.STREAM_VAD_PAD_MS,
        "min_silence_duration_ms": live_asr.STREAM_VAD_MIN_SILENCE_MS,
    }


def test_steady_background_noise_after_speech_closes_by_tail_vad(tmp_path):
    """На ровном фоне микрофона (Bluetooth HFP и т. п.) относительный порог
    энергии (`0.15 * median`) паузу не видит: отрезок должен закрываться по
    отсутствию речи в хвосте STREAM_SILENCE_S, а не висеть до STREAM_MAX_S."""
    born: list = []
    engine, clock, _partials, entries = _engine(tmp_path, _stream_asr(born, vad=_speech_vad))
    # 0.5 с речи, затем 2.0 с ровного фона NOISE (не ноль — относительный порог
    # на медиане фона его не считает паузой, но _speech_vad видит, что речи нет).
    _say(engine, clock, "mic.wav", [(0.5, 1)])
    for _ in range(8):  # 2.0 с фона
        engine._tracks["mic.wav"]["buffer"].push(_noise(STEP))
        clock.now += STEP
        engine.step()
    assert len(entries) == 1
    assert entries[0]["text"] == "Добрый"
    assert engine._tracks["mic.wav"].get("utt") is None
