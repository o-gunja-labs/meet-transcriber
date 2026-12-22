<p align="center">
  <img src="crates/meet-app/icons/icon.png" alt="Meet 1.0" width="112" height="112">
</p>

<h1 align="center">Meet 1.0</h1>

<p align="center">
  <b>Записывает рабочие и личные встречи и расшифровывает их на вашем компьютере — с именами спикеров, главами, итогами и живым ИИ-ассистентом.</b>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="Лицензия Apache-2.0"></a>
  <a href="https://github.com/o-gunja-labs/meet-transcriber/releases"><img src="https://img.shields.io/github/v/release/o-gunja-labs/meet-transcriber?include_prereleases&label=release" alt="Последний выпуск"></a>
  <img src="https://img.shields.io/badge/platform-macOS%20Apple%20Silicon%20%7C%20Windows%20x64-0078D6" alt="macOS Apple Silicon | Windows x64">
  <img src="https://img.shields.io/badge/core-Rust%20%2B%20ONNX%20%2B%20Tauri%202-F97316" alt="Rust + ONNX + Tauri 2">
</p>

<p align="center">
  <a href="#что-это">Что это</a> |
  <a href="#ускорение-в-meet-10">Ускорение в 1.0</a> |
  <a href="#возможности">Возможности</a> |
  <a href="#установка-и-переход-с-06x">Установка</a> |
  <a href="#команды-cli">CLI</a> |
  <a href="#приватность">Приватность</a> |
  <a href="#разработка">Разработка</a> |
  <a href="#english-summary">English</a>
</p>

## Что это

**Meet** — настольное приложение для **macOS (Apple Silicon)** и **Windows (x64)**, которое записывает звонки в две дорожки и расшифровывает их локально на вашем компьютере: распознаёт речь, разделяет её на спикеров и узнаёт знакомых людей по голосу.

В версии **1.0** приложение полностью переписано на **Rust + ONNX (sherpa-onnx)** и больше не требует Python, `uv`, `ffmpeg`, токенов Hugging Face или фоновых служб. Один нативный бинарник весит около 18 МБ, а базовый комплект моделей (~285 МБ) скачивается один раз прямо из приложения.

Анализ встречи, главы, итоги, живой ассистент во время звонка и чат по расшифровке работают через ваши локальные CLI-инструменты (**Antigravity CLI `agy`**, **Claude Code**, **Codex**) или любой OpenAI-совместимый API (**Ollama**, **LM Studio**, **OpenRouter** и др.).

## Ускорение в Meet 1.0

| Этап | Изменение | За счёт чего |
|---|---|---|
| Старт приложения и моделей | **~50× быстрее** | Один нативный бинарник вместо запуска Python-окружения (около 1 с вместо 45–70 с) |
| Распознавание речи (ASR) | **~2× быстрее** | Silero VAD отсекает тишину, дорожки `mic` и `sys` обрабатываются параллельно через ONNX |
| Эмбеддинги голосов (WeSpeaker) | **3.8× быстрее** | Аппаратное ускорение CoreML / ANE на Apple Silicon и DirectML на Windows |
| Пересверка спикеров по базе | **< 1 мс** | Пересчёт косинусного сходства по сохранённым эмбеддингам без повторного прогона аудио |
| ИИ-ассистент и итоги (`agy`) | **до 10× быстрее** | Прямой `agy acp` со стримингом ответа и быстрой проверкой доступности MCP без зависаний |
| Поиск по архиву встреч | **< 5 мс** | Встроенный полнотекстовый индекс SQLite FTS5 по всем расшифровкам и заголовкам |

## Возможности

**Запись и автозапись**
- Две независимые дорожки (ваш микрофон и звук собеседников) пишутся напрямую в **48 кГц Fullband Opus** (64 кбит/с, ~58 МБ/час) без промежуточных WAV и без `ffmpeg`.
- На macOS системный звук захватывается через нативный помощник `meet-audiotap` (CoreAudio Process Tap на macOS 14.4+ без значка записи экрана или ScreenCaptureKit), на Windows — через WASAPI loopback без виртуальных кабелей.
- Детектор звонков (Zoom, Teams, Телемост, Dion, браузеры) с грейс-периодом, защитой от сна и переподключений Bluetooth-гарнитуры.
- Импорт готовых аудио- и видеофайлов перетаскиванием или через диалог.

**Расшифровка и голоса**
- **GigaAM-v4** (русский и английский с пунктуацией и пословными таймкодами) и **Whisper Turbo** (мультиязычный) — скачиваются в один клик из приложения.
- Подавление эха микрофона и автоматическое разделение на спикеров (Pyannote Segmentation 3.0 + WeSpeaker ResNet34).
- База голосов: назовите собеседника один раз — на следующих встречах он определится автоматически. Поддерживается профиль «Мой голос», панель спикеров с кандидатами «Похож на», разделение спикера, переразделение и отмена правок.
- Словарь терминов (`hotwords.txt`), автозамены и инструмент «Улучшить расшифровку» для технических аббревиатур.

**Анализ, итоги и живой ассистент**
- Автоматическая разбивка на главы, выделение решений, задач, вопросов и важных реплик; плеер всегда закреплён внизу карточки с переходом по клику на реплику.
- Живой ассистент (HUD поверх звонка в режимах pill, chat и wide) и чат «Ассистент» в карточке встречи со стримингом ответов и цитированием таймкодов.
- Выгрузка заметок в **Obsidian Vault** (с защитой ручных правок по SHA-256, субтитрами `.srt` и автоссылками на задачи Jira), локальный HTTP API (`127.0.0.1:8766`) и консольная утилита `meet`.

## Установка и переход с 0.6.x

Готовые сборки публикуются на странице [Releases](https://github.com/o-gunja-labs/meet-transcriber/releases):

- **macOS (Apple Silicon):** скачайте `Meet_<версия>_aarch64.dmg` и перетащите `Meet.app` в «Программы». Пакет подписан тем же сертификатом, что и `0.6.x`, поэтому разрешения macOS сохраняются.
- **Windows (x64):** запустите `meet_<версия>_x64-setup.exe`.
- Контрольные суммы всех файлов приведены в `SHA256SUMS.txt`.

**Совместимость, очистка и откат**
- Архив встреч (`YYYY-MM-DD_HH-MM/`), база голосов (`voices/*.json`) и `config.json` из `0.6.x` подхватываются напрямую без миграций и остаются обратно совместимыми.
- Когда убедитесь, что Meet 1.0 работает как нужно, старый Python-движок и прежние модели `0.6.x` (обычно 2–8 ГБ) можно безопасно удалить прямо в приложении: **Настройки → Система → Диагностика → Очистить…**.
- Для отката на стабильную `0.6.8` достаточно установить [v0.6.8](https://github.com/o-gunja-labs/meet-transcriber/releases/tag/v0.6.8) поверх — все записи, включая сделанные в `1.0`, останутся на месте.

## Команды CLI

Архивы консольной утилиты `meet` публикуются в каждом выпуске рядом с установщиками (`meet-cli_<версия>_macos_arm64.tar.gz` и `meet-cli_<версия>_windows_x64.zip`).

- `meet status` — статистика библиотеки, разрешения и доступные ИИ-провайдеры
- `meet devices` — список микрофонов, устройств вывода и статус разрешений
- `meet record [--title "..."] [--seconds N]` — запись двух дорожек в 48 кГц Opus
- `meet models` / `meet download [default|<id>]` — управление локальными ONNX-моделями
- `meet transcribe <папка> [--no-diarize]` — расшифровка и разделение спикеров
- `meet summary <папка>` / `meet analyze <папка>` / `meet title <папка>` / `meet improve <папка>` — ИИ-обработка встречи
- `meet ask <папка> "<вопрос>"` — вопрос ассистенту по встрече
- `meet kb-export <id> [--force]` — выгрузка встречи в Obsidian Vault
- `meet index` / `meet search "<запрос>"` / `meet voices` — работа с локальной библиотекой

## Приватность

- Аудиозаписи, расшифровки, индекс поиска (`index-v1.db`) и слепки голосов хранятся локально на вашем компьютере. Телеметрии в приложении нет.
- Распознавание речи и разделение спикеров выполняются полностью офлайн на вашем устройстве.
- Текст расшифровки отправляется выбранному вами ИИ-провайдеру только тогда, когда вы запрашиваете итоги, анализ, заголовок, улучшение текста или задаёте вопрос ассистенту (при выборе локальной модели через Ollama / LM Studio данные вообще не покидают компьютер).

## Разработка

Требования: **Rust** (stable), **Node.js 22+**, на macOS — Xcode Command Line Tools (`swiftc`).

```bash
# 1. Фронтенд (проверка типов, тесты и сборка)
cd app && npm ci && npm run check && npm test && npm run build && cd ..

# 2. Rust-бэкенд (линтер, тесты и релизная сборка)
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --workspace

# 3. Запуск в dev-режиме (или браузерный preview с моком: cd app && npm run dev)
cd app && npm run tauri:dev
```

Выпуск релизов автоматизирован в [`.github/workflows/release.yml`](.github/workflows/release.yml): тег вида `v1.0.0` (или `v1.0.0-beta` для pre-release) собирает macOS DMG (с подписью и проверкой), Windows NSIS-установщик, CLI-архивы и `SHA256SUMS.txt` и публикует их с описанием из `docs/release-notes/<тег>.md`.

## Авторы

- **Андрей Алейников** — автор проекта ([@dezlorator1](https://github.com/dezlorator1))
- **Андрей Сивуха** — дизайнер, архитектура десктопного приложения ([@ndrsvh](https://github.com/ndrsvh))
- **Никита Резников** — десктопное приложение и интерфейс ([@rnv812](https://github.com/rnv812))

## Благодарности

- [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) и [ONNX Runtime](https://onnxruntime.ai) — локальный инференс моделей распознавания и голосов
- [GigaAM](https://github.com/salute-developers/GigaAM) — распознавание русской речи
- [Whisper](https://github.com/openai/whisper) — мультиязычное распознавание речи
- [pyannote.audio](https://github.com/pyannote/pyannote-audio) и [WeSpeaker](https://github.com/wenet-e2e/wespeaker) — сегментация и эмбеддинги спикеров
- [Tauri 2](https://tauri.app), [React](https://react.dev) и [shadcn/ui](https://ui.shadcn.com) — настольная оболочка и интерфейс

## Лицензия

[Apache-2.0](LICENSE). Авторы и сторонние компоненты — в [NOTICE](NOTICE).

## English summary

**Meet 1.0** is a native desktop app for **macOS (Apple Silicon)** and **Windows (x64)** written in **Rust + ONNX + Tauri 2**. It records meetings on two separate 48 kHz Opus tracks (microphone + system audio via CoreAudio Process Tap / ScreenCaptureKit on macOS and WASAPI loopback on Windows) and transcribes them fully locally with **GigaAM-v4** / **Whisper Turbo**, **Silero VAD**, **Pyannote Segmentation 3.0**, and **WeSpeaker ResNet34** speaker recognition — with zero Python, `uv`, or `ffmpeg` dependencies.

Audio, transcripts, SQLite FTS5 search index, and voice profiles stay on your machine. Optional AI features (summaries, chapters, transcript cleanup, live meeting HUD, and meeting chat) connect to your local CLI tools (`agy`, `claude`, `codex`) or any OpenAI-compatible endpoint (Ollama, LM Studio, OpenRouter). Existing `0.6.x` recordings, voice profiles, and `config.json` are directly compatible and can be rolled back cleanly. Pre-built installers and CLI archives are available on the [Releases](https://github.com/o-gunja-labs/meet-transcriber/releases) page under the Apache-2.0 license.
