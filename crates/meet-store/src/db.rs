//! SQLite + FTS5 кэш-индекс поверх папок записей.

use crate::reader::ScannedRecording;
use meet_core::{AvailableTracks, LibraryQuery, RecordingSummary};
use rusqlite::{params, Connection, Result as SqlResult};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use unicode_normalization::UnicodeNormalization;

const SCHEMA_SQL: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;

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
        let conn = Connection::open(path)?;
        conn.execute_batch(SCHEMA_SQL)?;
        Ok(Self { conn })
    }

    pub fn open_in_memory() -> SqlResult<Self> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(SCHEMA_SQL)?;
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
            for id in removed_ids {
                del_rec.execute(params![id])?;
                del_fts.execute(params![id])?;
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
                let speakers_joined = s.speakers.join(" ");
                ins_fts.execute(params![
                    s.id,
                    s.title,
                    speakers_joined,
                    item.transcript_text,
                    item.summary_text,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn query(&self, q: &LibraryQuery) -> SqlResult<Vec<RecordingSummary>> {
        let limit = q.limit.unwrap_or(500) as i64;
        let offset = q.offset.unwrap_or(0) as i64;
        let fts_expr = q
            .q
            .as_deref()
            .and_then(build_fts_query);

        let mut results = Vec::new();
        if let Some(expr) = fts_expr {
            let mut stmt = self.conn.prepare(
                "SELECT r.id, r.path, r.title, r.title_source, r.started_at, r.duration_s,
                        r.source, r.category_id, r.group_id, r.speakers_json,
                        r.has_transcript, r.has_summary, r.has_analysis, r.has_assistant_chat,
                        r.has_audio, r.tracks_json, r.kb_export_path, r.transcript_phase,
                        snippet(recordings_fts, 3, '<mark>', '</mark>', '…', 18) AS snip
                 FROM recordings_fts
                 JOIN recordings r ON r.id = recordings_fts.id
                 WHERE recordings_fts MATCH ?1
                   AND (?2 IS NULL OR r.category_id = ?2)
                   AND (?3 IS NULL OR r.group_id = ?3)
                 ORDER BY r.started_at DESC
                 LIMIT ?4 OFFSET ?5",
            )?;
            let rows = stmt.query_map(
                params![expr, q.category_id, q.group_id, limit, offset],
                row_to_summary,
            )?;
            for r in rows {
                results.push(r?);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT id, path, title, title_source, started_at, duration_s,
                        source, category_id, group_id, speakers_json,
                        has_transcript, has_summary, has_analysis, has_assistant_chat,
                        has_audio, tracks_json, kb_export_path, transcript_phase,
                        NULL AS snip
                 FROM recordings
                 WHERE (?1 IS NULL OR category_id = ?1)
                   AND (?2 IS NULL OR group_id = ?2)
                 ORDER BY started_at DESC
                 LIMIT ?3 OFFSET ?4",
            )?;
            let rows = stmt.query_map(
                params![q.category_id, q.group_id, limit, offset],
                row_to_summary,
            )?;
            for r in rows {
                results.push(r?);
            }
        }

        if let Some(ref spk_filter) = q.speaker {
            let needle = spk_filter.trim().to_lowercase();
            if !needle.is_empty() {
                results.retain(|r| r.speakers.iter().any(|s| s.to_lowercase() == needle));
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

/// Безопасный FTS5-запрос: разбивает ввод на слова и включает префиксный поиск.
pub fn build_fts_query(raw: &str) -> Option<String> {
    let tokens: Vec<String> = raw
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
