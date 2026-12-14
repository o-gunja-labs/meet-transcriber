"""Тесты ускорений движка 0.6.7:
- pyannote.audio 4.2.0 проходит guard _fast_embeddings_ok (×3.88 быстрее);
- GigaAM RNNT на MPS переносит голову на CPU, а энкодер остаётся на MPS;
- GigaAM _transcribe пускает одиночный чанк через _run_batch без ffmpeg;
- segvoices.load_embedder использует MPS (с откатом на CPU при сбое);
- mic_split._embed использует batch-метод эмбеддера;
- live_asr._TrackStream оставляет только голову e2e;
- mlx_asr._read читает готовый 16 кГц моно WAV напрямую без PyAV."""

from __future__ import annotations

import sys
import types
import wave
from pathlib import Path
from types import SimpleNamespace

import numpy as np
import pytest

from meet import diarize, gigaam_asr, live_asr, mic_split, mlx_asr, segvoices


def _write_wav16(path: Path, seconds: float = 0.5) -> Path:
    n = int(16000 * seconds)
    pcm = (np.sin(np.linspace(0, 20, n)) * 8000).astype(np.int16)
    with wave.open(str(path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(16000)
        wf.writeframes(pcm.tobytes())
    return path


def test_diarize_fast_embeddings_includes_4_2_0():
    assert "4.2." in diarize.FAST_EMBEDDINGS_VERSIONS
    assert "4.2.0" in diarize.STOCK_EMBEDDINGS_SHA256.values()


def test_gigaam_offloads_rnnt_head_to_cpu_on_mps():
    moved = []

    class FakeHead:
        def to(self, dev):
            moved.append(dev)
            return self

    class RNNTGreedyDecoding:
        pass

    class CTCGreedyDecoding:
        pass

    dual_rnnt = SimpleNamespace(
        heads={"e2e": FakeHead(), "raw": FakeHead()},
        decodings={"e2e": RNNTGreedyDecoding(), "raw": RNNTGreedyDecoding()},
    )
    gigaam_asr._offload_mps_rnnt_head(dual_rnnt, "mps")
    assert moved == ["cpu"]

    moved.clear()
    gigaam_asr._offload_mps_rnnt_head(dual_rnnt, "cpu")
    assert moved == []

    dual_ctc = SimpleNamespace(
        heads={"e2e": FakeHead()},
        decodings={"e2e": CTCGreedyDecoding()},
    )
    gigaam_asr._offload_mps_rnnt_head(dual_ctc, "mps")
    assert moved == []


def test_gigaam_single_chunk_uses_batch_api_instead_of_transcribe(tmp_path, monkeypatch):
    wav = _write_wav16(tmp_path / "one.wav", seconds=0.5)
    calls = []

    class FakeModel:
        _device = "cpu"
        _dtype = "float32"

        def forward(self, batch, lens):
            return batch, lens

        def _decode(self, encoded, encoded_len, lens, word_timestamps):
            calls.append(("batch", len(lens)))
            return [("привет", [SimpleNamespace(text="привет", start=0.0, end=0.4)])]

        def transcribe(self, *a, **kw):
            raise AssertionError("одиночный чанк не должен уходить в transcribe/ffmpeg")

    monkeypatch.setattr(gigaam_asr, "_tensors", lambda m, w, l: (w, l, _NullCtx()))
    segs = gigaam_asr.transcribe(wav, model=FakeModel(), regions=[(0.0, 0.5)])
    assert calls == [("batch", 1)]
    assert len(segs) == 1 and "привет" in segs[0].text


class _NullCtx:
    def __enter__(self):
        return self

    def __exit__(self, *a):
        return False


def test_segvoices_load_embedder_uses_mps_and_falls_back_on_error(monkeypatch):
    from meet import asr, memory

    seen = []
    monkeypatch.setattr(asr, "torch_device", lambda: "mps")
    monkeypatch.setattr(segvoices, "_build_embedder", lambda dev: (seen.append(dev), lambda a: np.ones(4, dtype=np.float32))[1])
    emb = segvoices.load_embedder()
    assert callable(emb)
    assert seen == ["mps"]

    seen.clear()
    def flaky(dev):
        seen.append(dev)
        if dev == "mps":
            def fail(_a):
                raise RuntimeError("MPS backend unsupported op")
            return fail
        return lambda _a: np.ones(4, dtype=np.float32)

    monkeypatch.setattr(segvoices, "_build_embedder", flaky)
    monkeypatch.setattr(memory, "mps_failed", lambda e, what="": True)
    emb2 = segvoices.load_embedder()
    assert callable(emb2)
    assert seen == ["mps", "cpu"]


def test_mic_split_embed_uses_batch_when_available():
    audio = np.ones(16000 * 5, dtype=np.int16) * 500
    wins = [
        mic_split.Window(start=0.0, end=2.0, keys=[(0, 0)]),
        mic_split.Window(start=2.5, end=4.5, keys=[(1, 0)]),
    ]
    batched = []

    def embed(_clip):
        raise AssertionError("при наличии embed.batch не должно быть поштучных вызовов")

    def batch(clips):
        batched.append(len(clips))
        return [np.array([1.0, 0.0], dtype=np.float32) for _ in clips]

    embed.batch = batch
    mic_split._embed(wins, audio, embed)
    assert batched == [2]
    assert all(w.emb is not None for w in wins)


def test_live_track_stream_drops_unused_raw_decoder(monkeypatch):
    class FakeStreaming:
        def __init__(self, model, ctx_ms, word_timestamps=True):
            self._decoders = {"e2e": object(), "raw": object()}

    fake_mod = types.ModuleType("gigaam.streaming")
    fake_mod.GigaAMStreaming = FakeStreaming
    monkeypatch.setitem(sys.modules, "gigaam", types.ModuleType("gigaam"))
    monkeypatch.setitem(sys.modules, "gigaam.streaming", fake_mod)

    ts = live_asr._TrackStream(object())
    assert list(ts._stream._decoders.keys()) == ["e2e"]


def test_mlx_read_fast_path_skips_pyav_for_wav16k(tmp_path, monkeypatch):
    wav = _write_wav16(tmp_path / "fast.wav", seconds=0.25)
    # Если бы _read пошёл в faster_whisper.audio.decode_audio — упало бы.
    monkeypatch.setitem(sys.modules, "faster_whisper.audio", SimpleNamespace(
        decode_audio=lambda *a, **kw: pytest.fail("decode_audio не должен вызываться для 16кГц моно WAV"),
    ))
    arr = mlx_asr._read(wav)
    assert arr.dtype == np.float32
    assert arr.shape == (4000,)
