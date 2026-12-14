import ctypes
import json
import os
import re
import struct
import subprocess
import threading
import time
from datetime import datetime
from pathlib import Path

from meet import events, keepawake, plat


def audio_backend():
    """Модуль с поверхностью PyAudio для этой ОС: pyaudiowpatch (WASAPI и
    loopback) на Windows, `meet.mac_audio` (sounddevice и помощник
    ScreenCaptureKit) на macOS. Импорт при вызове: подмены в sys.modules
    (тесты) видны."""
    if plat.is_macos():
        from meet import mac_audio

        return mac_audio
    import pyaudiowpatch

    return pyaudiowpatch


# Имя `pyaudio` — точка, которую подменяют тесты и читает devices_probe.
pyaudio = audio_backend()
# Платформа записи — на время жизни процесса (как и модуль звука выше).
_MAC = plat.is_macos()

# Битрейт Opus на дорожку: для речи 16 кГц моно 24 кбит/с на слух прозрачно,
# а место — ~40x меньше несжатого стерео 48 кГц wav.
OPUS_BITRATE = "24k"

# Шаг разреженной выборки при замере уровня дорожки: на буфере 1024 кадра это
# 32 сравнения вместо 1024. Уровень нужен метру в UI, а не измерению.
LEVEL_STRIDE = 32

LOCK_NAME = ".recording.lock"

POLL_S = 0.5  # такт вотчдога записи
RESTART_MIN_S = 2.0  # анти-шторм: перезапуск дорожек не чаще этого
RETRY_S = 5.0  # первый повтор, пока дорожка ждёт устройство
RETRY_MAX_S = 60.0  # потолок backoff'а повторов
MIN_GAP_S = 0.05  # паузы короче не заполняем: латентность захвата, не обрыв
# Часы начала сессии и дорожек (подменяются в тестах); остальной код записи
# считает время по `time.monotonic()` напрямую.
_clock = time.monotonic
# Стенные часы (подменяются в тестах): отметка о сне машины — в местном времени.
_wall = time.time
# Между тактами вотчдога прошло больше этого — машина спала (закрытая крышка:
# запрет сна, `meet.keepawake`, её не удержит). Отметка — в meta.json
# `sleep_gaps`, строка — в карточке.
SLEEP_GAP_S = 60.0
SLEEP_GAPS_KEY = "sleep_gaps"
TICK_PAD_S = 1.0  # живой стрим без данных дольше этого — доливать тишину
# Перед буфером доливается дефицит больше этого — относительно момента захвата
# буфера, а не прихода callback'а: запоздавший callback отдаёт накопленный звук
# пачкой, и долив по времени прихода сдвинул бы дорожку вперёд навсегда.
CAPTURE_PAD_S = 0.2
# Тишина пишется кусками не длиннее этого, замок отпускается между кусками:
# расхождение часов устройства не вставляет секунду тишины посреди звука.
PAD_CHUNK_S = 0.2
# Возраст буфера (time_info) больше этого — значения потока не годятся.
CAPTURE_MAX_AGE_S = 5.0
# macOS, системный звук (помощник ScreenCaptureKit): своя пауза между
# перезапусками помощника — 2, 4, 8 … 60 с; продержался TAP_STABLE_S —
# пауза снова 2 с. Нет разрешения «Запись экрана» — помощник не дёргаем, а
# раз в PREFLIGHT_S спрашиваем `--preflight`, не дали ли его.
TAP_RETRY_MIN_S = 2.0
TAP_RETRY_MAX_S = 60.0
TAP_STABLE_S = 30.0
PREFLIGHT_S = 15.0
# Микрофон отдаёт ровные нули (не тишину, а 0 во всех отсчётах) дольше этого —
# его не слышно: на macOS так выглядит запрет «Микрофон» (поток открывается и
# молчит без ошибки). У настоящего микрофона всегда есть шум. Если звук уже
# приходил в этой сессии (разрешение точно есть), на macOS шумоподавление и
# Voice Isolation могут отдавать ровные нули в паузах речи — для таких пауз
# порог заметно выше (`MIC_SILENT_AFTER_SOUND_S`).
MIC_SILENT_S = 3.0
MIC_SILENT_AFTER_SOUND_S = 30.0
# macOS: поток микрофона без вызовов дольше этого — умер. PortAudio на CoreAudio
# оставляет поток пропавшего устройства (AirPods ушли к телефону, выдернули USB)
# «активным», но без вызовов: без этого порога дорожка до конца записи
# доливалась бы тишиной. Вызовы идут каждые ~20 мс, 3 с без них — не пауза.
MAC_MIC_DEAD_S = 3.0


def new_folder(out_root: Path, now: "datetime | None" = None) -> Path:
    """Новая папка записи `ГГГГ-ММ-ДД_ЧЧ-ММ`, занята (вторая запись в ту же
    минуту, остаток удалённой) — `_2`, `_3`… Создаётся атомарно (`mkdir` без
    `exist_ok`): чужую папку запись не переиспользует никогда — иначе новая
    запись смешалась бы с остатком записи, остановленной без сохранения, и
    уборка удалила бы её вместе с ним."""
    out_root = Path(out_root)
    out_root.mkdir(parents=True, exist_ok=True)
    stamp = (now or datetime.now()).strftime("%Y-%m-%d_%H-%M")
    n = 1
    while True:
        folder = out_root / (stamp if n == 1 else f"{stamp}_{n}")
        try:
            folder.mkdir()
            return folder
        except FileExistsError:
            n += 1


def free_folder_name(out_root: Path, now: "datetime | None" = None) -> Path:
    """Свободное имя папки записи (не создавая её): как `new_folder`."""
    stamp = (now or datetime.now()).strftime("%Y-%m-%d_%H-%M")
    folder, n = Path(out_root) / stamp, 2
    while os.path.lexists(folder):
        folder = Path(out_root) / f"{stamp}_{n}"
        n += 1
    return folder


def _pid_alive(pid: int) -> bool:
    """Жив ли процесс. IMPORTANT: os.kill(pid, 0) на Windows НЕ проверка —
    это безусловный TerminateProcess (убьёт запись); см. `plat.pid_alive`."""
    return plat.pid_alive(pid)


def _acquire_lock(out_root: Path, out_dir: Path) -> Path:
    """Lock-файл записи: защита от второй записи и стоп-точка для Claude
    (сценарий «Останови запись» читает pid отсюда). Протухший lock (pid мёртв,
    процесс убили без finally) молча перезаписывается."""
    lock = out_root / LOCK_NAME
    if lock.exists():
        try:
            old = json.loads(lock.read_text(encoding="utf-8"))
            if _pid_alive(int(old["pid"])):
                raise SystemExit(f"Запись уже идёт (папка {old.get('folder', '?')})")
        except (ValueError, KeyError):
            pass  # битый lock — перезаписываем
    lock.write_text(
        json.dumps({"pid": os.getpid(), "folder": str(out_dir)}, ensure_ascii=False),
        encoding="utf-8",
    )
    return lock


class WavWriter:
    """WAV с заранее записанным заголовком: файл остаётся читаемым для ffmpeg,
    даже если процесс упал до close() (размеры-заглушки 0xFFFFFFFF)."""

    def __init__(self, path: Path, channels: int, rate: int) -> None:
        self._f = open(path, "wb")
        self._data_bytes = 0
        block = channels * 2  # int16
        self._f.write(b"RIFF" + struct.pack("<I", 0xFFFFFFFF) + b"WAVE")
        self._f.write(
            b"fmt "
            + struct.pack("<IHHIIHH", 16, 1, channels, rate, rate * block, block, 16)
        )
        self._f.write(b"data" + struct.pack("<I", 0xFFFFFFFF))

    def write(self, data: bytes) -> None:
        self._f.write(data)
        self._data_bytes += len(data)

    def close(self) -> None:
        self._f.seek(4)
        self._f.write(struct.pack("<I", 36 + self._data_bytes))
        self._f.seek(40)
        self._f.write(struct.pack("<I", self._data_bytes))
        self._f.close()


class OpusWriter:
    """Пишет сырой int16 PCM-поток в Ogg/Opus через ffmpeg-подпроцесс: callback
    докидывает write(bytes), а ffmpeg на лету даунмиксит в моно, ресемплит в
    16 кГц (всё, что нужно транскрибатору) и кодирует в Opus.

    Устойчивость к обрыву: Ogg постраничный, поэтому при жёстком убийстве процесса
    файл читается до последней целой страницы (потеря ≤ доли секунды). При штатном
    close() закрываем stdin → ffmpeg дописывает и финализирует контейнер сам.
    Тот же интерфейс (write/close), что у WavWriter, — callback'и не меняются."""

    def __init__(self, path: Path, channels: int, rate: int,
                 bitrate: str = OPUS_BITRATE) -> None:
        cmd = [
            "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
            "-f", "s16le", "-ar", str(rate), "-ac", str(channels), "-i", "pipe:0",
            "-ac", "1", "-ar", "16000",
            "-c:a", "libopus", "-b:a", bitrate, "-application", "voip",
            # Регулярно сбрасывать Ogg-страницы на диск (page_duration в мкс) и не
            # копить их в буфере AVIO: если ffmpeg убьют на лету, на диске окажется
            # почти всё, а не пусто. Потеря при обрыве ≤ ~0.5 с (одна страница).
            "-page_duration", "500000", "-flush_packets", "1",
            str(path),
        ]
        # stderr наследуется (loglevel error → тихо, пока всё хорошо; при ошибке
        # ffmpeg сообщение видно в логе записи, а не глотается).
        # CREATE_NO_WINDOW: под meet-tray (GUI-процесс без консоли) каждый ffmpeg
        # иначе открывает собственное окно терминала; при консольном запуске
        # унаследованные хэндлы stderr продолжают работать как раньше.
        self._proc = subprocess.Popen(cmd, stdin=subprocess.PIPE,
                                      stdout=subprocess.DEVNULL,
                                      creationflags=plat.no_window())

    def write(self, data: bytes) -> None:
        try:
            self._proc.stdin.write(data)
        except (BrokenPipeError, OSError, ValueError):
            pass  # ffmpeg упал/закрыт — не роняем аудио-callback

    def close(self) -> None:
        try:
            self._proc.stdin.close()
        except OSError:
            pass
        try:
            self._proc.wait(timeout=30)
        except subprocess.TimeoutExpired:
            self._proc.terminate()


def _make_converter(src_rate: int, src_ch: int, dst_rate: int, dst_ch: int):
    """bytes→bytes: int16 PCM устройства → канонический формат дорожки
    (формат её первого устройства, с которым запущен ffmpeg на всю запись).
    На happy path (устройство не менялось) — passthrough без копирования.
    У >2 каналов берутся первые два (полного даунмикса N каналов нет —
    экзотика), стерео → моно — среднее каналов (с округлением вниз), моно →
    стерео — повтор. Ресемплинг — `_LinearResampler`: линейная интерполяция,
    как у прежнего audioop.ratecv (без ФНЧ — на понижении возможен алиасинг;
    основной путь ресемплит ffmpeg), с переносом состояния между
    callback'ами. Модуль audioop не нужен: в Python 3.13 его нет."""
    if src_rate == dst_rate and src_ch == dst_ch:
        return lambda data: data
    import numpy as np

    resample = _LinearResampler(src_rate, dst_rate, dst_ch) if src_rate != dst_rate else None

    def convert(data: bytes) -> bytes:
        frames = len(data) // (2 * src_ch)
        x = np.frombuffer(data, dtype="<i2", count=frames * src_ch).reshape(frames, src_ch)
        x = x[:, :2]
        if x.shape[1] == 2 and dst_ch == 1:
            x = ((x[:, 0].astype(np.int32) + x[:, 1]) >> 1)[:, None]
        elif x.shape[1] == 1 and dst_ch == 2:
            x = np.repeat(x, 2, axis=1)
        if resample is not None:
            return resample(x)
        return np.ascontiguousarray(x, dtype="<i2").tobytes()

    return convert


class _LinearResampler:
    """Ресемплинг int16 PCM линейной интерполяцией по кускам потока, как
    audioop.ratecv: выход j — значение входа в точке j·src/dst (до первого
    кадра вход считается нулём), отсчёты на стыке кусков те же, что при
    одном вызове. Состояние — последний кадр прошлого куска и положение
    следующего выходного отсчёта; точки считаются в целых (доли входного
    кадра со знаменателем dst), без накопления ошибки за часы записи."""

    def __init__(self, src_rate: int, dst_rate: int, channels: int) -> None:
        import math

        import numpy as np

        g = math.gcd(int(src_rate), int(dst_rate))
        self._in, self._out = int(src_rate) // g, int(dst_rate) // g
        # Положение следующего выходного отсчёта от начала следующего куска,
        # в долях 1/out входного кадра; всегда > -out (он после прошлого кадра).
        self._phase = 0
        self._prev = np.zeros((1, channels), dtype=np.float64)

    def __call__(self, x) -> bytes:
        import numpy as np

        n = len(x)
        if n == 0:
            return b""
        inn, out = self._in, self._out
        # Выходные отсчёты в точках не дальше последнего кадра куска.
        last = (n - 1) * out
        count = 0 if self._phase > last else (last - self._phase) // inn + 1
        q = self._phase + inn * np.arange(count, dtype=np.int64)
        k = -(-q // out)  # кадр справа от точки (ceil)
        w = ((k * out - q) / out)[:, None]  # вес кадра слева
        ext = np.concatenate([self._prev, x.astype(np.float64)])
        y = ext[k + 1] * (1.0 - w) + ext[k] * w
        self._phase += count * inn - n * out
        self._prev = ext[-1:].copy()
        return np.clip(np.rint(y), -32768, 32767).astype("<i2").tobytes()


def _peak(data: bytes, stride: int = LEVEL_STRIDE) -> float:
    """Пиковый уровень 0..1 из int16-PCM по каждому stride-му сэмплу.

    Зовётся из аудио-callback'а, поэтому: без аллокаций (memoryview.cast —
    представление, а не копия), без numpy (минимальная установка для записи на
    ноутбуке — только pyaudiowpatch, см. README) и без лока. Разреженная
    выборка достаточна: метру в UI нужен масштаб, а не измерение.
    """
    if len(data) % 2:  # PCM16 всегда чётный, но битый буфер не должен падать
        data = data[:-1]
    samples = memoryview(data).cast("h")
    peak = 0
    for i in range(0, len(samples), stride):
        value = samples[i]
        if value < 0:
            value = -value
        if value > peak:
            peak = value
    return peak / 32768.0


class _RecordLog:
    """Журнал записи — record.log рядом с дорожками, с дублированием в stdout.
    Файл нужен потому, что под meet-tray (pythonw) stdout'а нет и вся
    диагностика вотчдога иначе пропадает. Ошибки самого лога глотаются —
    журнал не должен ронять запись.

    Строки дублируются в шину событий (`kind: "log"`): UI показывает журнал
    живьём, не вычитывая файл по таймеру."""

    def __init__(self, out_dir: Path, bus=None) -> None:
        self.bus = bus if bus is not None else events.EventBus()
        try:
            # buffering=1: строка на диске сразу — при жёстком убийстве
            # процесса теряется максимум последняя
            self._f = open(
                out_dir / "record.log", "a", encoding="utf-8", buffering=1
            )
        except OSError:
            self._f = None

    def __call__(self, msg: str) -> None:
        line = f"[{datetime.now():%H:%M:%S}] {msg}"
        print(line, flush=True)  # под pythonw молча уходит в никуда — это ок
        self.bus.emit(events.LOG, text=msg)
        if self._f is not None:
            try:
                self._f.write(line + "\n")
            except OSError:
                pass

    def close(self) -> None:
        if self._f is not None:
            try:
                self._f.close()
            except OSError:
                pass
            self._f = None


class _DefaultEndpoints:
    """ID дефолтных аудио-endpoint'ов Windows (вывод, ввод) через COM
    IMMDeviceEnumerator. Нужен потому, что PortAudio смену дефолта не видит:
    его список устройств обновляется только «холодной» инициализацией, а у
    живого инстанса заморожен. Любая ошибка COM переводит объект в сломанное
    состояние: ids() → None, вотчдог остаётся с детекцией по смерти стрима."""

    _CLSID_ENUM = "{BCDE0395-E52F-467C-8E3D-C4579291692E}"
    _IID_ENUM = "{A95664D2-9614-4F35-A746-DE8DB63617E6}"
    _RPC_E_CHANGED_MODE = -2147417850

    def __init__(self) -> None:
        self._enum = None
        self._uninit = False
        try:
            hr = ctypes.windll.ole32.CoInitializeEx(None, 0x2)  # APARTMENTTHREADED
            if hr in (0, 1):  # S_OK / S_FALSE — CoUninitialize за нами
                self._uninit = True
            elif hr != self._RPC_E_CHANGED_MODE:  # иной режим в потоке — тоже ок
                return
            enum = ctypes.c_void_p()
            hr = ctypes.windll.ole32.CoCreateInstance(
                self._guid(self._CLSID_ENUM), None, 1,  # CLSCTX_INPROC_SERVER
                self._guid(self._IID_ENUM), ctypes.byref(enum),
            )
            if hr == 0:
                self._enum = enum
        except Exception:
            self._enum = None

    @staticmethod
    def _guid(s: str):
        buf = (ctypes.c_ubyte * 16)()
        ctypes.windll.ole32.CLSIDFromString(s, buf)
        return buf

    @staticmethod
    def _method(obj, index: int, *argtypes):
        proto = ctypes.WINFUNCTYPE(ctypes.c_long, ctypes.c_void_p, *argtypes)
        vtbl = ctypes.cast(
            obj, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))
        ).contents
        return proto(vtbl[index])

    def _default_id(self, flow: int) -> "str | None":
        dev = ctypes.c_void_p()
        get_default = self._method(  # IMMDeviceEnumerator::GetDefaultAudioEndpoint
            self._enum, 4, ctypes.c_int, ctypes.c_int, ctypes.POINTER(ctypes.c_void_p)
        )
        if get_default(self._enum, flow, 1, ctypes.byref(dev)) != 0 or not dev:
            return None  # устройства этой роли сейчас нет (eMultimedia)
        try:
            pstr = ctypes.c_wchar_p()
            get_id = self._method(dev, 5, ctypes.POINTER(ctypes.c_wchar_p))
            if get_id(dev, ctypes.byref(pstr)) != 0:  # IMMDevice::GetId
                return None
            device_id = pstr.value
            ctypes.windll.ole32.CoTaskMemFree(pstr)
            return device_id
        finally:
            self._method(dev, 2)(dev)  # IUnknown::Release

    def ids(self) -> "tuple | None":
        """(render_id | None, capture_id | None) или None, если COM недоступен."""
        if self._enum is None:
            return None
        try:
            return (self._default_id(0), self._default_id(1))  # eRender, eCapture
        except Exception:
            self._enum = None
            return None

    def close(self) -> None:
        try:
            if self._enum is not None:
                self._method(self._enum, 2)(self._enum)
            if self._uninit:
                ctypes.windll.ole32.CoUninitialize()
        except Exception:
            pass
        self._enum = None


class _MacEndpoints:
    """macOS: устройство ввода по умолчанию — от помощника `meet-audiotap
    --watch-devices` (`mac_audio.DeviceWatcher`), как COM на Windows: PortAudio
    смену увидит только после переоткрытия, а заметить её должен кто-то другой.

    ids() → (None, UID устройства ввода по умолчанию): вывод не отслеживается
    (системный звук пишет помощник ScreenCaptureKit), устройство пропало
    (`alive` false) или его нет — None, как «устройства этой роли нет». Следить
    нечем (помощника нет, прежний, замолчал) — ids() None: дорожка, как раньше,
    переоткрывается по смерти потока."""

    def __init__(self) -> None:
        from meet import mac_audio

        self.watcher = mac_audio.DeviceWatcher()
        self.watcher.start()

    def snapshot(self) -> "dict | None":
        """Последний снимок устройств ввода (`audiotap.parse_devices`) или None."""
        return self.watcher.snapshot

    def ids(self) -> "tuple | None":
        snap = self.watcher.snapshot
        if snap is None:
            return None
        default = snap["default"]
        return (None, default["uid"] if default and default["alive"] else None)

    def close(self) -> None:
        self.watcher.close()


class _Track:
    """Дорожка записи, переживающая смену аудио-устройства (BT-наушники ушли
    к телефону при звонке и вернулись — типичный сценарий обрыва).

    ffmpeg-энкодер один на всю запись: вход зафиксирован форматом первого
    устройства (rate и ≤2 канала); звук другого устройства приводится к нему
    в callback (_make_converter), а пауза между устройствами и периоды без
    данных заполняются тишиной по стенным часам — таймлайны sys/mic не
    разъезжаются, и слияние дорожек при транскрибации (interleave по
    абсолютным таймкодам) остаётся корректным."""

    def __init__(self, fname: str, pick_device, role: int, out_dir: Path,
                 log, bus=None, pcm_tap=None) -> None:
        self.fname = fname
        # Отвод звука (`meet.pcm_tap.TapHub`) для ассистента, включённого
        # посреди записи: получает те же байты, что ffmpeg, и доливку тишины.
        self.pcm_tap = pcm_tap
        self.pick = pick_device  # PyAudio -> device info (или исключение)
        self.role = role  # индекс в _DefaultEndpoints.ids(): 0 вывод, 1 ввод
        self.path = out_dir / fname
        self.log = log  # журнал записи (_RecordLog)
        self.bus = bus if bus is not None else events.EventBus()
        self.level = 0.0  # пик с прошлого опроса, см. take_level()
        self.stream = None
        self.device_name = None
        self.src_rate = None
        self.src_channels = None
        self.writer = None
        self.rate = None  # канонический формат = у первого устройства
        self.channels = None
        self.bytes_written = 0  # канонических байт ушло в ffmpeg
        self.started = 0.0
        self._lock = threading.Lock()  # callback против паддинга из вотчдога
        self._waiting = False
        self._stalled = False
        # macOS: звук собеседников не пишется — запись идёт только с
        # микрофона, дорожка — тишина. `missing_reason` — почему (KIND_* из
        # meet.audiotap): от него зависит, как сессия пытается его вернуть.
        self.missing = False
        self.missing_reason: "str | None" = None
        # macOS: дорожка пишет системный звук через помощник (не PortAudio) —
        # её перезапускает сессия отдельно, не трогая микрофон.
        self.is_tap = False
        # Последняя причина неудачного (пере)открытия — для решения сессии.
        self.last_error: "Exception | None" = None
        # Звук собеседников уже был в этой записи (для пометки "partial").
        self.had_audio = False
        # Дорожка сейчас пишет с системного вместо выбранного: сообщаем при
        # каждом переходе туда и обратно, а не на каждом переоткрытии.
        self._in_fallback = False
        # Микрофон: сколько байт подряд пришло ровными нулями (callback),
        # приходил ли в этой сессии ненулевой звук и сообщено ли об этом отрезке.
        self._zero_bytes = 0
        self._had_nonzero_mic = False
        self._mic_silent = False
        # Последний вызов потока (монотонные часы): на macOS микрофон без
        # вызовов дольше MAC_MIC_DEAD_S считается умершим (`alive`).
        self.last_callback = 0.0
        self._dead_noted = False
        # Микрофон Bluetooth-наушников, вместо которого пишется встроенный
        # (`_Picker.bluetooth`): о каждом переходе — строка журнала.
        self._bluetooth: "str | None" = None

    @property
    def follows_default(self) -> bool:
        """Следит ли дорожка за системным устройством своей роли. Закреплённая
        (и найденная) — нет: смена системного её не касается."""
        return not getattr(self.pick, "pinned", False)

    def first_open(self, p, t0: float | None = None) -> None:
        """Первый запуск: устройство обязано существовать (иначе исключение).

        `t0` — общий ноль сессии (момент начала записи, `_Session.start`): обе
        дорожки считают время от него, поэтому медленное открытие устройства
        одной не сдвигает её относительно другой. Без него — «сейчас».

        macOS: системный звук не открылся (помощник ScreenCaptureKit отказал)
        — запись не отменяется: дорожка собеседников пишет тишину, микрофон —
        как обычно, в окне — плашка (`record.system_audio`), в meta.json —
        `system_audio: "missing"` и причина. Как вернуть звук, решает сессия
        по причине (`_Session._tick_tap`)."""
        try:
            dev = self.pick(p)
        except Exception as e:
            if not self._tap_failure(e):
                raise
            from meet import mac_audio

            dev = mac_audio.tap_device()
            self.is_tap = True
            self._start_writer(dev, t0)
            self._mark_missing(e)
            return
        self._start_writer(dev, t0)
        try:
            self._open(p, dev)
        except Exception as e:
            if not self._tap_failure(e):
                raise
            self._mark_missing(e)
            return
        self._note_fallback()

    def _start_writer(self, dev, t0: float | None = None) -> None:
        self.rate = int(dev["defaultSampleRate"])
        self.channels = min(2, max(1, int(dev["maxInputChannels"])))
        self.writer = OpusWriter(self.path, self.channels, self.rate)
        self.started = _clock() if t0 is None else t0
        if self.pcm_tap is not None:
            try:
                self.pcm_tap.configure(self.role, self.fname, self.rate, self.channels)
            except Exception:
                pass  # отвод — не повод не писать

    def _to_tap(self, data: bytes, pad: bool) -> None:
        """Копия того, что ушло в файл, — отводу (под локом дорожки, до
        прибавки `bytes_written`: позиция — начало этих данных). TapHub.push
        не ждёт и не бросает; страховка — чтобы сбой отвода никогда не дошёл
        до callback'а (там исключение остановило бы стрим)."""
        if self.pcm_tap is not None:
            try:
                self.pcm_tap.push(self.role, data, self.bytes_written, pad)
            except Exception:
                pass

    def _tap_failure(self, error) -> bool:
        """Отказ помощника системного звука на macOS (а не сбой устройства)."""
        if not _MAC or self.role != 0:
            return False
        from meet import audiotap

        return isinstance(error, audiotap.TapError)

    def _mark_missing(self, error) -> None:
        """Звука собеседников нет (по причине `error.kind`): плашка в окне и
        пометка в meta.json. Повторный вызов с той же причиной — тихий."""
        from meet import audiotap

        reason = getattr(error, "kind", None) or audiotap.KIND_FAILED
        if self.missing and self.missing_reason == reason:
            return
        self.missing, self.missing_reason = True, reason
        self._waiting = True
        self.device_name = None
        notice = {
            audiotap.KIND_PERMISSION: audiotap.SYSTEM_AUDIO_MISSING,
            audiotap.KIND_FAILED: audiotap.FAILED_NOTICE,
        }.get(reason) or getattr(error, "notice", None) or str(error)
        self._log(f"звук собеседников не записывается — пишу только микрофон: {notice}")
        detail = getattr(error, "notice", None)
        if detail and detail != notice:
            self._log(detail)
        self.bus.emit(events.RECORD_SYSTEM_AUDIO, track=self.fname, state="missing",
                      notice=notice, reason=reason,
                      permission=reason == audiotap.KIND_PERMISSION)
        self._write_meta("partial" if self.had_audio else "missing", reason)

    def _write_meta(self, state: str, reason: "str | None" = None) -> None:
        """Пометка в meta.json записи: карточка объясняет, почему нет звука
        собеседников (`system_audio_reason`). Сбой — только строка в журнал:
        запись важнее."""
        try:
            from meet import library

            updates = {"system_audio": state}
            if reason:
                updates["system_audio_reason"] = reason
            library.write_meta(self.path.parent, updates)
        except Exception as e:
            self._log(f"meta.json не обновлён: {e!r}")

    def reopen(self, p) -> bool:
        """Открыть дорожку заново после перезапуска; неудача — ждать дальше."""
        try:
            dev = self.pick(p)
            self._open(p, dev)
        except Exception as e:
            self.last_error = e
            if not self._waiting:
                self._waiting = True
                self._log("устройство недоступно — жду (пауза уйдёт в тишину)")
                # macOS: помощник системного звука объясняет, почему (нет
                # разрешения «Запись экрана», старая macOS).
                notice = getattr(e, "notice", None)
                if notice:
                    self._log(notice)
                self.bus.emit(events.RECORD_WAITING, track=self.fname)
            return False
        self._waiting = False
        self.last_error = None
        if self.missing:
            # Разрешение дали (или помощник ожил) посреди встречи: дальше
            # звук собеседников есть, в meta.json — «записан не с начала».
            self.missing = False
            self.bus.emit(events.RECORD_SYSTEM_AUDIO, track=self.fname, state="restored")
            self._write_meta("partial")
            self.missing_reason = None
        self._note_fallback()
        self._log(
            f"запись возобновлена: {self.device_name} "
            f"({self.src_rate} Hz, {self.src_channels} ch)"
        )
        self.bus.emit(
            events.RECORD_DEVICE, track=self.fname, device=self.device_name,
            rate=self.src_rate, channels=self.src_channels, resumed=True,
        )
        return True

    def _note_bluetooth(self) -> None:
        """macOS: вместо микрофона Bluetooth-наушников пишется встроенный —
        строка журнала; снова как в системе — тоже. Только на переходах."""
        bluetooth = getattr(self.pick, "bluetooth", None)
        if bluetooth == self._bluetooth:
            return
        self._bluetooth = bluetooth
        if bluetooth:
            self.log(bluetooth_text(bluetooth, self.device_name))
        else:
            self.log(f"Микрофон снова как в системе: {self.device_name}")

    def _note_fallback(self) -> None:
        """Выбранного в настройках устройства нет — пишем с системного; оно
        вернулось — снова с него. Каждый переход — строка журнала и событие
        для UI (`record.device_fallback` / `record.device_pinned`)."""
        self._note_bluetooth()
        fallback = bool(getattr(self.pick, "fallback", False))
        if fallback == self._in_fallback:
            return
        self._in_fallback = fallback
        kind, wanted = self.pick.kind, self.pick.wanted
        reason = getattr(self.pick, "reason", None) or FALLBACK_MISSING
        if fallback:
            self.log(fallback_text(kind, wanted, reason))
            self.bus.emit(events.RECORD_DEVICE_FALLBACK, track=self.fname, role=kind, wanted=wanted,
                          device=self.device_name, reason=reason)
        else:
            self.log(restored_text(kind, wanted))
            self.bus.emit(events.RECORD_DEVICE_PINNED, track=self.fname, role=kind, wanted=wanted,
                          device=self.device_name)

    def alive(self) -> bool:
        """Поток жив. macOS, микрофон: ещё и вызовы были не дольше
        MAC_MIC_DEAD_S назад (см. там); вне macOS живой поток без вызовов —
        штатная тишина (loopback без звука в системе)."""
        if self.stream is None:
            return False
        try:
            active = self.stream.is_active()
        except Exception:
            return False
        if active and _MAC and self.role == 1:
            quiet = time.monotonic() - self.last_callback
            if quiet > MAC_MIC_DEAD_S:
                if not self._dead_noted:
                    self._dead_noted = True
                    self._log(f"микрофон не отдаёт звук ~{quiet:.0f} с — "
                              "считаю поток умершим, переоткрываю")
                return False
        return active

    def tick_pad(self) -> None:
        """Файл держится у стенных часов даже без переоткрытий: живой, но
        молчащий стрим (loopback без системного звука, заглохший микрофон)
        и ожидание устройства доливаются тишиной — реплики после простоя
        не уезжают, а внезапная смерть процесса не оставляет файл короче."""
        if self.writer is None:
            return
        frame = 2 * self.channels
        gap = (time.monotonic() - self.started) - self.bytes_written / (
            frame * self.rate
        )
        if gap <= TICK_PAD_S:
            return
        if not self._stalled:
            self._stalled = True
            self._log(f"нет данных ~{gap:.0f} с — дополняю тишиной")
            self.bus.emit(
                events.RECORD_SILENCE, track=self.fname, gap_s=round(gap, 1)
            )
        self._pad_silence()

    def check_mic_silent(self) -> None:
        """Такт вотчдога: микрофон отдаёт ровные нули дольше порога —
        строка журнала и `record.mic_silent` (state "silent"), один раз на
        отрезок; ожил — "restored". Пока в сессии ещё не было живого звука,
        порог — MIC_SILENT_S (3 с: быстро ловит запрет «Микрофон» на macOS);
        если звук уже был, короткие паузы шумодава/Voice Isolation не дёргают
        предупреждение — порог MIC_SILENT_AFTER_SOUND_S (30 с)."""
        if self.role != 1 or not self.rate:
            return
        silent_s = self._zero_bytes / (2 * self.channels * self.rate)
        limit = MIC_SILENT_AFTER_SOUND_S if self._had_nonzero_mic else MIC_SILENT_S
        if not self._mic_silent and silent_s > limit:
            self._mic_silent = True
            reason = (
                "возможно, микрофон выключен"
                if self._had_nonzero_mic
                else "нет разрешения «Микрофон» или микрофон выключен"
            )
            self._log(f"микрофон отдаёт ровные нули ~{silent_s:.0f} с — его не слышно ({reason})")
            self.bus.emit(events.RECORD_MIC_SILENT, track=self.fname, state="silent",
                          silent_s=round(silent_s, 1))
        elif self._mic_silent and self._zero_bytes == 0:
            self._mic_silent = False
            self._log("микрофон снова слышно")
            self.bus.emit(events.RECORD_MIC_SILENT, track=self.fname, state="restored")

    def take_level(self) -> float:
        """Пик уровня с прошлого опроса — и сброс.

        Пишет аудио-callback, читает поток вотчдога; обе операции атомарны в
        CPython, а лок здесь стоил бы дороже, чем неточность в один буфер на
        границе опроса. Пик, а не мгновенное значение: при опросе дважды в
        секунду мгновенный отсчёт пропускал бы речь между тактами."""
        level, self.level = self.level, 0.0
        return level

    def close_stream(self) -> None:
        stream, self.stream = self.stream, None
        if stream is None:
            return
        try:
            stream.stop_stream()
        except Exception:
            pass  # стрим на пропавшем устройстве может не остановиться штатно
        try:
            stream.close()
        except Exception:
            pass

    def close(self, until: float | None = None) -> None:
        """`until` — момент «Стоп» (монотонные часы): хвост тишины — до него, даже
        если поток записи добрался до закрытия позже (нагруженная машина)."""
        self.close_stream()
        if self.writer is not None:
            try:
                self._pad_silence(until)  # хвост до момента остановки
            finally:
                self.writer.close()  # ffmpeg финализируется даже при сбое паддинга

    def _open(self, p, dev) -> None:
        if dev.get("process_loopback"):
            try:
                self._open_process_loopback(dev)
                return
            except Exception as e:
                # Не вышло исключить звук Meet — пишем, как раньше, весь системный звук.
                self._log(f"системный звук без Meet недоступен ({e}) — пишу весь системный звук")
                dev = _find_loopback(p)
        if _MAC and self.role == 0:
            from meet import mac_audio

            self.is_tap = int(dev["index"]) == mac_audio.TAP_INDEX
        src_rate = int(dev["defaultSampleRate"])
        src_ch = max(1, int(dev["maxInputChannels"]))
        cb = self._callback(_make_converter(src_rate, src_ch, self.rate, self.channels),
                            pyaudio.paContinue, pyaudio.paAbort)

        # start=False: тишина дописывается ДО старта стрима, иначе латентность
        # переоткрытия (энумерация устройств ~0.5 с) выпадала бы из таймлайна.
        stream = p.open(
            format=pyaudio.paInt16,
            channels=src_ch,
            rate=src_rate,
            input=True,
            input_device_index=int(dev["index"]),
            frames_per_buffer=1024,
            stream_callback=cb,
            start=False,
        )
        # Помощник системного звука на macOS (TapStream) стартует медленно
        # (рукопожатие до 10 с): это время доливается его крючком перед первыми
        # данными. У потока PortAudio крючка нет — он стартует быстро.
        if hasattr(stream, "before_data"):
            stream.before_data = self._pad_silence
        self._pad_silence()
        # Отсчёт «без вызовов» — с открытия потока.
        self.last_callback = time.monotonic()
        self._dead_noted = False
        stream.start_stream()
        self.device_name = dev["name"]
        self.src_rate, self.src_channels = src_rate, src_ch
        self.had_audio = True
        self.stream = stream  # последним: до этой строки дорожка «не открыта»

    def _callback(self, convert, cont: int, abort: int):
        """Аудио-callback дорожки: привести к формату записи, дописать, уровень;
        сбой — `abort` (стрим переоткроется).

        Перед буфером доливается дефицит больше CAPTURE_PAD_S относительно
        момента захвата буфера (`_captured_at`): звук после тишины встаёт на
        своё место, а пачка запоздавших буферов с ранними моментами захвата
        тишины не получает. Без годного момента захвата — без долива здесь
        (паузу догонит такт вотчдога)."""
        def cb(in_data, frame_count, time_info, status):
            try:
                now = time.monotonic()
                self.last_callback = now
                captured = _captured_at(time_info, now)
                data = convert(in_data)
                if captured is not None:
                    self._pad_silence(captured, over=CAPTURE_PAD_S)
                with self._lock:
                    self.writer.write(data)
                    self._to_tap(data, False)
                    self.bytes_written += len(data)
                self._stalled = False
                if self.role == 1:
                    # Ровные нули: bytes.count — в C, без копии.
                    if data and data.count(0) == len(data):
                        self._zero_bytes += len(data)
                    else:
                        self._zero_bytes = 0
                        if data:
                            self._had_nonzero_mic = True
                peak = _peak(data)
                if peak > self.level:
                    self.level = peak
            except Exception as e:
                self._log(f"ошибка в аудио-callback: {e!r} — стрим будет переоткрыт")
                return (None, abort)
            return (None, cont)
        return cb

    def _open_process_loopback(self, dev) -> None:
        """Системный звук без дерева процессов оболочки Meet (0.5): тот же callback,
        поток — `ProcessLoopbackStream`; сбой активации — исключение (у вызывающего —
        прежний loopback)."""
        from meet import process_loopback as pl

        cb = self._callback(_make_converter(pl.RATE, pl.CHANNELS, self.rate, self.channels),
                            pl.PA_CONTINUE, pl.PA_ABORT)

        stream = pl.ProcessLoopbackStream(cb, pl.exclude_pid() or 0)
        stream.before_data = self._pad_silence  # время активации — тишиной перед звуком
        self._pad_silence()
        stream.start_stream()
        self.device_name = dev["name"]
        self.src_rate, self.src_channels = pl.RATE, pl.CHANNELS
        self.had_audio = True
        self.stream = stream

    def _pad_silence(self, until: float | None = None, over: float = MIN_GAP_S) -> None:
        """Дописать тишину до стенных часов (или до `until`, если он раньше), если
        дефицит больше `over`; начав — до остатка не больше MIN_GAP_S. Кусками
        ≤PAD_CHUNK_S, замок — на кусок: пауза может быть длинной (сон машины), а
        callback возобновиться посреди долива — дефицит пересчитывается на
        каждом куске, и звук не ждёт, пока допишется вся пауза."""
        frame = 2 * self.channels
        chunk = max(1, int(PAD_CHUNK_S * self.rate))
        while True:
            with self._lock:
                written_s = self.bytes_written / (frame * self.rate)
                now = time.monotonic() if until is None else min(until, time.monotonic())
                gap = (now - self.started) - written_s
                if gap <= over:
                    return
                over = MIN_GAP_S
                n = min(int(gap * self.rate), chunk)
                pad = b"\x00" * (n * frame)
                self.writer.write(pad)
                self._to_tap(pad, True)
                self.bytes_written += len(pad)

    def _log(self, msg: str) -> None:
        self.log(f"{self.fname}: {msg}")


def _captured_at(time_info, now: float) -> "float | None":
    """Момент захвата буфера в часах `time.monotonic()` по `time_info` callback'а.

    Часы потока у PortAudio свои (на Windows — QPC, а `time.monotonic()` —
    GetTickCount64), поэтому берётся только возраст буфера: `current_time −
    input_buffer_adc_time`, и он вычитается из «сейчас». pyaudiowpatch отдаёт
    словарь, sounddevice — структуру с полями PortAudio; свои потоки
    (`TapStream`, `ProcessLoopbackStream`) — словарь со счётчиком кадров.
    Поле не заполнено или возраст негодный — None."""
    if time_info is None:
        return None
    try:
        if isinstance(time_info, dict):
            adc, cur = time_info["input_buffer_adc_time"], time_info["current_time"]
        else:
            adc, cur = time_info.inputBufferAdcTime, time_info.currentTime
        adc, cur = float(adc), float(cur)
    except Exception:
        return None
    age = cur - adc
    if not adc or not -0.1 <= age <= CAPTURE_MAX_AGE_S:
        return None
    return now - max(age, 0.0)


def _default_mic(p: "pyaudio.PyAudio") -> dict:
    if _MAC:
        from meet import mac_audio

        return mac_audio.default_mic(p)
    wasapi = p.get_host_api_info_by_type(pyaudio.paWASAPI)
    return p.get_device_info_by_index(wasapi["defaultInputDevice"])


def _find_loopback(p: "pyaudio.PyAudio") -> dict:
    """Loopback-устройство для текущего устройства вывода (то, что слышно в
    наушниках). На macOS — системный звук через помощник ScreenCaptureKit."""
    if _MAC:
        from meet import mac_audio

        return mac_audio.system_audio(p)
    wasapi = p.get_host_api_info_by_type(pyaudio.paWASAPI)
    speakers = p.get_device_info_by_index(wasapi["defaultOutputDevice"])
    if speakers.get("isLoopbackDevice"):
        return speakers
    lb = _loopback_for(p, speakers["name"], loose=True)
    if lb is None:
        raise RuntimeError(f"Не найден loopback для устройства: {speakers['name']}")
    return lb


def _loopback_for(p: "pyaudio.PyAudio", name: str,
                  loose: bool = False) -> "dict | None":
    """Loopback устройства вывода `name`. У pyaudiowpatch он называется
    «<имя> [Loopback]». `loose` — ещё и по вхождению имени (так всегда искали
    loopback системного вывода); выбранное пользователем — только точно, иначе
    «Наушники» нашлись бы в «Наушники 2». На macOS выбранное «устройство
    вывода» — устройство ввода вроде BlackHole (или системный звук)."""
    if _MAC:
        from meet import mac_audio

        return mac_audio.find_input(p, name)
    loopbacks = list(p.get_loopback_device_info_generator())
    suffix = " [Loopback]"
    found = _match(loopbacks, name, key=lambda lb: lb["name"].removesuffix(suffix))
    if found is not None:
        return found
    if loose:
        for lb in loopbacks:
            if name in lb["name"]:
                return lb
    return None


def _wasapi_devices(p: "pyaudio.PyAudio") -> tuple[dict, list[dict]]:
    """(host API WASAPI, его устройства). Битый индекс пропускаем: список
    меняется на ходу, а одно странное устройство не должно ломать остальные."""
    wasapi = p.get_host_api_info_by_type(pyaudio.paWASAPI)
    found = []
    for i in range(p.get_device_count()):
        try:
            dev = p.get_device_info_by_index(i)
        except Exception:
            continue
        if dev.get("hostApi") == wasapi.get("index"):
            found.append(dev)
    return wasapi, found


# Windows нумерует повторно подключённое устройство внутри скобок:
# «Микрофон (2- PD100U)» — тот же «Микрофон (PD100U)».
_INSTANCE_NO = re.compile(r"\(\d+- ")


def _same_device(a: str) -> str:
    """Имя без номера экземпляра — для терпимого сравнения."""
    return _INSTANCE_NO.sub("(", a)


def _match(candidates: list[dict], name: str, key=lambda d: d["name"]) -> "dict | None":
    """Сначала точное имя, потом — без номера экземпляра Windows."""
    for dev in candidates:
        if key(dev) == name:
            return dev
    tolerant = _same_device(name)
    for dev in candidates:
        if _same_device(key(dev)) == tolerant:
            return dev
    return None


def _find_mic(p: "pyaudio.PyAudio", name: str) -> "dict | None":
    """Микрофон WASAPI с этим именем (loopback'и — не микрофоны)."""
    if _MAC:
        from meet import mac_audio

        found = mac_audio.find_input(p, name)
        return None if found is None or found.get("isLoopbackDevice") else found
    _, devices = _wasapi_devices(p)
    mics = [dev for dev in devices
            if int(dev.get("maxInputChannels", 0)) > 0 and not dev.get("isLoopbackDevice")]
    return _match(mics, name)


def _default_name(p, wasapi: dict, key: str) -> "str | None":
    try:
        return p.get_device_info_by_index(wasapi[key])["name"]
    except Exception:
        return None  # устройства этой роли сейчас нет


def list_devices(p: "pyaudio.PyAudio") -> dict:
    """Микрофоны и устройства вывода WASAPI для выбора в настройках:
    {"inputs": [{name, default}], "outputs": [{name, default}]}.

    IMPORTANT: PortAudio — только в процессе записи или в подпроцессе
    (`meet.devices_probe`), никогда в потоках HTTP-сервера резидента."""
    if _MAC:
        from meet import mac_audio

        return mac_audio.list_devices(p)
    wasapi, devices = _wasapi_devices(p)

    def collect(channels_key: str, default_key: str) -> list[dict]:
        default = _default_name(p, wasapi, default_key)
        names: list[str] = []
        for dev in devices:
            if dev.get("isLoopbackDevice") or int(dev.get(channels_key, 0)) <= 0:
                continue
            if dev["name"] not in names:
                names.append(dev["name"])
        if default and default not in names:
            names.insert(0, default)
        return [{"name": n, "default": n == default} for n in names]

    return {
        "inputs": collect("maxInputChannels", "defaultInputDevice"),
        "outputs": collect("maxOutputChannels", "defaultOutputDevice"),
    }


# Что искать по имени и что брать, если не нашлось. "output" — устройство
# вывода, записываемое через его loopback (звук собеседников).
_FIND = {"mic": lambda p, name: _find_mic(p, name),
         "output": lambda p, name: _loopback_for(p, name)}
_SYSTEM = {"mic": lambda p: _default_mic(p), "output": lambda p: _system_output(p)}


def _system_output(p: "pyaudio.PyAudio") -> dict:
    """Системный звук: на Windows 10 2004+ под оболочкой Meet — без звука самого Meet
    (`meet.process_loopback`, 0.5), иначе — loopback устройства вывода по умолчанию."""
    if not _MAC:
        from meet import process_loopback

        dev = process_loopback.pseudo_device()
        if dev is not None:
            return dev
    return _find_loopback(p)


def resolve_device(p: "pyaudio.PyAudio", kind: str, wanted: "str | None") -> tuple[dict, bool]:
    """Устройство для дорожки: выбранное в настройках по имени (индексы
    PortAudio меняются от запуска к запуску) или системное. Второй элемент —
    True, если выбранное не нашлось и взято системное."""
    if wanted:
        dev = _FIND[kind](p, wanted)
        if dev is not None:
            return dev, False
        return _SYSTEM[kind](p), True
    return _SYSTEM[kind](p), False


# Почему дорожка пишет не с выбранного устройства (`record.device_fallback`, `reason`).
FALLBACK_MISSING = "missing"
# 0.6.1: «звук собеседников» — тот же микрофон, что у дорожки голоса (на Mac в списке
# есть все устройства ввода ради BlackHole, и выбирают свои наушники с микрофоном).
FALLBACK_SAME_AS_MIC = "same_as_mic"


def _mic_in_use(p: "pyaudio.PyAudio", wanted: "str | None") -> "dict | None":
    """Микрофон, с которого пишет дорожка голоса: выбранный, а нет его — системный."""
    try:
        return (_find_mic(p, wanted) if wanted else None) or _default_mic(p)
    except Exception:
        return None


def _is_mic(dev: dict, mic: "dict | None") -> bool:
    """Устройство — тот самый микрофон (loopback'и Windows — никогда)."""
    return (mic is not None and not dev.get("isLoopbackDevice")
            and _same_device(dev["name"]) == _same_device(mic["name"]))


def bluetooth_text(bluetooth: str, builtin: "str | None") -> str:
    """Строка журнала: вместо микрофона Bluetooth-наушников — встроенный."""
    return (f"Системный микрофон — Bluetooth-наушники {bluetooth}: программа звонка "
            f"их микрофон не слушает, пишу встроенный {builtin} (иначе звук "
            "собеседников в наушниках стал бы хуже)")


def restored_text(kind: str, wanted: str) -> str:
    if kind == "mic":
        return f"Выбранный микрофон {wanted} снова доступен — запись идёт с него"
    return f"Выбранное устройство вывода {wanted} снова доступно — запись идёт с него"


def fallback_text(kind: str, wanted: str, reason: str = FALLBACK_MISSING) -> str:
    if reason == FALLBACK_SAME_AS_MIC:
        return (f"Выбранный источник звука собеседников {wanted} — тот же микрофон, "
                "что пишет ваш голос; записываю системный звук")
    if kind == "mic":
        return f"Выбранный микрофон {wanted} не найден — запись идёт с системного"
    return (f"Выбранное устройство вывода {wanted} не найдено — "
            "запись идёт с системного")


_NO_MIC = object()  # _Picker не дорожки собеседников: про микрофон не знает


class _Picker:
    """`pick` дорожки: разрешает устройство на каждое (пере)открытие.
    None — системное (дорожка следует за дефолтом Windows и переживает его
    смену); имя — выбранное, а если его нет — системное с пометкой fallback."""

    def __init__(self, kind: str, wanted: "str | None", mic: "str | None | object" = _NO_MIC,
                 substitute=None) -> None:
        self.kind = kind
        self.wanted = wanted or None
        # Дорожка собеседников: какой микрофон у дорожки голоса (None — системный).
        self.mic = mic
        self.fallback = False
        self.reason: "str | None" = None
        # macOS, микрофон «как в системе»: (p, устройство) → другое устройство
        # или None (`_Session._instead_of_bluetooth`); подменённое — `bluetooth`.
        self.substitute = substitute
        self.bluetooth: "str | None" = None

    @property
    def pinned(self) -> bool:
        return bool(self.wanted) and not self.fallback

    def __call__(self, p) -> dict:
        dev, self.fallback = resolve_device(p, self.kind, self.wanted)
        self.reason = FALLBACK_MISSING if self.fallback else None
        if (self.kind == "output" and self.wanted and not self.fallback and self.mic is not _NO_MIC
                and _is_mic(dev, _mic_in_use(p, self.mic))):
            dev, self.fallback, self.reason = _SYSTEM["output"](p), True, FALLBACK_SAME_AS_MIC
        self.bluetooth = None
        if self.kind == "mic" and self.substitute is not None and not self.pinned:
            other = self.substitute(p, dev)
            if other is not None:
                self.bluetooth, dev = dev["name"], other
        return dev


class _Session:
    """Обе дорожки и единственный PyAudio-инстанс. Инстанс один принципиально:
    список устройств PortAudio обновляется только «холодной» инициализацией
    (пока жив любой инстанс, новые получают старый список — Pa_Initialize
    считает ссылки), поэтому перезапуск всегда полный: закрыть оба стрима →
    terminate → свежий PyAudio → переоткрыть дорожки."""

    def __init__(self, out_dir: Path, bus=None, mic_device: "str | None" = None,
                 output_device: "str | None" = None, pcm_tap=None,
                 skip_bluetooth_mic: bool = True, mac_capture: "str | None" = None) -> None:
        self.p = None
        self.pcm_tap = pcm_tap
        self.out_dir = out_dir
        self.bus = bus if bus is not None else events.EventBus()
        self.log = _RecordLog(out_dir, self.bus)
        # macOS: чем помощник пишет системный звук (`recording.mac_capture`):
        # process tap — только на macOS 14.4+, иначе ScreenCaptureKit.
        self.mac_capture = mac_capture
        self.tap_source = None
        if _MAC:
            from meet import audiotap

            self.tap_source = audiotap.effective_source(mac_capture)
        self.endpoints = _MacEndpoints() if _MAC else _DefaultEndpoints()
        self.ids = None  # ID дефолтных endpoint'ов на момент последнего запуска
        self.last_restart = 0.0
        self.retry_wait = RETRY_S  # растёт при безуспешных ретраях (backoff)
        # macOS, системный звук: свой backoff перезапусков помощника и
        # расписание вопросов `--preflight` (см. _tick_tap).
        self.tap_backoff = TAP_RETRY_MIN_S
        self.tap_next = 0.0
        self.tap_since = 0.0
        self.preflight_next = 0.0
        # Стенное время конца прошлого такта вотчдога (см. tick).
        self.last_wall: float | None = None
        self.tracks = (
            _Track("sys.opus", _Picker("output", output_device, mic=mic_device), 0, out_dir,
                   self.log, self.bus, pcm_tap),
            _Track("mic.opus", _Picker("mic", mic_device, substitute=(
                       self._instead_of_bluetooth if _MAC and skip_bluetooth_mic else None)),
                   1, out_dir, self.log, self.bus, pcm_tap),
        )

    def _instead_of_bluetooth(self, p, dev) -> "dict | None":
        """macOS («Не брать микрофон Bluetooth-наушников»): системный микрофон —
        наушники, которые программа звонка не слушает, — встроенный микрофон
        PortAudio (`mac_audio.bluetooth_substitute`); иначе None."""
        from meet import audiotap, mac_audio

        name = mac_audio.bluetooth_substitute(self.endpoints.snapshot(), dev["name"],
                                              audiotap.mic_users)
        return _find_mic(p, name) if name else None

    def _log_tap_source(self) -> None:
        """macOS: строка в журнал, если выбран process tap, — пишет ли им запись."""
        from meet import audiotap

        if not _MAC or self.mac_capture != audiotap.SOURCE_PROCESS_TAP:
            return
        if self.tap_source == audiotap.SOURCE_PROCESS_TAP:
            self.log("системный звук — process tap (без «Записи экрана»)")
        else:
            self.log("process tap здесь недоступен (нужна macOS 14.4+) — системный звук через "
                     "ScreenCaptureKit")

    def _new_audio(self):
        """Свежий PyAudio; на macOS — с журналом записи для помощника
        системного звука (его stderr и «завис — перезапускаю»)."""
        p = pyaudio.PyAudio()
        if _MAC:
            p.log = self.log
            p.tap_source = self.tap_source
        return p

    def start(self) -> None:
        self.log(f"запись начата {datetime.now():%Y-%m-%d}, pid {os.getpid()}")
        self._log_tap_source()
        if self.pcm_tap is not None:
            try:
                # Сторона записи этой сессии: поток прошлой записи, если он
                # ещё дописывает дорожки, в отвод новой не попадёт.
                feed = self.pcm_tap.begin(len(self.tracks))
            except Exception as e:
                feed = None
                self.log(f"отвод звука: {e!r}")
            self.pcm_tap = feed
            for t in self.tracks:
                t.pcm_tap = feed
        self.p = self._new_audio()
        self.ids = self.endpoints.ids()
        if self.ids is None and not _MAC:
            self.log("COM недоступен — смену дефолтного устройства не отслеживаю")
        # Общий ноль: обе дорожки считают время от одного момента, даже если
        # устройство второй открывается заметно позже первой.
        t0 = _clock()
        for t in self.tracks:
            t.first_open(self.p, t0)
            self.log(
                f"{t.fname}: {t.device_name} "
                f"({t.src_rate} Hz, {t.src_channels} ch)"
            )
        self._mark_aligned()
        now = time.monotonic()
        self.tap_since = now
        tap = self.tracks[0]
        if tap.is_tap and tap.missing:
            self._schedule_tap(tap, now)
        self.last_wall = _wall()
        self.bus.emit(
            events.RECORD_STARTED,
            folder=str(self.out_dir),
            pid=os.getpid(),
            tracks=[
                {"track": t.fname, "device": t.device_name,
                 "rate": t.src_rate, "channels": t.src_channels}
                for t in self.tracks
            ],
        )

    def _mark_aligned(self) -> None:
        """Пометка в meta.json: дорожки этой записи считают время от общего нуля,
        сдвиг между ними оценивать нечего (`meet.track_sync`). Сбой — строка в
        журнал: запись важнее."""
        try:
            from meet import library, track_sync

            library.write_meta(self.out_dir, {track_sync.META_KEY: track_sync.recorded_mark()})
        except Exception as e:
            self.log(f"meta.json не обновлён: {e!r}")

    def levels(self) -> dict:
        """Уровни дорожек с прошлого опроса — для метра в UI."""
        return {t.fname: t.take_level() for t in self.tracks}

    def tick(self) -> None:
        """Такт вотчдога. Между концом прошлого такта и началом этого прошло
        больше SLEEP_GAP_S стенного времени — машина спала: отметка в meta.json.
        Время внутри такта (долгий перезапуск устройств) сном не считается."""
        now_wall = _wall()
        if self.last_wall is not None and now_wall - self.last_wall > SLEEP_GAP_S:
            self._mark_sleep(self.last_wall, now_wall)
            # После пробуждения даём CoreAudio/PortAudio окно MAC_MIC_DEAD_S, чтобы
            # поток микрофона проснулся сам без каскада ложных переоткрытий.
            now_mono = time.monotonic()
            for t in self.tracks:
                if t.stream is not None:
                    t.last_callback = now_mono
                    t._dead_noted = False
        try:
            self._tick()
        finally:
            self.last_wall = _wall()

    def _mark_sleep(self, start: float, end: float) -> None:
        """Отметка о сне машины в meta.json (`sleep_gaps`: [[с, по], …] —
        ISO-время с поясом); сбой — строка в журнал."""
        self.log(f"компьютер спал ~{(end - start) / 60:.0f} мин — отмечаю в meta.json")

        def stamp(t: float) -> str:
            return datetime.fromtimestamp(t).astimezone().isoformat(timespec="seconds")

        gap = [stamp(start), stamp(end)]
        try:
            from meet import library

            def add(data: dict) -> dict:
                gaps = data.get(SLEEP_GAPS_KEY)
                return {**data, SLEEP_GAPS_KEY: [*(gaps if isinstance(gaps, list) else []), gap]}

            library.update_meta(self.out_dir, add)
        except Exception as e:
            self.log(f"meta.json не обновлён: {e!r}")

    def _tick(self) -> None:
        for t in self.tracks:
            try:
                t.tick_pad()
            except Exception as e:
                t._log(f"пауза не дописана: {e!r}")
            try:
                t.check_mic_silent()
            except Exception as e:
                t._log(f"проверка микрофона не удалась: {e!r}")
        ids = self.endpoints.ids()
        if self.ids is None:
            self.ids = ids  # COM не ответил на старте — базлайн с первого такта
        now = time.monotonic()
        # Смена дефолта касается только дорожек, которые за ним следят:
        # закреплённое (и найденное) устройство от неё не зависит, а перезапуск
        # рвал бы обе дорожки.
        changed = ids is not None and self.ids is not None and any(
            ids[t.role] != self.ids[t.role] for t in self.tracks if t.follows_default
        )
        if ids is not None and self.ids is not None and not changed:
            # Базлайн догоняет систему: сдвиг дефолта у закреплённой роли не
            # должен позже (дорожка ушла на системное) прочитаться как смена.
            self.ids = ids
        # macOS: системный звук от помощника живёт своей жизнью (_tick_tap) —
        # его сбои не перезапускают микрофон и PortAudio.
        own = [t for t in self.tracks if not (_MAC and t.is_tap)]
        if _MAC:
            self._tick_tap(now)
        died = any(t.stream is not None and not t.alive() for t in own)
        waiting = [t for t in own if t.stream is None]
        # Ретрай ждущих дорожек — только когда для их роли снова есть дефолтное
        # устройство (или COM сломан и проверить нечем), и с backoff'ом: каждый
        # перезапуск рвёт и здоровую дорожку (~0.5 с уходит в тишину), поэтому
        # устойчиво неоткрывающееся устройство не должно дёргать её каждые 5 с.
        retry = bool(waiting) and now - self.last_restart >= self.retry_wait and (
            ids is None or any(ids[t.role] is not None for t in waiting)
        )
        if not (changed or died or retry):
            return
        if now - self.last_restart < RESTART_MIN_S:
            return
        if changed:
            reason = "сменилось дефолтное аудио-устройство"
        elif died:
            reason = "дорожка остановилась (устройство пропало?)"
        else:
            reason = None  # тихий ретрай ждущей дорожки
        if reason:
            self.bus.emit(events.RECORD_DEVICE, reason=reason, restart=True)
        self._restart(ids, reason)

    def close(self, until: float | None = None) -> None:
        """`until` — момент «Стоп» (`StopEvent.at`): дорожки кончаются в нём."""
        for t in self.tracks:
            try:
                t.close(until)
            except Exception as e:
                self.log(f"{t.fname}: закрытие: {e!r}")
        if self.pcm_tap is not None:
            try:
                self.pcm_tap.end()  # подключённый ассистент дочитает и остановится
            except Exception as e:
                self.log(f"отвод звука: {e!r}")
        self._terminate()
        self.endpoints.close()
        self.log("запись остановлена штатно")  # нет этой строки → процесс убили
        # Длительность — от старта самой ранней открывшейся дорожки: столько и
        # длится файл (паузы долиты тишиной). Дорожка, которая не открылась,
        # держит started == 0.0 и в расчёт не идёт — иначе в длительность попало
        # бы монотонное время машины.
        started = [t.started for t in self.tracks if t.started]
        self.bus.emit(
            events.RECORD_STOPPED,
            folder=str(self.out_dir),
            duration_s=round((until or time.monotonic()) - min(started), 1) if started else 0.0,
        )
        self.log.close()

    def _tick_tap(self, now: float) -> None:
        """macOS: системный звук через помощник — отдельно от микрофона.

        Помощник упал или завис — закрыть только его и перезапустить через
        2, 4, 8 … 60 с. Не стартовал: нет разрешения — раз в PREFLIGHT_S
        спросить `--preflight` и запустить, когда разрешение дадут; нет
        помощника или macOS старше 13 — не пытаться; прочее — с той же
        нарастающей паузой."""
        from meet import audiotap

        t = self.tracks[0]
        if not t.is_tap:
            return
        if t.stream is not None:
            if t.alive():
                if now - self.tap_since >= TAP_STABLE_S:
                    self.tap_backoff = TAP_RETRY_MIN_S
                return
            if now - self.tap_since >= TAP_STABLE_S:
                self.tap_backoff = TAP_RETRY_MIN_S
            t.close_stream()
            t._log(f"системный звук прервался — перезапускаю помощник через "
                   f"{self.tap_backoff:g} с (микрофон не трогаю)")
            self.tap_next = now + self.tap_backoff
            self.tap_backoff = min(self.tap_backoff * 2, TAP_RETRY_MAX_S)
            return
        if self.p is None:
            return
        reason = t.missing_reason if t.missing else None
        if reason in (audiotap.KIND_HELPER, audiotap.KIND_UNSUPPORTED):
            return
        if reason == audiotap.KIND_PERMISSION:
            if now < self.preflight_next:
                return
            self.preflight_next = now + PREFLIGHT_S
            if not audiotap.preflight():
                return
            t._log("разрешение «Запись экрана» дано — запускаю помощник")
        elif now < self.tap_next:
            return
        if t.reopen(self.p):
            self.tap_since = now
            return
        error = t.last_error
        kind = getattr(error, "kind", None)
        if kind is not None and (kind != audiotap.KIND_FAILED or t.missing):
            t._mark_missing(error)
        self._schedule_tap(t, now)

    def _schedule_tap(self, t, now: float) -> None:
        """Когда снова пробовать помощник: по причине, с нарастающей паузой."""
        from meet import audiotap

        if t.missing and t.missing_reason == audiotap.KIND_PERMISSION:
            self.preflight_next = now + PREFLIGHT_S
            return
        self.tap_next = now + self.tap_backoff
        self.tap_backoff = min(self.tap_backoff * 2, TAP_RETRY_MAX_S)

    def _restart(self, ids, reason) -> None:
        self.last_restart = time.monotonic()
        if reason:
            self.log(f"{reason} — перезапускаю дорожки")
        # macOS: помощник системного звука от PortAudio не зависит — его не
        # трогаем (у него свой перезапуск, `_tick_tap`).
        own = [t for t in self.tracks if not (_MAC and t.is_tap)]
        for t in own:
            t.close_stream()
        self._terminate()
        try:
            self.p = self._new_audio()  # холодный старт: свежий список устройств
        except Exception as e:
            self.log(f"PyAudio не инициализировался: {e!r}")
        if self.p is not None:
            for t in own:
                t.reopen(self.p)
            if ids is not None:
                self.ids = ids
        if self.p is not None and all(t.stream is not None for t in own):
            self.retry_wait = RETRY_S
        else:
            self.retry_wait = min(max(self.retry_wait, RETRY_S) * 2, RETRY_MAX_S)

    def _terminate(self) -> None:
        if self.p is None:
            return
        p, self.p = self.p, None
        try:
            p.terminate()
        except Exception:
            # terminate() закрывает оставшиеся стримы перед Pa_Terminate; битый
            # стрим (устройство пропало) роняет его до Pa_Terminate — счётчик
            # инициализации утёк бы, и список устройств замёрз бы до конца
            # процесса. Выбрасываем реестр стримов и повторяем.
            try:
                p._streams.clear()
                p.terminate()
            except Exception as e:
                self.log(f"PyAudio.terminate: {e!r}")


# «Взять из настроек» — отличается от None («системное устройство»).
_FROM_SETTINGS = object()


class StopEvent(threading.Event):
    """«Стоп» записи, который помнит момент нажатия (`at`, монотонные часы): звук
    дорожек кончается в нём, а не когда поток записи до закрытия добрался."""

    def __init__(self) -> None:
        super().__init__()
        self.at: float | None = None

    def set(self) -> None:
        if self.at is None:
            self.at = time.monotonic()
        super().set()


def record(out_root: str, stop_event: "threading.Event | None" = None,
           bus=None, mic_device=_FROM_SETTINGS, output_device=_FROM_SETTINGS,
           pcm_tap=None, skip_bluetooth_mic=_FROM_SETTINGS,
           mac_capture=_FROM_SETTINGS) -> Path:
    """Записать встречу двумя дорожками. `bus` — шина событий для UI: без неё
    всё работает как раньше, только события уходят в никуда. `pcm_tap` —
    `meet.pcm_tap.TapHub`: отвод звука для ассистента, включённого посреди
    записи (файлы от него не зависят).

    `mic_device` / `output_device` — имена устройств; None — системные (запись
    следит за дефолтами Windows), не переданы — из настроек на момент старта.
    Выбранного нет — пишем с системного и сообщаем в журнал и событием
    `record.device_fallback`.

    `skip_bluetooth_mic` — macOS: не брать микрофон Bluetooth-наушников, которые
    программа звонка не слушает (`recording.skip_bluetooth_mic`), не передан —
    из настроек; вне macOS не читается.

    `mac_capture` — macOS: источник системного звука (`recording.mac_capture`:
    ScreenCaptureKit или process tap), не передан — из настроек."""
    if _FROM_SETTINGS in (mic_device, output_device) or (
            _MAC and _FROM_SETTINGS in (skip_bluetooth_mic, mac_capture)):
        from meet import settings

        recording = settings.load().recording
        if mic_device is _FROM_SETTINGS:
            mic_device = recording.mic_device
        if output_device is _FROM_SETTINGS:
            output_device = recording.output_device
        if skip_bluetooth_mic is _FROM_SETTINGS:
            skip_bluetooth_mic = recording.skip_bluetooth_mic
        if mac_capture is _FROM_SETTINGS:
            mac_capture = recording.mac_capture
    if skip_bluetooth_mic is _FROM_SETTINGS:
        skip_bluetooth_mic = True
    if mac_capture is _FROM_SETTINGS:
        mac_capture = None
    out_dir = new_folder(Path(out_root))
    try:
        lock = _acquire_lock(Path(out_root), out_dir)
    except BaseException:
        try:
            out_dir.rmdir()  # только что создана и пуста — не оставлять
        except OSError:
            pass
        raise

    session = _Session(out_dir, bus, mic_device=mic_device,
                       output_device=output_device, pcm_tap=pcm_tap,
                       skip_bluetooth_mic=bool(skip_bluetooth_mic), mac_capture=mac_capture)
    # Пока идёт запись, система не засыпает от бездействия; снимается в finally
    # («Стоп», Ctrl+C и сбой старта).
    awake = keepawake.KeepAwake(session.log)
    # Машинный двойник record.log рядом с дорожками: по нему экран диагностики
    # разбирает запись после того, как она кончилась. Уровни в файл не идут.
    sink = events.JsonlSink(out_dir / "events.jsonl")
    unsubscribe = session.bus.subscribe(sink)
    try:
        awake.acquire()
        session.start()
        print(f"Запись идёт... Остановить: Ctrl+C. Папка: {out_dir}")
        try:
            while not (stop_event and stop_event.is_set()):
                # «Стоп» будит такт сразу: захват кончается в момент нажатия,
                # а не через полтакта (иначе в файл уходит звук после него).
                if stop_event is not None:
                    if stop_event.wait(POLL_S):
                        break
                else:
                    time.sleep(POLL_S)
                try:
                    session.tick()
                except Exception as e:  # вотчдог не должен ронять запись
                    session.log(f"вотчдог: {e!r}")
                session.bus.emit(events.RECORD_LEVEL, levels=session.levels())
        except KeyboardInterrupt:
            pass
    finally:
        awake.release()
        session.close(getattr(stop_event, "at", None))
        unsubscribe()
        sink.close()
        lock.unlink(missing_ok=True)

    print(f"\nЗапись остановлена: {out_dir}")
    print(f"Транскрибировать: meet transcribe \"{out_dir}\"")
    return out_dir
