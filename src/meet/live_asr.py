"""Распознавание живого режима: GigaAM короткими окнами или Whisper.

Живой режим распознаёт речь окнами по ходу встречи (`meet.live.LiveEngine`).
От окна зависит, как скоро реплика появится в ленте и дойдёт до подсказок:

* **GigaAM** (русский) — окна ~5 с: окно уходит по первой паузе между
  словами после 5,5 с (не позже 7 с — тогда в самой тихой точке между 4 и
  7 с, `gigaam_asr.find_pause`/`quiet_cut`); окно распознаётся за доли
  секунды и на CPU (замер M10: ~0,47 с на окно ~5 с, 8 потоков).
  Распознавание отстало — окна до 20 с (меньше вызовов). Публичный API
  GigaAM: окно пишется во временный wav и уходит в
  `model.transcribe(path, word_timestamps=True)`; свой wav GigaAM читает в
  процессе, без запуска ffmpeg на каждое окно (`gigaam_asr.in_process_wav`).
  Окно без речи (Silero VAD) модель не видит вовсе. Подсказок (hotwords) у
  GigaAM нет: термины чинят правила замены и возврат латиницы (`TextFixes`);
* **GigaAM-v4** (`STREAM_MODELS`) — не окнами, а потоком (`GigaamStream`):
  звук каждой дорожки идёт в потоковую модель кусками, новый текст —
  частичной строкой в окно, на паузе или через 15 с речи отрезок
  закрывается и его слова идут тем же путём, что слова окна. Три сбоя
  потока подряд — Whisper;
* **MLX Whisper** (Mac 14+, `meet.mlx_asr`) — на Mac выбрана Whisper-модель
  с чекпоинтом MLX, MLX и чекпоинт на месте (язык встречи не важен,
  `_pick_mac`): короткие окна ~8–10 с на видеоядрах, без меток слов. Не
  загрузился или трижды подряд не распознал окно — Whisper;
* **Whisper** — язык встречи не русский, GigaAM не установлена или не
  скачана, выбран `assist.live_asr = whisper`, или GigaAM не загрузилась /
  трижды подряд не распознала окно. Окна ~15–20 с: на коротких Whisper
  заметно хуже.

`pick(cfg)` выбирает движок при старте: модель GigaAM не скачивается ради
живого режима (это минуты), без неё — Whisper.
"""

import os
import tempfile
from dataclasses import dataclass
from pathlib import Path

from meet import tempdirs


@dataclass(frozen=True)
class WindowPolicy:
    """Как резать звук на окна: окно — от `min_s` до `max_s` секунд, резка
    в паузе между ними; копится больше `behind_s` (распознавание отстаёт) —
    окна до `merge_s`."""

    min_s: float
    max_s: float
    merge_s: float

    @property
    def behind_s(self) -> float:
        return 2 * self.max_s


GIGAAM_POLICY = WindowPolicy(min_s=4.0, max_s=7.0, merge_s=20.0)


def whisper_policy(window_seconds: float = 20.0) -> WindowPolicy:
    window = max(2.0, float(window_seconds))
    return WindowPolicy(min_s=0.75 * window, max_s=window, merge_s=window)


# Подряд столько сбоев GigaAM на окнах — дальше распознаёт Whisper.
GIGAAM_MAX_ERRORS = 3
SAMPLE_RATE = 16000


class GigaamLive:
    """GigaAM для живого режима (см. модуль). `fallback()` — Whisper на
    случай, если GigaAM не загрузилась или ломается на окнах; `model` и
    `vad` подменяются в тестах."""

    def __init__(self, model_name: str, device: str = "cpu", *, fallback=None,
                 model=None, vad=None, log=print) -> None:
        self.model_name = model_name
        self.device = device
        self._fallback_factory = fallback
        self._fallback = None
        self._model = model
        self._vad = vad
        self._log = log
        self._tmp: Path | None = None
        self._errors = 0
        self.policy = GIGAAM_POLICY
        self.name = "GigaAM"
        self.latin_pass = True

    @property
    def active(self):
        """Кто сейчас распознаёт: self или запасной Whisper."""
        return self._fallback or self

    def load(self) -> None:
        if self._model is None:
            from meet import gigaam_asr

            device = self.device
            if device == "cuda" and not _torch_cuda():
                device = "cpu"
            try:
                self._model = gigaam_asr.load(self.model_name, device)
                self.device = device
                gigaam_asr.in_process_wav()  # окна — без процесса ffmpeg на каждое
                if device == "cpu":
                    _limit_cpu_threads()
            except gigaam_asr.Unavailable as e:
                self._log(f"живой режим: {e} — распознаёт Whisper")
                self._switch()
                return
        # С pid в имени (meet.tempdirs): ассистента убили — папку удалит резидент.
        self._tmp = Path(tempfile.mkdtemp(prefix=tempdirs.prefix("live-gigaam-")))
        self._warm_up()
        self._log(f"живой режим: распознаёт GigaAM ({self.model_name}, {self.device}), окна ~5 с")

    def _warm_up(self) -> None:
        """Первый вызов модели и VAD дорогой (загрузка ONNX, ffmpeg, кэши):
        платим его при старте, а не на первой реплике встречи."""
        try:
            import numpy as np

            from meet import gigaam_asr

            noise = (np.random.default_rng(0).normal(0, 0.05, SAMPLE_RATE)).astype(np.float32)
            (self._vad or gigaam_asr.speech_regions)(noise, SAMPLE_RATE)
            path = self._tmp / "warm.wav"
            gigaam_asr._write_wav(path, (noise * 32767).astype(np.int16), SAMPLE_RATE)
            self._model.transcribe(str(path), word_timestamps=True)
            path.unlink(missing_ok=True)
        except Exception:
            pass  # прогрев — только ускорение

    def _switch(self) -> None:
        if self._fallback_factory is None:
            raise RuntimeError("GigaAM недоступна, а запасного Whisper нет")
        self._drop_model()
        self._drop_tmp()  # окна GigaAM больше не пишутся
        fallback = self._fallback_factory()
        fallback.load()
        self._fallback = fallback
        self.policy = getattr(fallback, "policy", None)  # None — окна Whisper движка
        self.name = getattr(fallback, "name", "Whisper")
        self.latin_pass = False

    def transcribe_window(self, audio, *, offset_s: float = 0.0, hotwords: str | None = None,
                          initial_prompt: str | None = None) -> list:
        if self._fallback is not None:
            return self._fallback.transcribe_window(audio, offset_s=offset_s, hotwords=hotwords,
                                                    initial_prompt=initial_prompt)
        try:
            segments = self._recognize(audio, offset_s)
        except Exception as e:
            self._errors += 1
            if self._errors >= GIGAAM_MAX_ERRORS and self._fallback_factory is not None:
                self._log(f"живой режим: GigaAM не распознаёт окна ({type(e).__name__}: {e}) — "
                          "дальше распознаёт Whisper")
                self._switch()
            raise
        self._errors = 0
        return segments

    def _recognize(self, audio, offset_s: float) -> list:
        import numpy as np

        from meet import gigaam_asr

        audio = np.asarray(audio, dtype=np.float32)
        if not len(audio) or not np.any(audio):
            return []
        vad = self._vad or gigaam_asr.speech_regions
        if not vad(audio, SAMPLE_RATE):
            return []  # без речи: GigaAM на шуме выдумывает слова
        tmp = self._tmp or Path(tempfile.gettempdir())
        path = tmp / f"w{os.getpid()}.wav"
        pcm = (np.clip(audio, -1.0, 1.0) * 32767).astype(np.int16)
        gigaam_asr._write_wav(path, pcm, SAMPLE_RATE)
        try:
            result = gigaam_asr.e2e_result(self._model.transcribe(str(path), word_timestamps=True))
        finally:
            # Звук встречи во временной папке не лежит, даже если ассистента
            # потом убьют и unload() не случится.
            path.unlink(missing_ok=True)
        chunk = gigaam_asr.Chunk(offset_s, offset_s + len(audio) / SAMPLE_RATE)
        words = gigaam_asr.words_of_chunk(chunk, getattr(result, "words", None))
        return gigaam_asr.to_segments(words)

    def set_cpu_threads(self, n: int | None) -> None:
        """Потоки torch на CPU: `n` (догонялка — поменьше), None — обычные
        (CPU_THREADS). На видеокарте и у запасного Whisper — ничего."""
        if self.device != "cpu" or self._fallback is not None or self._model is None:
            return
        try:
            import torch

            torch.set_num_threads(max(1, int(n)) if n else _default_threads())
        except Exception:
            pass

    def _drop_model(self) -> None:
        model, self._model = self._model, None
        if model is not None:
            del model
            if self.device == "cuda":
                try:
                    import torch

                    torch.cuda.empty_cache()
                except Exception:
                    pass

    def unload(self) -> None:
        if self._fallback is not None:
            self._fallback.unload()
        self._drop_model()
        self._drop_tmp()

    def _drop_tmp(self) -> None:
        tmp, self._tmp = self._tmp, None
        if tmp is not None:
            import shutil

            shutil.rmtree(tmp, ignore_errors=True)


# --- поток GigaAM-v4 --------------------------------------------------------

# Будущий контекст потока: 320 мс — WER 8,5 % при задержке около 0,3 с.
STREAM_CONTEXT_MS = 320


class _TrackStream:
    """Состояние потока GigaAM одной дорожки: свой `GigaAMStreaming` поверх
    общей модели потока. Состояние энкодера и декодера живёт в этом объекте,
    поэтому у каждой дорожки (и у каждой догоняемой) — свой.

    `partial(звук)` → (новый текст, новые законченные слова); `flush()` — то
    же для конца отрезка; `reset()` — следующий отрезок с нуля. Время слов —
    от начала отрезка. Ответ двуглавой модели сводится к голове e2e."""

    def __init__(self, model) -> None:
        from gigaam.streaming import GigaAMStreaming

        self._stream = GigaAMStreaming(model, STREAM_CONTEXT_MS, word_timestamps=True)
        # Двуглавая модель (v4) по умолчанию декодирует обе головы (e2e и raw),
        # хотя _parts() берёт только e2e — отключаем лишний прогон raw на каждом тике.
        decoders = getattr(self._stream, "_decoders", None)
        if isinstance(decoders, dict) and "e2e" in decoders and len(decoders) > 1:
            self._stream._decoders = {"e2e": decoders["e2e"]}

    @staticmethod
    def _parts(result) -> tuple[str, list]:
        from meet import gigaam_asr

        result = gigaam_asr.e2e_result(result)
        return str(getattr(result, "text", "") or ""), list(getattr(result, "words", None) or [])

    def partial(self, audio) -> tuple[str, list]:
        import numpy as np
        import torch

        wave = torch.from_numpy(np.ascontiguousarray(audio, dtype=np.float32))
        return self._parts(self._stream.transcribe_partial(wave))

    def flush(self) -> tuple[str, list]:
        return self._parts(self._stream.flush())

    def reset(self) -> None:
        self._stream.reset_state()


def make_stream(model) -> _TrackStream:
    """Новое состояние потока на общей модели (см. `_TrackStream`)."""
    return _TrackStream(model)


# Модели, у которых живой режим идёт потоком (у v3 потокового режима нет).
STREAM_MODELS = ("v4_rnnt", "v4_ctc")
# Отрезок речи без паузы закрывается через столько секунд.
STREAM_MAX_S = 15.0
# Частичная строка дорожки — не чаще раза в столько секунд (4 раза в секунду).
STREAM_PARTIAL_S = 0.25
# Короткая пауза между словами закрывает отрезок не раньше `min_s` окна
# GigaAM (строки той же длины, что у окон); пауза не короче этой закрывает и
# короткий отрезок: «Да.» не ждёт четырёх секунд.
STREAM_LONG_PAUSE_S = 0.8
# Хвост без речи по VAD закрывает открытый отрезок, даже если на микрофоне
# ровный фоновый шум (Bluetooth HFP и т. п.) и относительный порог энергии
# (`0.15 * median`) паузу не видит: иначе поток копит 5–15 с шума, а `flush()`
# дописывает на тишине фантомное «Да.».
STREAM_SILENCE_S = 1.2
# Ниже этого RMS в окне STREAM_RMS_WINDOW_S (~−48 dBFS) — фон/тишина, а не
# речь: Silero VAD без порога громкости ложно срабатывает даже на −60 dBFS.
STREAM_MIN_RMS = 0.004
STREAM_RMS_WINDOW_S = 0.15
# Параметры Silero VAD для потока: режем одиночные щелчки/вдохи (<150 мс)
# вместо дефолтных VadOptions с min_speech_duration_ms=0.
STREAM_VAD_MIN_SPEECH_MS = 150
STREAM_VAD_PAD_MS = 200
STREAM_VAD_MIN_SILENCE_MS = 500


def _max_window_rms(audio, sr: int = SAMPLE_RATE, window_s: float = STREAM_RMS_WINDOW_S) -> float:
    """Максимальный RMS по скользящему окну `window_s` — отличает тихий фон
    от речи, даже если в длинном отрезке речь занимает только часть времени."""
    import numpy as np

    if not len(audio):
        return 0.0
    w = min(len(audio), max(1, int(window_s * sr)))
    sq = np.asarray(audio, dtype=np.float64) ** 2
    if len(sq) <= w:
        return float(np.sqrt(np.mean(sq)))
    csum = np.cumsum(np.insert(sq, 0, 0.0))
    return float(np.sqrt(max(0.0, float(np.max((csum[w:] - csum[:-w]) / w)))))


class LiveStream:
    """Поток одной дорожки для движка живого режима (`meet.live.LiveEngine`):
    `push(звук 16 кГц)` → новый текст отрезка, `finish(начало, звук отрезка)`
    → реплики отрезка во времени записи (как у окна), `reset()` — бросить
    отрезок. Сбои считает распознаватель: три подряд — Whisper."""

    def __init__(self, owner: "GigaamStream", stream) -> None:
        self._owner = owner
        self._stream = stream
        self._words: list = []

    def push(self, audio) -> str:
        text, words = self._owner._call(lambda: self._stream.partial(audio))
        self._words.extend(words)
        return text

    def finish(self, offset_s: float, audio) -> list:
        from meet import gigaam_asr

        _text, words = self._owner._call(self._stream.flush)
        words = self._words + list(words)
        self.reset()
        if not self._owner.has_speech(audio):
            return []  # без речи: на шуме модель выдумывает слова
        chunk = gigaam_asr.Chunk(offset_s, offset_s + len(audio) / SAMPLE_RATE)
        return gigaam_asr.to_segments(gigaam_asr.words_of_chunk(chunk, words))

    def reset(self) -> None:
        self._words = []
        try:
            self._stream.reset()
        except Exception:
            pass  # состояние и так будет новым у следующего отрезка


class GigaamStream:
    """GigaAM-v4 в живом режиме потоком: звук дорожки идёт в модель кусками,
    текст появляется по ходу речи (частичная строка), а на паузе отрезок
    закрывается и его слова проходят прежний путь строки окна.

    Модель потока — своя, не общая с оконным распознаванием (поток меняет
    настройки энкодера). Состояние — у каждой дорожки своё (`open_stream`),
    у догоняемой дорожки — тоже своё. Три сбоя потока подряд — Whisper
    (`fallback`), как у окон. `stream_factory`, `model` и `vad` подменяются в
    тестах."""

    def __init__(self, model_name: str, device: str = "cpu", *, fallback=None, model=None,
                 stream_factory=None, vad=None, log=print) -> None:
        self.model_name = model_name
        self.device = device
        self._fallback_factory = fallback
        self._fallback = None
        self._model = model
        self._factory = stream_factory
        self._vad = vad
        self._log = log
        self._errors = 0
        self.policy = GIGAAM_POLICY
        self.name = "GigaAM, поток"
        self.latin_pass = True

    @property
    def active(self):
        """Кто сейчас распознаёт: self или запасной Whisper."""
        return self._fallback or self

    @property
    def streaming(self) -> bool:
        """Движок гонит звук потоком; после отката на Whisper — окнами."""
        return self._fallback is None

    def load(self) -> None:
        if self._model is None:
            from meet import gigaam_asr

            device = self.device
            if device == "cuda" and not _torch_cuda():
                device = "cpu"
            try:
                self._model = gigaam_asr.load(self.model_name, device)
                self.device = device
                if device == "cpu":
                    _limit_cpu_threads()
            except gigaam_asr.Unavailable as e:
                self._log(f"живой режим: {e} — распознаёт Whisper")
                self._switch()
                return
        if self._factory is None:
            model = self._model
            self._factory = lambda: make_stream(model)
        self._warm_up()
        self._log(f"живой режим: распознаёт GigaAM ({self.model_name}, {self.device}) потоком, "
                  f"контекст {STREAM_CONTEXT_MS} мс")

    def _warm_up(self) -> None:
        """Первый кусок потока и VAD дорогие — платим при старте."""
        try:
            import numpy as np

            noise = (np.random.default_rng(0).normal(0, 0.05, SAMPLE_RATE)).astype(np.float32)
            self.has_speech(noise)
            stream = self._factory()
            stream.partial(noise)
            stream.flush()
        except Exception:
            pass  # прогрев — только ускорение

    def open_stream(self) -> LiveStream:
        """Новое состояние потока — на дорожку (живую или догоняемую)."""
        return LiveStream(self, self._factory())

    def _stream_vad(self, audio, sr: int):
        from faster_whisper.vad import VadOptions

        from meet import gigaam_asr

        options = VadOptions(
            min_speech_duration_ms=STREAM_VAD_MIN_SPEECH_MS,
            speech_pad_ms=STREAM_VAD_PAD_MS,
            min_silence_duration_ms=STREAM_VAD_MIN_SILENCE_MS,
        )
        return gigaam_asr.speech_regions(audio, sr, options=options)

    def has_speech(self, audio) -> bool:
        import numpy as np

        audio = np.asarray(audio, dtype=np.float32)
        if not len(audio) or not np.any(audio):
            return False
        if _max_window_rms(audio, SAMPLE_RATE) < STREAM_MIN_RMS:
            return False
        return bool((self._vad or self._stream_vad)(audio, SAMPLE_RATE))

    def _call(self, fn):
        try:
            got = fn()
        except Exception as e:
            self._errors += 1
            if self._errors >= GIGAAM_MAX_ERRORS and self._fallback_factory is not None \
                    and self._fallback is None:
                self._log(f"живой режим: поток GigaAM не распознаёт ({type(e).__name__}: {e}) — "
                          "дальше распознаёт Whisper")
                self._switch()
            raise
        self._errors = 0
        return got

    def _switch(self) -> None:
        if self._fallback_factory is None:
            raise RuntimeError("GigaAM недоступна, а запасного Whisper нет")
        self._drop_model()
        fallback = self._fallback_factory()
        fallback.load()
        self._fallback = fallback
        self.policy = getattr(fallback, "policy", None)  # None — окна Whisper движка
        self.name = getattr(fallback, "name", "Whisper")
        self.latin_pass = False

    def transcribe_window(self, audio, *, offset_s: float = 0.0, hotwords: str | None = None,
                          initial_prompt: str | None = None) -> list:
        """Окна — только у запасного Whisper (поток окна не распознаёт)."""
        if self._fallback is None:
            raise RuntimeError("поток GigaAM распознаёт отрезками, а не окнами")
        return self._fallback.transcribe_window(audio, offset_s=offset_s, hotwords=hotwords,
                                                initial_prompt=initial_prompt)

    set_cpu_threads = GigaamLive.set_cpu_threads

    def _drop_model(self) -> None:
        self._factory = None
        GigaamLive._drop_model(self)

    def unload(self) -> None:
        if self._fallback is not None:
            self._fallback.unload()
        self._drop_model()


def gigaam_recognizer(name: str, device: str, *, fallback, log):
    """Распознаватель GigaAM живого режима: v4 — потоком, v3 — окнами."""
    if name in STREAM_MODELS:
        return GigaamStream(name, device, fallback=fallback, log=log)
    return GigaamLive(name, device, fallback=fallback, log=log)


# Окна MLX Whisper: короче, чем у Whisper на процессоре (видеоядра
# распознают окно за доли секунды), но не 5 с, как у GigaAM: на совсем
# коротких окнах Whisper заметно хуже.
MLX_POLICY = WindowPolicy(min_s=6.0, max_s=10.0, merge_s=20.0)


class MlxLive:
    """MLX Whisper для живого режима (см. модуль): окна MLX_POLICY без меток
    слов, тишину отсекает тот же VAD. `fallback()` — Whisper на процессоре на
    случай, если MLX не загрузился или трижды подряд не распознал окно."""

    def __init__(self, language: str | None, *, model: str | None = None, fallback=None, log=print) -> None:
        from meet import mlx_asr

        self.language = language
        self.model_name = model or mlx_asr.MODEL
        self.device = mlx_asr.DEVICE
        self._fallback_factory = fallback
        self._fallback = None
        self._errors = 0
        self._log = log
        self.policy = MLX_POLICY
        self.name = "MLX Whisper"
        self.latin_pass = False

    @property
    def active(self):
        """Кто сейчас распознаёт: self или запасной Whisper."""
        return self._fallback or self

    def load(self) -> None:
        from meet import mlx_asr

        try:
            mlx_asr.warm_up(self.model_name)  # модель грузится сейчас, а не на первой реплике
        except Exception as e:
            self._log(f"живой режим: MLX Whisper не загрузился ({type(e).__name__}) — распознаёт Whisper")
            self._switch()
            return
        self._log("живой режим: распознаёт MLX Whisper на видеоядрах, окна ~8 с")

    def _switch(self) -> None:
        if self._fallback_factory is None:
            raise RuntimeError("MLX Whisper недоступен, а запасного Whisper нет")
        from meet import mlx_asr

        mlx_asr.unload()
        fallback = self._fallback_factory()
        fallback.load()
        self._fallback = fallback
        self.policy = getattr(fallback, "policy", None)  # None — окна Whisper движка
        self.name = getattr(fallback, "name", "Whisper")

    def transcribe_window(self, audio, *, offset_s: float = 0.0, hotwords: str | None = None,
                          initial_prompt: str | None = None) -> list:
        if self._fallback is not None:
            return self._fallback.transcribe_window(audio, offset_s=offset_s, hotwords=hotwords,
                                                    initial_prompt=initial_prompt)
        from meet import mlx_asr

        # У mlx_whisper нет hotwords: термины — в начале затравки.
        prompt = " ".join(p.strip() for p in (hotwords, initial_prompt) if p and p.strip()) or None
        try:
            segments = mlx_asr.transcribe_audio(
                audio, self.model_name, self.language, prompt, words=False, offset_s=offset_s,
                temperature=0.0, condition_on_previous_text=False)
        except Exception as e:
            self._errors += 1
            if self._errors >= GIGAAM_MAX_ERRORS and self._fallback_factory is not None:
                self._log(f"живой режим: MLX Whisper не распознаёт окна ({type(e).__name__}) — "
                          "дальше распознаёт Whisper")
                self._switch()
            raise
        self._errors = 0
        return segments

    def unload(self) -> None:
        if self._fallback is not None:
            self._fallback.unload()
        from meet import mlx_asr

        mlx_asr.unload()


# Потоков torch для GigaAM на CPU в живом режиме. Замер M10 (i9-13900H): 8
# потоков — 0,47 с на окно ~5 с, 14 — 0,45–0,55 с, но с редкими провалами,
# когда процессор занят и другим (звонок, задачи расшифровки).
CPU_THREADS = 8


def _default_threads() -> int:
    """Потоки живого распознавания: на Apple Silicon — производительные ядра
    минус 2 (звонок идёт рядом), но не меньше 2; иначе — CPU_THREADS."""
    from meet import plat

    perf = plat.mac_perf_cores()
    if perf:
        return max(2, perf - 2)
    return max(1, min(CPU_THREADS, os.cpu_count() or CPU_THREADS))


def _limit_cpu_threads() -> None:
    try:
        import torch

        torch.set_num_threads(max(1, min(_default_threads(), torch.get_num_threads())))
    except Exception:
        pass


def _torch_cuda() -> bool:
    try:
        import torch

        return bool(torch.cuda.is_available())
    except Exception:
        return False


class TextFixes:
    """Исправления текста каждой реплики живого режима, как в офлайн-проходе
    (`transcribe._fix_terms`): правила замены из настроек, после GigaAM — ещё
    возврат латинских терминов (`meet.translit`). Сбой правил не роняет окно."""

    def __init__(self, rules, terms, *, latin: bool) -> None:
        self._rules = list(rules or [])
        self._terms = list(terms or [])
        self.latin = latin

    @classmethod
    def from_settings(cls, extra_hotwords: str | None = None, *, latin: bool) -> "TextFixes":
        from meet import settings
        from meet.transcribe import _hotword_terms

        try:
            rules = list(settings.load().asr.replacements)
        except Exception:
            rules = []
        return cls(rules, _hotword_terms(extra_hotwords) if latin else [], latin=latin)

    def __call__(self, segments: list, *, latin: bool | None = None) -> list:
        if not segments:
            return segments
        try:
            if self._rules:
                from meet import textfix

                textfix.apply_rules(segments, self._rules)
            if (self.latin if latin is None else latin) and self._terms:
                from meet import translit

                translit.apply(segments, self._terms)
        except Exception as e:
            print(f"живой режим: правила текста пропущены ({type(e).__name__}: {e})")
        return segments


MODEL_MISSING = ("модель распознавания не скачана — скачайте в настройках: "
                 "«Распознавание» → «Модели распознавания»")


class ModelMissing(RuntimeError):
    """Модели Whisper нет на диске. Живой режим её не качает: полтора
    гигабайта посреди старта — это минуты без единого признака хода, и
    резидент снял бы такой старт по таймауту этапа."""


def _on_disk(model_name: str) -> bool:
    from meet import models

    try:
        if Path(model_name).is_dir():
            return True
        if "/" not in model_name:
            return True  # короткое имя («medium»): где его кэш, знает faster-whisper
        return models.downloaded(model_name)
    except Exception:
        return True  # не знаем — не мешаем (качать будет faster-whisper)


MODEL_BROKEN = ("модель распознавания скачана не полностью или повреждена — скачайте её "
                "заново в настройках: «Распознавание» → «Модели распознавания»")


def _without_download(load):
    """Загрузка Whisper в живом режиме — только с диска: Hugging Face на
    время загрузки «вне сети», и запасная попытка загрузчика (неполный кэш —
    докачать) тоже не уходит в сеть. Не загрузилась с диска — ModelMissing:
    качать посреди старта не будем."""
    def run():
        try:
            from huggingface_hub import constants
        except Exception:
            constants = None
        saved = getattr(constants, "HF_HUB_OFFLINE", None)
        if constants is not None:
            constants.HF_HUB_OFFLINE = True
        try:
            return load()
        except Exception as e:
            if not _looks_missing(e):
                raise  # CUDA, доступ, тип вычислений — как было: свои откаты и честный текст
            raise ModelMissing(MODEL_BROKEN) from e
        finally:
            if constants is not None:
                constants.HF_HUB_OFFLINE = saved
    return run


# Чем загрузчик говорит «файлов модели нет / не все»: hub без сети
# (LocalEntryNotFoundError, OfflineModeIsEnabled), ctranslate2 без model.bin.
_MISSING_TYPES = ("LocalEntryNotFoundError", "EntryNotFoundError", "OfflineModeIsEnabled",
                  "FileNotFoundError", "IsADirectoryError", "NotADirectoryError")
_MISSING_TEXT = ("unable to open file", "model.bin", "no such file", "does not exist",
                 "cannot find", "local_files_only", "offline mode", "not found in")


def _looks_missing(error: BaseException) -> bool:
    """Сбой загрузки — от нехватки файлов модели (а не CUDA, доступа, памяти)."""
    seen = 0
    while error is not None and seen < 5:
        if isinstance(error, PermissionError) or "memory" in str(error).lower():
            return False
        names = {cls.__name__ for cls in type(error).__mro__}
        if names & set(_MISSING_TYPES):
            return True
        text = str(error).lower()
        if any(mark in text for mark in _MISSING_TEXT):
            return True
        error = error.__cause__ or error.__context__
        seen += 1
    return False


class _WithLanguage:
    """Модель Multilingual-v2 с языком встречи: окна живого режима зовут
    `transcribe(путь, word_timestamps=…)`, язык добавляется здесь."""

    def __init__(self, model, language: str) -> None:
        self._model = model
        self._language = language

    def transcribe(self, path, word_timestamps=False, **kw):
        kw.setdefault("language", self._language)
        return self._model.transcribe(path, word_timestamps=word_timestamps, **kw)

    def __getattr__(self, name):
        return getattr(self._model, name)


class MultilingualLive(GigaamLive):
    """GigaAM Multilingual-v2 в живом режиме — окнами, с явным языком встречи
    (сама модель язык не определяет)."""

    def __init__(self, model_name: str, device: str = "cpu", *, language: str, **kw) -> None:
        super().__init__(model_name, device, **kw)
        self.language = language

    def load(self) -> None:
        super().load()
        if self._model is not None and not isinstance(self._model, _WithLanguage):
            self._model = _WithLanguage(self._model, self.language)


def _multilingual_live(cfg, language: str, whisper, log):
    """Явный язык встречи не русский: Multilingual-v2, если она выбрана для
    записей не на русском, знает этот язык и скачана; иначе Whisper."""
    from meet import asr, gigaam_asr

    name = gigaam_asr.MULTILINGUAL_MODEL
    if asr.multilingual_refusal(cfg.asr, language) is None:
        device = asr.resolve_device(cfg.asr.device)
        return MultilingualLive(name, device, language=language, fallback=whisper, log=log)
    log(f"живой режим: язык распознавания «{language}» — распознаёт Whisper")
    return whisper()


def _gigaam_live(cfg, whisper, log):
    """GigaAM живого режима: нет в движке или модель не скачана — Whisper."""
    from meet import asr, gigaam_asr

    if not gigaam_asr.installed():
        log("живой режим: GigaAM не установлена в движке — распознаёт Whisper")
        return whisper()
    name = cfg.asr.gigaam_model or gigaam_asr.MODEL_NAME
    if not gigaam_asr.downloaded(name):
        log("живой режим: модель GigaAM не скачана — распознаёт Whisper "
            "(скачать: «Распознавание» → «Модели распознавания»)")
        return whisper()
    device = asr.resolve_device(cfg.asr.device)
    return gigaam_recognizer(name, device, fallback=whisper, log=log)


def _pick_mac(cfg, language: str, whisper, log):
    """Mac (0.6.2): выбранная модель (строка процессора) на любой встрече, как
    у расшифровки (`asr._choose_mac`): GigaAM — GigaAM (язык речи в
    настройках явно не русский — Whisper); Whisper с чекпоинтом MLX и
    доступным MLX — MLX Whisper на видеоядрах; иначе Whisper на процессоре."""
    from meet import asr, mlx_asr

    if cfg.asr.cpu_backend == "gigaam" and language in ("ru", asr.AUTO_LANGUAGE):
        return _gigaam_live(cfg, whisper, log)
    checkpoint = mlx_asr.checkpoint(cfg.asr.cpu_model)
    if checkpoint and mlx_asr.usable(checkpoint, log=log):
        return MlxLive(asr.whisper_language(language), model=checkpoint, fallback=whisper, log=log)
    log("живой режим: распознаёт Whisper на процессоре")
    return whisper()


def pick(cfg=None, *, log=print):
    """Движок распознавания живого режима по настройкам (см. модуль).
    Whisper, которого нет на диске, — ModelMissing (не качаем, см. выше)."""
    from meet import asr, settings

    if cfg is None:
        cfg = settings.load()

    def whisper():
        # Окна Whisper задаёт движок живого режима (`window_seconds`).
        model = asr.Transcriber()
        name = getattr(model, "model_name", None)
        if isinstance(name, str) and not _on_disk(name):
            raise ModelMissing(MODEL_MISSING)
        try:
            model.load = _without_download(model.load)
        except (AttributeError, TypeError):
            pass  # подделка в тестах
        return model

    if getattr(cfg.assist, "live_asr", "auto") == "whisper":
        log("живой режим: распознаёт Whisper (так в настройках)")
        return whisper()
    language = (cfg.asr.language or asr.DEFAULT_LANGUAGE).strip().lower()
    from meet import plat

    if plat.is_macos():
        return _pick_mac(cfg, language, whisper, log)
    if language != "ru":
        return _multilingual_live(cfg, language, whisper, log)
    return _gigaam_live(cfg, whisper, log)
