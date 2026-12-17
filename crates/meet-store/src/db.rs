//! SQLite + FTS5 кэш-индекс поверх папок записей.

use crate::reader::ScannedRecording;
use meet_core::{ActionItem, AvailableTracks, BriefingMeeting, LibraryQuery, RecordingSummary};
use rusqlite::{params, Connection, Result as SqlResult};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use unicode_normalization::UnicodeNormalization;

const SCHEMA_SQL: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA busy_timeout = 5000;
PRAGMA temp_store = MEMORY;
PRAGMA cache_size = -16000;

CREATE TABLE IF NOT EXISTS recordings (
    id TEXT PRIMARY KEY,
    path TEXT NOT NULL,
    title TEXT NOT NULL,
    title_source TEXT NOT NULL,
    started_at TEXT NOT NULL,
    duration_s REAL NOT NULL,
    source TEXT NOT NULL,
    category_id TEXT,
    group_id TEXT,
    speakers_json TEXT NOT NULL,
    has_transcript INTEGER NOT NULL,
    has_summary INTEGER NOT NULL,
    has_analysis INTEGER NOT NULL,
    has_assistant_chat INTEGER NOT NULL,
    has_audio INTEGER NOT NULL,
    tracks_json TEXT NOT NULL,
    kb_export_path TEXT,
    transcript_phase TEXT,
    mtime_key INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_recordings_started_at ON recordings(started_at DESC);
CREATE INDEX IF NOT EXISTS idx_recordings_category ON recordings(category_id);
CREATE INDEX IF NOT EXISTS idx_recordings_group ON recordings(group_id);

CREATE TABLE IF NOT EXISTS recording_speakers (
    recording_id TEXT NOT NULL,
    speaker_lower TEXT NOT NULL,
    PRIMARY KEY (recording_id, speaker_lower)
);

CREATE INDEX IF NOT EXISTS idx_recording_speakers_lower
    ON recording_speakers(speaker_lower, recording_id);

CREATE TABLE IF NOT EXISTS action_items (
    id TEXT PRIMARY KEY,
    recording_id TEXT NOT NULL,
    recording_title TEXT NOT NULL,
    recording_started_at TEXT NOT NULL,
    group_id TEXT,
    who TEXT NOT NULL,
    who_lower TEXT NOT NULL,
    what TEXT NOT NULL,
    due TEXT,
    at_s REAL,
    default_status TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_action_items_rec ON action_items(recording_id);
CREATE INDEX IF NOT EXISTS idx_action_items_started ON action_items(recording_started_at DESC);
CREATE INDEX IF NOT EXISTS idx_action_items_who ON action_items(who_lower);

CREATE TABLE IF NOT EXISTS meta_flags (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE VIRTUAL TABLE IF NOT EXISTS recordings_fts USING fts5(
    id UNINDEXED,
    title,
    speakers,
    transcript_text,
    summary_text,
    tokenize = 'unicode61'
);
"#;

pub struct DbStats {
    pub total: usize,
    pub transcribed: usize,
    pub total_duration_s: f64,
    pub categories: Vec<String>,
    pub speakers: Vec<String>,
}

pub struct IndexDb {
    conn: Connection,
}

impl IndexDb {
    pub fn open(path: &Path) -> SqlResult<Self> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut conn = Connection::open(path)?;
        conn.execute_batch(SCHEMA_SQL)?;
        backfill_recording_speakers(&mut conn)?;
        Ok(Self { conn })
    }

    pub fn open_in_memory() -> SqlResult<Self> {
        let mut conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA_SQL)?;
        backfill_recording_speakers(&mut conn)?;
        Ok(Self { conn })
    }

    /// Прочитать карту `id -> mtime_key` для быстрой инкрементальной синхронизации.
    pub fn existing_mtimes(&self) -> SqlResult<HashMap<String, i64>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, mtime_key FROM recordings")?;
        let rows = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))?;
        let mut map = HashMap::new();
        for r in rows {
            let (id, mt) = r?;
            map.insert(id, mt);
        }
        Ok(map)
    }

    /// Атомарно обновить изменившиеся записи и удалить исчезнувшие с диска.
    pub fn apply_diff(
        &mut self,
        upserts: &[ScannedRecording],
        removed_ids: &[String],
    ) -> SqlResult<()> {
        if upserts.is_empty() && removed_ids.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction()?;
        {
            let mut del_rec = tx.prepare("DELETE FROM recordings WHERE id = ?1")?;
            let mut del_fts = tx.prepare("DELETE FROM recordings_fts WHERE id = ?1")?;
            let mut del_spk = tx.prepare("DELETE FROM recording_speakers WHERE recording_id = ?1")?;
            let mut del_tasks = tx.prepare("DELETE FROM action_items WHERE recording_id = ?1")?;
            for id in removed_ids {
                del_rec.execute(params![id])?;
                del_fts.execute(params![id])?;
                del_spk.execute(params![id])?;
                del_tasks.execute(params![id])?;
            }

            let mut ins_rec = tx.prepare(
                "INSERT OR REPLACE INTO recordings (
                    id, path, title, title_source, started_at, duration_s, source,
                    category_id, group_id, speakers_json, has_transcript, has_summary,
                    has_analysis, has_assistant_chat, has_audio, tracks_json,
                    kb_export_path, transcript_phase, mtime_key
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
            )?;
            let mut ins_fts = tx.prepare(
                "INSERT INTO recordings_fts (id, title, speakers, transcript_text, summary_text)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            let mut ins_spk = tx.prepare(
                "INSERT OR IGNORE INTO recording_speakers (recording_id, speaker_lower)
                 VALUES (?1, ?2)",
            )?;
            let mut ins_task = tx.prepare(
                "INSERT OR REPLACE INTO action_items (
                    id, recording_id, recording_title, recording_started_at, group_id,
                    who, who_lower, what, due, at_s, default_status
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            )?;

            for item in upserts {
                let s = &item.summary;
                let speakers_json =
                    serde_json::to_string(&s.speakers).unwrap_or_else(|_| "[]".to_string());
                let tracks_json =
                    serde_json::to_string(&s.tracks).unwrap_or_else(|_| "{}".to_string());
                ins_rec.execute(params![
                    s.id,
                    s.path,
                    s.title,
                    s.title_source,
                    s.started_at,
                    s.duration_s,
                    s.source,
                    s.category_id,
                    s.group_id,
                    speakers_json,
                    s.has_transcript as i32,
                    s.has_summary as i32,
                    s.has_analysis as i32,
                    s.has_assistant_chat as i32,
                    s.has_audio as i32,
                    tracks_json,
                    s.kb_export_path,
                    s.transcript_phase,
                    item.mtime_key,
                ])?;
                del_fts.execute(params![s.id])?;
                let title_fts = normalize_fts_text(&s.title);
                let speakers_fts = normalize_fts_text(&s.speakers.join(" "));
                let transcript_fts = normalize_fts_text(&item.transcript_text);
                let summary_fts = normalize_fts_text(&item.summary_text);
                ins_fts.execute(params![
                    s.id,
                    title_fts,
                    speakers_fts,
                    transcript_fts,
                    summary_fts,
                ])?;

                del_spk.execute(params![s.id])?;
                for spk in &s.speakers {
                    let norm = normalize_speaker_key(spk);
                    if !norm.is_empty() {
                        ins_spk.execute(params![s.id, norm])?;
                    }
                }

                del_tasks.execute(params![s.id])?;
                for t in &item.action_items {
                    let who_lower = normalize_speaker_key(&t.who);
                    ins_task.execute(params![
                        t.id,
                        t.recording_id,
                        t.recording_title,
                        t.recording_started_at,
                        t.group_id,
                        t.who,
                        who_lower,
                        t.what,
                        t.due,
                        t.at_s,
                        t.status,
                    ])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn query(&self, q: &LibraryQuery) -> SqlResult<Vec<RecordingSummary>> {
        let limit = q.limit.unwrap_or(500) as i64;
        let offset = q.offset.unwrap_or(0) as i64;
        let fts_expr = q.q.as_deref().and_then(build_fts_query);
        let speaker_needle: Option<String> = q
            .speaker
            .as_deref()
            .map(normalize_speaker_key)
            .filter(|s| !s.is_empty());

        let mut results = Vec::new();
        if let Some(expr) = fts_expr {
            let mut stmt = self.conn.prepare(
                "SELECT r.id, r.path, r.title, r.title_source, r.started_at, r.duration_s,
                        r.source, r.category_id, r.group_id, r.speakers_json,
                        r.has_transcript, r.has_summary, r.has_analysis, r.has_assistant_chat,
                        r.has_audio, r.tracks_json, r.kb_export_path, r.transcript_phase,
                        snippet(recordings_fts, -1, '<mark>', '</mark>', '…', 18) AS snip
                 FROM recordings_fts
                 JOIN recordings r ON r.id = recordings_fts.id
                 WHERE recordings_fts MATCH ?1
                   AND (?2 IS NULL OR r.category_id = ?2)
                   AND (?3 IS NULL OR r.group_id = ?3)
                   AND (?4 IS NULL OR EXISTS (
                       SELECT 1 FROM recording_speakers rs
                       WHERE rs.recording_id = r.id AND rs.speaker_lower = ?4
                   ))
                 ORDER BY r.started_at DESC
                 LIMIT ?5 OFFSET ?6",
            )?;
            let rows = stmt.query_map(
                params![expr, q.category_id, q.group_id, speaker_needle, limit, offset],
                row_to_summary,
            )?;
            for r in rows {
                results.push(r?);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT r.id, r.path, r.title, r.title_source, r.started_at, r.duration_s,
                        r.source, r.category_id, r.group_id, r.speakers_json,
                        r.has_transcript, r.has_summary, r.has_analysis, r.has_assistant_chat,
                        r.has_audio, r.tracks_json, r.kb_export_path, r.transcript_phase,
                        NULL AS snip
                 FROM recordings r
                 WHERE (?1 IS NULL OR r.category_id = ?1)
                   AND (?2 IS NULL OR r.group_id = ?2)
                   AND (?3 IS NULL OR EXISTS (
                       SELECT 1 FROM recording_speakers rs
                       WHERE rs.recording_id = r.id AND rs.speaker_lower = ?3
                   ))
                 ORDER BY r.started_at DESC
                 LIMIT ?4 OFFSET ?5",
            )?;
            let rows = stmt.query_map(
                params![q.category_id, q.group_id, speaker_needle, limit, offset],
                row_to_summary,
            )?;
            for r in rows {
                results.push(r?);
            }
        }

        Ok(results)
    }

    pub fn summary_stats(&self) -> SqlResult<DbStats> {
        let (total, transcribed, dur): (i64, i64, f64) = self.conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(has_transcript), 0), COALESCE(SUM(duration_s), 0.0) FROM recordings",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;

        let mut cat_stmt = self.conn.prepare(
            "SELECT DISTINCT category_id FROM recordings WHERE category_id IS NOT NULL AND category_id != '' ORDER BY category_id",
        )?;
        let categories: Vec<String> = cat_stmt
            .query_map([], |r| r.get(0))?
            .filter_map(Result::ok)
            .collect();

        let mut spk_stmt = self
            .conn
            .prepare("SELECT speakers_json FROM recordings WHERE has_transcript = 1")?;
        let mut spk_set = HashSet::new();
        for raw in spk_stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .flatten()
        {
            if let Ok(list) = serde_json::from_str::<Vec<String>>(&raw) {
                for s in list {
                    let norm: String = s.nfc().collect();
                    if !norm.starts_with("Спикер ")
                        && norm != "Собеседник"
                        && norm != "Неизвестный"
                    {
                        spk_set.insert(norm);
                    }
                }
            }
        }
        let mut speakers: Vec<String> = spk_set.into_iter().collect();
        speakers.sort();

        Ok(DbStats {
            total: total as usize,
            transcribed: transcribed as usize,
            total_duration_s: dur,
            categories,
            speakers,
        })
    }

    pub fn needs_action_items_backfill(&self) -> SqlResult<bool> {
        let done: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM meta_flags WHERE key = 'action_items_backfilled_v1')",
            [],
            |r| r.get(0),
        )?;
        if done {
            return Ok(false);
        }
        let has_summaries: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM recordings WHERE has_summary = 1 OR has_analysis = 1)",
            [],
            |r| r.get(0),
        )?;
        Ok(has_summaries)
    }

    pub fn mark_action_items_backfilled(&self) -> SqlResult<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO meta_flags (key, value) VALUES ('action_items_backfilled_v1', '1')",
            [],
        )?;
        Ok(())
    }

    pub fn recordings_needing_task_scan(&self) -> SqlResult<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT id FROM recordings WHERE has_summary = 1 OR has_analysis = 1 ORDER BY started_at DESC",
        )?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    }

    pub fn list_indexed_action_items(&self) -> SqlResult<Vec<ActionItem>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, recording_id, recording_title, recording_started_at, group_id,
                    who, what, due, at_s, default_status
             FROM action_items
             ORDER BY recording_started_at DESC, id ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let started_at: String = r.get(3)?;
            Ok(ActionItem {
                id: r.get(0)?,
                recording_id: r.get(1)?,
                recording_title: r.get(2)?,
                recording_started_at: started_at.clone(),
                group_id: r.get(4)?,
                who: r.get(5)?,
                what: r.get(6)?,
                due: r.get(7)?,
                at_s: r.get(8)?,
                status: r.get(9)?,
                is_manual: false,
                created_at: started_at,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Последние `limit` встреч с участием указанного спикера (для «Брифинга по голосу»).
    pub fn speaker_recent_meetings(
        &self,
        speaker_name: &str,
        limit: usize,
    ) -> SqlResult<Vec<BriefingMeeting>> {
        let norm = normalize_speaker_key(speaker_name);
        if norm.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT r.id, r.title, r.started_at, f.summary_text
             FROM recordings r
             JOIN recording_speakers rs ON rs.recording_id = r.id
             LEFT JOIN recordings_fts f ON f.id = r.id
             WHERE rs.speaker_lower = ?1
             ORDER BY r.started_at DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![norm, limit as i64], |r| {
            let summary_text: Option<String> = r.get(3)?;
            let snippet = summary_text
                .as_deref()
                .and_then(first_meaningful_summary_line);
            Ok(BriefingMeeting {
                id: r.get(0)?,
                title: r.get(1)?,
                started_at: r.get(2)?,
                snippet,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }
}

fn first_meaningful_summary_line(summary_md: &str) -> Option<String> {
    for line in summary_md.lines() {
        let t = line.trim();
        if t.is_empty()
            || t.starts_with('#')
            || t.starts_with('|')
            || t.starts_with("---")
            || t.starts_with("```")
        {
            continue;
        }
        let clean = t
            .trim_start_matches("- ")
            .trim_start_matches("* ")
            .replace("**", "")
            .trim()
            .to_string();
        if clean.chars().count() >= 15 {
            let mut clipped: String = clean.chars().take(180).collect();
            if clean.chars().count() > 180 {
                clipped.push('…');
            }
            return Some(clipped);
        }
    }
    None
}

fn row_to_summary(row: &rusqlite::Row<'_>) -> SqlResult<RecordingSummary> {
    let speakers_json: String = row.get(9)?;
    let tracks_json: String = row.get(15)?;
    let speakers: Vec<String> = serde_json::from_str(&speakers_json).unwrap_or_default();
    let tracks: AvailableTracks = serde_json::from_str(&tracks_json).unwrap_or_default();
    let snip: Option<String> = row.get(18)?;
    let snippet = snip.filter(|s| !s.trim().is_empty());

    Ok(RecordingSummary {
        id: row.get(0)?,
        path: row.get(1)?,
        title: row.get(2)?,
        title_source: row.get(3)?,
        started_at: row.get(4)?,
        duration_s: row.get(5)?,
        source: row.get(6)?,
        category_id: row.get(7)?,
        group_id: row.get(8)?,
        speakers,
        has_transcript: row.get::<_, i32>(10)? != 0,
        has_summary: row.get::<_, i32>(11)? != 0,
        has_analysis: row.get::<_, i32>(12)? != 0,
        has_assistant_chat: row.get::<_, i32>(13)? != 0,
        has_audio: row.get::<_, i32>(14)? != 0,
        tracks,
        kb_export_path: row.get(16)?,
        transcript_phase: row.get(17)?,
        snippet,
    })
}

/// Нормализовать текст для записи в FTS5: NFC + замена `ё`/`Ё` на `е`/`Е`.
pub fn normalize_fts_text(raw: &str) -> String {
    raw.nfc()
        .map(|c| match c {
            'ё' => 'е',
            'Ё' => 'Е',
            other => other,
        })
        .collect()
}

fn normalize_speaker_key(raw: &str) -> String {
    raw.trim().nfc().collect::<String>().to_lowercase()
}

/// Заполнить `recording_speakers` для существующей БД `index-v1.db`, созданной до появления этой таблицы.
fn backfill_recording_speakers(conn: &mut Connection) -> SqlResult<()> {
    let has_recordings: bool =
        conn.query_row("SELECT EXISTS(SELECT 1 FROM recordings)", [], |r| r.get(0))?;
    if !has_recordings {
        return Ok(());
    }
    let has_speakers: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM recording_speakers)",
        [],
        |r| r.get(0),
    )?;
    if has_speakers {
        return Ok(());
    }

    let rows: Vec<(String, String)> = {
        let mut stmt = conn.prepare("SELECT id, speakers_json FROM recordings")?;
        let collected = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .filter_map(Result::ok)
            .collect();
        collected
    };

    let tx = conn.transaction()?;
    {
        let mut ins = tx.prepare(
            "INSERT OR IGNORE INTO recording_speakers (recording_id, speaker_lower) VALUES (?1, ?2)",
        )?;
        for (rec_id, raw_json) in rows {
            if let Ok(list) = serde_json::from_str::<Vec<String>>(&raw_json) {
                for spk in list {
                    let norm = normalize_speaker_key(&spk);
                    if !norm.is_empty() {
                        ins.execute(params![rec_id, norm])?;
                    }
                }
            }
        }
    }
    tx.commit()?;
    Ok(())
}

/// Безопасный FTS5-запрос: нормализует NFC и `ё -> е`, разбивает ввод на слова и включает префиксный поиск.
pub fn build_fts_query(raw: &str) -> Option<String> {
    let normalized = normalize_fts_text(raw);
    let tokens: Vec<String> = normalized
        .split_whitespace()
        .map(|tok| {
            tok.chars()
                .filter(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
                .collect::<String>()
        })
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{t}\"*"))
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" AND "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn make_scanned(
        id: &str,
        started_at: &str,
        title: &str,
        speakers: &[&str],
        transcript_text: &str,
        summary_text: &str,
    ) -> ScannedRecording {
        ScannedRecording {
            summary: RecordingSummary {
                id: id.into(),
                path: format!("/tmp/{id}"),
                title: title.into(),
                title_source: "user".into(),
                started_at: started_at.into(),
                duration_s: 60.0,
                source: "record".into(),
                category_id: None,
                group_id: None,
                speakers: speakers.iter().map(|s| (*s).to_string()).collect(),
                has_transcript: !transcript_text.is_empty(),
                has_summary: !summary_text.is_empty(),
                has_analysis: false,
                has_assistant_chat: false,
                has_audio: true,
                tracks: AvailableTracks::default(),
                kb_export_path: None,
                transcript_phase: None,
                snippet: None,
            },
            transcript_text: transcript_text.into(),
            summary_text: summary_text.into(),
            action_items: vec![],
            mtime_key: 1,
        }
    }

    #[test]
    fn fts_searches_cyrillic_yo_as_ye_preserving_display_text() {
        let mut db = IndexDb::open_in_memory().unwrap();
        let rec = make_scanned(
            "2026-12-15_10-00",
            "2026-12-15T10:00:00",
            "Квартальный Отчёт",
            &["Фёдор"],
            "Обсуждали съёмку и приёмку релиза",
            "Итоговый расчёт готов",
        );
        db.apply_diff(&[rec], &[]).unwrap();

        // "отчет" находит "Отчёт", при этом display title сохраняет оригинальную "ё"
        let hits = db
            .query(&LibraryQuery {
                q: Some("отчет".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Квартальный Отчёт");

        // "съемк" находит "съёмку"
        let hits2 = db
            .query(&LibraryQuery {
                q: Some("съемк".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hits2.len(), 1);

        // Обратный случай: запрос с "ё" находит текст с "е"
        let rec2 = make_scanned(
            "2026-12-15_11-00",
            "2026-12-15T11:00:00",
            "План",
            &["Анна"],
            "Еженедельный разбор систем",
            "",
        );
        db.apply_diff(&[rec2], &[]).unwrap();
        let hits3 = db
            .query(&LibraryQuery {
                q: Some("Ёженед".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hits3.len(), 1);
        assert_eq!(hits3[0].id, "2026-12-15_11-00");
    }

    #[test]
    fn fts_snippet_highlights_title_and_summary_matches() {
        let mut db = IndexDb::open_in_memory().unwrap();
        let rec = make_scanned(
            "2026-12-15_12-00",
            "2026-12-15T12:00:00",
            "Архитектура оркестратора",
            &["Илья"],
            "Обсуждали логи и метрики",
            "Решили мигрировать кластер на новую схему",
        );
        db.apply_diff(&[rec], &[]).unwrap();

        // Совпадение только в title должно вернуть сниппет с <mark>
        let by_title = db
            .query(&LibraryQuery {
                q: Some("оркестрат".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(by_title.len(), 1);
        let snip = by_title[0].snippet.as_deref().unwrap_or("");
        assert!(
            snip.contains("<mark>") && snip.contains("</mark>"),
            "Ожидали <mark> в сниппете по title, получили: {snip:?}"
        );

        // Совпадение только в summary_text также возвращает сниппет с <mark>
        let by_summary = db
            .query(&LibraryQuery {
                q: Some("мигрировать".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(by_summary.len(), 1);
        let snip2 = by_summary[0].snippet.as_deref().unwrap_or("");
        assert!(
            snip2.contains("<mark>") && snip2.contains("</mark>"),
            "Ожидали <mark> в сниппете по summary, получили: {snip2:?}"
        );
    }

    #[test]
    fn speaker_filter_is_applied_before_limit_and_offset() {
        let mut db = IndexDb::open_in_memory().unwrap();
        let recs = vec![
            make_scanned("r5", "2026-12-15T15:00:00", "Пятая", &["Анна"], "тест", ""),
            make_scanned("r4", "2026-12-15T14:00:00", "Четвёртая", &["Анна"], "тест", ""),
            make_scanned("r3", "2026-12-15T13:00:00", "Третья", &["Анна"], "тест", ""),
            make_scanned("r2", "2026-12-15T12:00:00", "Вторая", &["Иван"], "тест", ""),
            make_scanned("r1", "2026-12-15T11:00:00", "Первая", &["Иван"], "тест", ""),
        ];
        db.apply_diff(&recs, &[]).unwrap();

        // Без FTS: limit=2 при фильтре по Ивану должен вернуть r2 и r1 (а не пустой список!)
        let hits = db
            .query(&LibraryQuery {
                speaker: Some("иван".into()),
                limit: Some(2),
                ..Default::default()
            })
            .unwrap();
        let ids: Vec<&str> = hits.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, vec!["r2", "r1"]);

        // С FTS + speaker + limit + offset
        let hits_fts = db
            .query(&LibraryQuery {
                q: Some("тест".into()),
                speaker: Some("ИВАН".into()),
                limit: Some(1),
                offset: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hits_fts.len(), 1);
        assert_eq!(hits_fts[0].id, "r1");
    }

    #[test]
    fn backfills_recording_speakers_for_existing_db() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("index-v1.db");
        {
            let mut db = IndexDb::open(&db_path).unwrap();
            let rec = make_scanned("legacy-1", "2026-12-10T10:00:00", "Старая", &["Олег"], "привет", "");
            db.apply_diff(&[rec], &[]).unwrap();
            // Имитируем старую БД, в которой таблица recording_speakers пуста
            db.conn.execute("DELETE FROM recording_speakers", []).unwrap();
        }
        let reopened = IndexDb::open(&db_path).unwrap();
        let hits = reopened
            .query(&LibraryQuery {
                speaker: Some("олег".into()),
                limit: Some(10),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "legacy-1");
    }
}
