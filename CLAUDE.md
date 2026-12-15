# Meet 1.0 — Архитектура и правила проекта

Meet 1.0 — флагманское кроссплатформенное приложение (macOS Apple Silicon + Windows x64) для локальной записи встреч, расшифровки речи, разделения на спикеров, узнавания голосов и работы с ИИ-ассистентом.

## Стек

- **Бэкенд и CLI:** чистый Rust workspace (`crates/*`), без Python, без PyTorch и без токена Hugging Face.
- **ML-движок (`meet-ml`):** `sherpa-onnx` (Silero VAD v5 + GigaAM-v4 RNN-T / Whisper + Pyannote Segmentation 3.0 fp32 + WeSpeaker ResNet34 256-dim), декодер `opus-pure` + `symphonia` + `hound`.
  - Важно: на Apple Silicon число потоков ограничивается числом P-ядер (`perf_cores()`), `batch=1` на CPU.
  - Никогда не использовать квантованную `int8` версию `pyannote-segmentation-3-0` — только `model.onnx` (`fp32`).
- **Аудиозахват (`meet-audio`):** `cpal` (микрофон + WASAPI loopback на Windows) + нативный Swift-помощник `mac/audiotap/main.swift` (CoreAudio Process Tap / ScreenCaptureKit / детектор звонков) + потоковый кодек `opus-pure` (48 кГц Fullband моно, 64 кбит/с по умолчанию).
- **Хранилище (`meet-store`):** SQLite FTS5 (`index.sqlite`) поверх папок записей формата 0.6.x (`YYYY-MM-DD_HH-MM/`) и базы голосов `voices/*.json` (WeSpeaker 256-dim). NFC-нормализация имён спикеров и голосов обязательна для совместимости macOS и Windows (Syncthing).
- **ИИ и ассистент (`meet-llm`):** единый слой провайдеров (`agy`, `claude`, `codex`, `openai`-совместимый API), 3-режимный `ConsentGate`, пост-обработка (`summary.md`, `analysis.json`, название, улучшение терминов) и единый чат `assistant/chat.jsonl`.
- **Оболочка и UI (`meet-app` + `app/`):** Tauri 2 + React 19 + TypeScript + shadcn/ui (Radix UI) + Tailwind CSS v4 + TanStack Query + TanStack Virtual + Zustand.

## Структура workspace

- `crates/meet-core` — пути, настройки (схема v3 + чтение 0.6.x с сохранением неизвестных ключей), доменные типы, атомарная запись.
- `crates/meet-store` — SQLite FTS5 индекс, сканер папок 0.6.x, база голосов, панель спикеров с Undo, выгрузка в Obsidian (SHA-256 защита + `follow_title` + ссылки Jira).
- `crates/meet-ml` — скачивание ONNX-моделей, декодирование аудио, ASR, диаризация, пост-мердж микрокластеров, дедупликация эха микрофона.
- `crates/meet-audio` — 48 кГц / 64 кбит/с Opus-кодер, кольцевой 16 кГц PCM-буфер, 2-дорожечная сессия с общими часами, детектор звонков (`CallWatcher`).
- `crates/meet-llm` — провайдеры ИИ, `ConsentGate`, пост-обработка встреч и чат ассистента.
- `crates/meet-cli` — бинарник `meet` (`status`, `index`, `search`, `voices`, `models`, `download`, `transcribe`, `devices`, `record`, `providers`, `summary`, `analyze`, `title`, `improve`, `ask`, `kb-export`, `ml-worker`).
- `crates/meet-app` — настольное приложение Tauri 2 (трей, локальный медиа-сервер, локальный HTTP API `axum`, очередь задач, рекордер).
- `app/` — фронтенд на React 19 + shadcn/ui + Tailwind CSS v4.
- `mac/audiotap/main.swift` — нативный macOS-помощник захвата системного звука и событий CoreAudio.

## Команды разработки и проверки

```bash
# Проверка Rust-кода и всех юнит-тестов
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Проверка и сборка фронтенда
cd app && npm run check && npm test && npm run build

# Запуск приложения в режиме разработки
cd app && npm run tauri:dev

# Release-сборка CLI и настольного приложения
cargo build --release --workspace
```

## Инварианты

- 100% обратная совместимость с папками записей и `voices/*.json` из Meet 0.6.x.
- Мгновенное автосохранение всех настроек без глобального черновика и без кнопки «Сохранить».
- Не использовать среднюю точку (`·`) для склейки фраз в интерфейсе и текстах.
- Не указывать соавторство ИИ в коммитах.
