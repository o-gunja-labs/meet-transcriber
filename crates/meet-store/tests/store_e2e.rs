//! E2E-тесты цикла хранения: индексация записей, FTS5-поиск, переименование спикеров,
//! Undo, сохранение голоса в `voices/` и экспорт в базу знаний с защитой ручных правок.

use meet_core::settings::ExportSettings;
use meet_core::{CategoryRef, LibraryQuery, RecordingMeta, Segment, Transcript};
use meet_store::Store;
use serde_json::json;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

fn seed_recording(root: &Path, id: &str, title: &str, speaker: &str, text: &str) {
    let dir = root.join(id);
    fs::create_dir_all(&dir).unwrap();
    let meta = RecordingMeta {
        title: Some(title.into()),
        group: Some("platform".into()),
        category: Some(CategoryRef {
            id: Some("architecture".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    fs::write(
        dir.join("meta.json"),
        serde_json::to_vec_pretty(&meta).unwrap(),
    )
    .unwrap();

    let tr = Transcript {
        version: 1,
        speakers: HashMap::from([("SPEAKER_00".into(), speaker.into())]),
        segments: vec![
            Segment {
                start: 1.0,
                end: 5.5,
                speaker: speaker.into(),
                text: text.into(),
                track: Some("sys".into()),
                ..Default::default()
            },
            Segment {
                start: 6.0,
                end: 9.0,
                speaker: "Вы".into(),
                text: "Хорошо, проверим СМДЕВ 421 на стенде".into(),
                track: Some("mic".into()),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    fs::write(
        dir.join("transcript.json"),
        serde_json::to_vec_pretty(&tr).unwrap(),
    )
    .unwrap();
    fs::write(
        dir.join("summary.md"),
        "## Итоги\n\nОбсудили ClickHouse и задачу СМДЕВ 421.\n",
    )
    .unwrap();
    let spk_json = json!({
        "model": "wespeaker",
        "speakers": [{
            "label": "SPEAKER_00",
            "display": speaker,
            "embedding": [0.6, 0.8, 0.0]
        }]
    });
    fs::write(
        dir.join("2026-12-17_speakers.json"),
        serde_json::to_vec_pretty(&spk_json).unwrap(),
    )
    .unwrap();
}

#[test]
fn full_recording_lifecycle_index_search_speakers_and_kb_export() {
    let tmp = tempfile::tempdir().unwrap();
    let rec_dir = tmp.path().join("recordings");
    let voices_dir = tmp.path().join("voices");
    let kb_dir = tmp.path().join("vault");
    let db_path = tmp.path().join("index.sqlite");
    fs::create_dir_all(&rec_dir).unwrap();
    fs::create_dir_all(&voices_dir).unwrap();
    fs::create_dir_all(&kb_dir).unwrap();

    seed_recording(
        &rec_dir,
        "2026-12-17_10-00",
        "Созвон по Ёлке и ClickHouse",
        "Спикер 1",
        "Агрегации по ёлке и ClickHouse отработали быстро",
    );

    let store = Store::open_custom(rec_dir.clone(), voices_dir.clone(), Some(&db_path)).unwrap();
    let stats = store.sync().unwrap();
    assert_eq!(stats.total_recordings, 1);

    // 1. Поиск FTS5 с нормализацией ё/е и фильтром по группе
    let hits = store
        .list_recordings(&LibraryQuery {
            q: Some("елке".into()),
            group_id: Some("platform".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, "2026-12-17_10-00");

    // 2. Переименование спикера + сохранение в базу голосов `voices/` + проверка `transcript.md`
    let renamed = store
        .rename_recording_speaker("2026-12-17_10-00", "Спикер 1", "Тимофей Мельников", true)
        .unwrap();
    assert_eq!(renamed, 1);
    assert!(voices_dir.join("Тимофей Мельников.json").is_file());

    let detail = store.get_recording_detail("2026-12-17_10-00").unwrap();
    assert_eq!(
        detail.transcript.as_ref().unwrap().segments[0].speaker,
        "Тимофей Мельников"
    );

    // 3. Поиск по новому имени спикера в SQLite
    let by_spk = store
        .list_recordings(&LibraryQuery {
            speaker: Some("Тимофей Мельников".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(by_spk.len(), 1);

    // 4. Экспорт в базу знаний (Obsidian) с линкованием Jira и защитой ручных правок
    let kb_opts = ExportSettings {
        meetings_dir: Some(kb_dir.to_string_lossy().into_owned()),
        folder_template: "20 Meetings/{date} - {title}".into(),
        include_summary: true,
        include_transcript: true,
        jira_base_url: Some("https://tasks.volgablob.ru".into()),
        jira_projects: vec!["SMDEV".into()],
        jira_project_aliases: HashMap::from([("SMDEV".into(), vec!["смдев".into()])]),
        ..Default::default()
    };
    let exported = store
        .export_to_kb("2026-12-17_10-00", &kb_opts, false)
        .unwrap();
    assert!(!exported.written_files.is_empty());
    let summary_name = exported
        .written_files
        .iter()
        .find(|p| p.ends_with("Итоги.md"))
        .expect("Итоги.md exported");
    let summary_path = Path::new(&exported.export_dir).join(summary_name);
    let md = fs::read_to_string(&summary_path).unwrap();
    assert!(
        md.contains("[SMDEV-421](https://tasks.volgablob.ru/browse/SMDEV-421)"),
        "expected Jira link in exported summary: {md}"
    );

    // Ручная правка в экспортированном файле не должна затираться повторным экспортом без `force`
    fs::write(&summary_path, format!("{md}\nЛичная заметка вручную\n")).unwrap();
    let second = store
        .export_to_kb("2026-12-17_10-00", &kb_opts, false)
        .unwrap();
    assert!(second.skipped_modified.iter().any(|p| p == summary_name));
    assert!(fs::read_to_string(&summary_path)
        .unwrap()
        .contains("Личная заметка вручную"));

    // 5. Undo переименования спикера
    assert!(store.undo_speaker_edit("2026-12-17_10-00").unwrap());
    let after_undo = store.get_recording_detail("2026-12-17_10-00").unwrap();
    assert_eq!(
        after_undo.transcript.as_ref().unwrap().segments[0].speaker,
        "Спикер 1"
    );
}
