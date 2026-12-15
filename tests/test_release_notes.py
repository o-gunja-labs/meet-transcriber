"""Описание выпуска: release.yml публикует только тег, для которого есть
docs/release-notes/<тег>.md. Первый публичный выпуск — v0.2.0 (0.1.0 был
закрытым кандидатом, 0.1.1 — тестовой сборкой)."""

from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
NOTES = ROOT / "docs" / "release-notes"


def test_release_workflow_takes_notes_by_tag():
    workflow = (ROOT / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")
    assert '$notes = "docs/release-notes/$tag.md"' in workflow
    assert "body_path: ${{ steps.version.outputs.notes }}" in workflow


def test_first_public_release_has_notes_for_new_and_test_users():
    text = (NOTES / "v0.2.0.md").read_text(encoding="utf-8")
    for part in ("SmartScreen", "4,5 ГБ", "Hugging Face", "## Приватность",
                 "## Известные ограничения", "## Лицензия", "Если у вас была тестовая версия 0.1.x",
                 "Все изменения с 0.1.0"):
        assert part in text
    assert not (NOTES / "unreleased.md").exists()  # слито в v0.2.0.md


def test_v030_notes_announce_gigaam_on_cpu():
    text = " ".join((NOTES / "v0.3.0.md").read_text(encoding="utf-8").split())
    for part in ("На процессоре теперь по умолчанию GigaAM: сама расшифровка речи примерно в 10 раз "
                 "быстрее, а вся обработка записи вместе с разделением на спикеров — примерно в "
                 "2,5–3 раза; вернуть Whisper можно в настройках.",
                 "меньше 30 секунд вместо почти 5 минут",
                 "Запись не на русском — использован Whisper",
                 "GigaAM недоступна — использован Whisper",
                 "только если для процессора стояла модель по умолчанию"):
        assert part in text


def test_v065_notes_offer_gigaam_v4_without_changing_the_model():
    text = " ".join((NOTES / "v0.6.5.md").read_text(encoding="utf-8").split())
    for part in ("«Скачать и перейти»",
                 "До вашего согласия всё работает на v3",
                 "модель распознавания не меняется без вашего согласия",
                 "Версии 0.6.4 нет"):
        assert part in text


def test_v067_notes_cover_heroui_macos_models_and_codex():
    text = " ".join((NOTES / "v0.6.7.md").read_text(encoding="utf-8").split())
    for part in ("HeroUI v3",
                 "macOS 14.0",
                 "Модели речи на компьютере",
                 "Codex",
                 "Настройки нейросети"):
        assert part in text


def test_v068_notes_cover_antigravity_summary_fix():
    text = " ".join((NOTES / "v0.6.8.md").read_text(encoding="utf-8").split())
    for part in ("Antigravity CLI",
                 "agy acp",
                 "модель вернула пустой ответ",
                 "продолжает тот же сеанс"):
        assert part in text
