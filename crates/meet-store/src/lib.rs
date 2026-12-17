//! Хранилище Meet 1.0: SQLite FTS5 индекс, чтение архива 0.6.x и база голосов.

pub mod db;
pub mod kb_export;
pub mod reader;
pub mod speakers;
pub mod tasks;
pub mod voices;

pub use kb_export::{ExportResult, KbRelocateItem, KbRelocatePreview, KbRelocateResult};
pub use speakers::{SpeakerPanelData, SpeakerStats, VoiceSuggestion};

use crate::db::IndexDb;
use meet_core::paths::write_atomic;
use meet_core::{
    ActionItem, ActionItemsFilter, AgendaItem, AppPaths, CategoryRef, LibraryQuery, LibraryStats,
    RecordingDetail, RecordingSummary, Settings, SlideCapture, SpeakerBriefing, VoiceProfile,
};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};
use std::time::Instant;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("Ошибка SQLite: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("Ошибка ввода-вывода: {0}")]
    Io(#[from] std::io::Error),
    #[error("Ошибка JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Запись не найдена: {0}")]
    NotFound(String),
}

pub type StoreResult<T> = Result<T, StoreError>;

pub struct Store {
    recordings_dir: RwLock<PathBuf>,
    voices_dir: RwLock<PathBuf>,
    db: Mutex<IndexDb>,
}

impl Store {
    pub fn open(paths: &AppPaths, settings: &Settings) -> StoreResult<Self> {
        let recordings_dir = settings.recordings_dir(paths);
        let voices_dir = settings.voices_dir(paths);
        let db = IndexDb::open(&paths.index_db_path())?;
        Ok(Self {
            recordings_dir: RwLock::new(recordings_dir),
            voices_dir: RwLock::new(voices_dir),
            db: Mutex::new(db),
        })
    }

    pub fn open_custom(
        recordings_dir: PathBuf,
        voices_dir: PathBuf,
        db_path: Option<&Path>,
    ) -> StoreResult<Self> {
        let db = match db_path {
            Some(p) => IndexDb::open(p)?,
            None => IndexDb::open_in_memory()?,
        };
        Ok(Self {
            recordings_dir: RwLock::new(recordings_dir),
            voices_dir: RwLock::new(voices_dir),
            db: Mutex::new(db),
        })
    }

    pub fn recordings_dir(&self) -> PathBuf {
        self.recordings_dir.read().unwrap().clone()
    }

    pub fn voices_dir(&self) -> PathBuf {
        self.voices_dir.read().unwrap().clone()
    }

    /// Обновить пути папок записей и голосов при смене настроек без перезапуска.
    pub fn update_dirs(&self, recordings_dir: PathBuf, voices_dir: PathBuf) -> bool {
        let mut rec_lock = self.recordings_dir.write().unwrap();
        let mut v_lock = self.voices_dir.write().unwrap();
        let changed = *rec_lock != recordings_dir || *v_lock != voices_dir;
        *rec_lock = recordings_dir;
        *v_lock = voices_dir;
        changed
    }

    /// Инкрементально синхронизировать SQLite-индекс с папкой записей на диске.
    pub fn sync(&self) -> StoreResult<LibraryStats> {
        let t0 = Instant::now();
        let recordings_dir = self.recordings_dir();
        let existing = {
            let db = self.db.lock().unwrap();
            db.existing_mtimes()?
        };

        let mut seen = HashSet::new();
        let mut to_upsert = Vec::new();

        if recordings_dir.is_dir() {
            if let Ok(entries) = fs::read_dir(&recordings_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if !reader::is_recording_dir(&path) {
                        continue;
                    }
                    let Some(id) = path.file_name().and_then(|n| n.to_str()).map(String::from)
                    else {
                        continue;
                    };
                    seen.insert(id.clone());
                    let mtime = reader::folder_mtime_key(&path);
                    if existing.get(&id).copied() == Some(mtime) {
                        continue;
                    }
                    if let Some(scanned) = reader::scan_recording(&path) {
                        to_upsert.push(scanned);
                    }
                }
            }
        }

        let removed: Vec<String> = existing
            .keys()
            .filter(|id| !seen.contains(*id))
            .cloned()
            .collect();

        // Одноразовый backfill задач для уже проиндексированных встреч после обновления БД
        let backfill_ids = {
            let db = self.db.lock().unwrap();
            if db.needs_action_items_backfill()? {
                db.recordings_needing_task_scan()?
            } else {
                Vec::new()
            }
        };
        if !backfill_ids.is_empty() {
            let already_queued: HashSet<String> =
                to_upsert.iter().map(|s| s.summary.id.clone()).collect();
            for id in backfill_ids {
                if !already_queued.contains(&id) && seen.contains(&id) {
                    let path = recordings_dir.join(&id);
                    if let Some(scanned) = reader::scan_recording(&path) {
                        to_upsert.push(scanned);
                    }
                }
            }
        }

        let stats = {
            let mut db = self.db.lock().unwrap();
            db.apply_diff(&to_upsert, &removed)?;
            let _ = db.mark_action_items_backfilled();
            db.summary_stats()?
        };

        let voices_count = self.list_voices()?.len();
        Ok(LibraryStats {
            total_recordings: stats.total,
            transcribed_count: stats.transcribed,
            total_duration_s: stats.total_duration_s,
            voices_count,
            categories: stats.categories,
            speakers: stats.speakers,
            indexed_in_ms: t0.elapsed().as_millis() as u64,
        })
    }

    pub fn list_recordings(&self, query: &LibraryQuery) -> StoreResult<Vec<RecordingSummary>> {
        let db = self.db.lock().unwrap();
        Ok(db.query(query)?)
    }

    pub fn recording_dir(&self, id: &str) -> StoreResult<PathBuf> {
        if id.is_empty() || id.contains(['/', '\\']) || id == "." || id == ".." {
            return Err(StoreError::NotFound(id.to_string()));
        }
        let dir = self.recordings_dir().join(id);
        if dir.is_dir() {
            Ok(dir)
        } else {
            Err(StoreError::NotFound(id.to_string()))
        }
    }

    pub fn get_recording_detail(&self, id: &str) -> StoreResult<RecordingDetail> {
        let dir = self.recording_dir(id)?;
        reader::load_detail(&dir).ok_or_else(|| StoreError::NotFound(id.to_string()))
    }

    pub fn resolve_audio_file(&self, id: &str, track: &str) -> StoreResult<PathBuf> {
        let dir = self.recording_dir(id)?;
        reader::resolve_audio_file(&dir, track)
            .ok_or_else(|| StoreError::NotFound(format!("{id}/{track}")))
    }

    pub fn rename_recording(&self, id: &str, title: &str) -> StoreResult<RecordingSummary> {
        let dir = self.recording_dir(id)?;
        let mut meta = reader::read_meta_checked(&dir)?;
        let trimmed = title.trim();
        if trimmed.is_empty() {
            meta.title = None;
            meta.title_source = Some("auto".into());
        } else {
            meta.title = Some(trimmed.to_string());
            meta.title_source = Some("user".into());
        }
        let bytes = serde_json::to_vec_pretty(&meta)?;
        write_atomic(&dir.join("meta.json"), &bytes)?;
        self.reindex_one(&dir)
    }

    pub fn set_category(&self, id: &str, category_id: Option<String>) -> StoreResult<RecordingSummary> {
        let dir = self.recording_dir(id)?;
        let mut meta = reader::read_meta_checked(&dir)?;
        meta.category = Some(CategoryRef {
            id: category_id.filter(|s| !s.trim().is_empty()),
            source: Some("user".into()),
            confidence: None,
            extra: Default::default(),
        });
        let bytes = serde_json::to_vec_pretty(&meta)?;
        write_atomic(&dir.join("meta.json"), &bytes)?;
        self.reindex_one(&dir)
    }

    pub fn set_group(&self, id: &str, group_id: Option<String>) -> StoreResult<RecordingSummary> {
        let dir = self.recording_dir(id)?;
        let mut meta = reader::read_meta_checked(&dir)?;
        meta.group = group_id
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let bytes = serde_json::to_vec_pretty(&meta)?;
        write_atomic(&dir.join("meta.json"), &bytes)?;
        self.reindex_one(&dir)
    }

    pub fn reindex_id(&self, id: &str) -> StoreResult<RecordingSummary> {
        let dir = self.recording_dir(id)?;
        self.reindex_one(&dir)
    }

    /// Импортировать внешний аудиофайл в новую папку записи и сразу добавить в SQLite-индекс.
    pub fn import_audio_file(&self, src_path: &Path) -> StoreResult<RecordingSummary> {
        if !src_path.is_file() {
            return Err(StoreError::NotFound(src_path.display().to_string()));
        }
        let ext = src_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("wav")
            .to_ascii_lowercase();
        let stem = src_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Импорт")
            .trim()
            .to_string();

        let recordings_dir = self.recordings_dir();
        fs::create_dir_all(&recordings_dir)?;
        let now = chrono::Local::now();
        let base_id = format!("{}_import", now.format("%Y-%m-%d_%H-%M"));
        let mut id = base_id.clone();
        let mut suffix = 2usize;
        while recordings_dir.join(&id).exists() {
            id = format!("{base_id}_{suffix}");
            suffix += 1;
        }

        let dest_dir = recordings_dir.join(&id);
        fs::create_dir_all(&dest_dir)?;
        fs::copy(src_path, dest_dir.join(format!("source.{ext}")))?;

        let meta = meet_core::RecordingMeta {
            title: Some(stem),
            title_source: Some("user".into()),
            source: Some("import".into()),
            ..Default::default()
        };
        let bytes = serde_json::to_vec_pretty(&meta)?;
        write_atomic(&dest_dir.join("meta.json"), &bytes)?;

        self.reindex_one(&dest_dir)
    }

    fn reindex_one(&self, dir: &Path) -> StoreResult<RecordingSummary> {
        let scanned = reader::scan_recording(dir)
            .ok_or_else(|| StoreError::NotFound(dir.display().to_string()))?;
        let summary = scanned.summary.clone();
        let mut db = self.db.lock().unwrap();
        db.apply_diff(&[scanned], &[])?;
        Ok(summary)
    }

    pub fn list_voices(&self) -> StoreResult<Vec<VoiceProfile>> {
        Ok(voices::list_voices(&self.voices_dir()))
    }

    pub fn set_voice_role(&self, name: &str, role: Option<String>) -> StoreResult<()> {
        voices::set_voice_role(&self.voices_dir(), name, role)?;
        Ok(())
    }

    pub fn rename_voice(&self, old_name: &str, new_name: &str) -> StoreResult<()> {
        voices::rename_voice(&self.voices_dir(), old_name, new_name)?;
        self.propagate_speaker_rename(old_name, new_name);
        Ok(())
    }

    pub fn delete_voice(&self, name: &str) -> StoreResult<()> {
        voices::delete_voice(&self.voices_dir(), name)?;
        Ok(())
    }

    pub fn merge_voices(&self, from_name: &str, to_name: &str) -> StoreResult<()> {
        voices::merge_voices(&self.voices_dir(), from_name, to_name)?;
        self.propagate_speaker_rename(from_name, to_name);
        Ok(())
    }

    pub fn voice_avatar_path(&self, name: &str) -> Option<PathBuf> {
        voices::find_voice_avatar(&self.voices_dir(), name)
    }

    pub fn set_voice_avatar(&self, name: &str, src_path: &Path) -> StoreResult<()> {
        voices::set_voice_avatar(&self.voices_dir(), name, src_path)?;
        Ok(())
    }

    pub fn delete_voice_avatar(&self, name: &str) -> StoreResult<()> {
        voices::delete_voice_avatar(&self.voices_dir(), name)?;
        Ok(())
    }

    /// Обновить имя спикера во всех записях библиотеки после переименования или слияния голоса.
    fn propagate_speaker_rename(&self, old_name: &str, new_name: &str) {
        let query = LibraryQuery {
            speaker: Some(old_name.to_string()),
            limit: Some(5000),
            ..Default::default()
        };
        let Ok(list) = self.list_recordings(&query) else {
            return;
        };
        for rec in list {
            if let Ok(dir) = self.recording_dir(&rec.id) {
                if let Ok(n) = speakers::rename_recording_speaker(
                    &dir,
                    &self.voices_dir(),
                    &rec.id,
                    old_name,
                    new_name,
                    false,
                ) {
                    if n > 0 {
                        let _ = self.reindex_id(&rec.id);
                    }
                }
            }
        }
    }

    pub fn list_recording_speakers(&self, id: &str) -> StoreResult<SpeakerPanelData> {
        let dir = self.recording_dir(id)?;
        speakers::list_recording_speakers(&dir, &self.voices_dir())
    }

    pub fn rename_recording_speaker(
        &self,
        id: &str,
        old_name: &str,
        new_name: &str,
        save_to_voice_db: bool,
    ) -> StoreResult<usize> {
        let dir = self.recording_dir(id)?;
        let n = speakers::rename_recording_speaker(
            &dir,
            &self.voices_dir(),
            id,
            old_name,
            new_name,
            save_to_voice_db,
        )?;
        self.reindex_id(id)?;
        Ok(n)
    }

    pub fn relabel_recording_segments(
        &self,
        id: &str,
        indices: &[usize],
        new_speaker: &str,
    ) -> StoreResult<usize> {
        let dir = self.recording_dir(id)?;
        let n = speakers::relabel_recording_segments(&dir, indices, new_speaker)?;
        if n > 0 {
            self.reindex_id(id)?;
        }
        Ok(n)
    }

    pub fn export_transcript_format(&self, id: &str, format: &str) -> StoreResult<String> {
        let detail = self.get_recording_detail(id)?;
        let tr = detail.transcript.ok_or_else(|| {
            StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "Расшифровка ещё не создана",
            ))
        })?;
        let title = detail.meta.title.as_deref().unwrap_or(id);
        let out = match format.trim().to_ascii_lowercase().as_str() {
            "txt" | "text" => speakers::format_transcript_txt(&tr.segments),
            "srt" => speakers::format_transcript_srt(&tr.segments),
            _ => speakers::format_transcript_md(title, &tr.segments),
        };
        Ok(out)
    }

    pub fn undo_speaker_edit(&self, id: &str) -> StoreResult<bool> {
        let dir = self.recording_dir(id)?;
        let ok = speakers::undo_speaker_edit(&dir)?;
        if ok {
            self.reindex_id(id)?;
        }
        Ok(ok)
    }

    pub fn edit_segment_text(&self, id: &str, index: usize, text: &str) -> StoreResult<bool> {
        let dir = self.recording_dir(id)?;
        let ok = speakers::edit_segment_text(&dir, index, text)?;
        if ok {
            self.reindex_id(id)?;
        }
        Ok(ok)
    }

    pub fn export_to_kb(
        &self,
        id: &str,
        export_settings: &meet_core::settings::ExportSettings,
        force: bool,
    ) -> StoreResult<ExportResult> {
        let dir = self.recording_dir(id)?;
        let res = kb_export::export_to_kb(&dir, id, export_settings, force)?;
        self.reindex_id(id)?;
        Ok(res)
    }

    pub fn preview_kb_relocate(
        &self,
        export_settings: &meet_core::settings::ExportSettings,
    ) -> StoreResult<KbRelocatePreview> {
        kb_export::preview_kb_relocate(&self.recordings_dir(), export_settings)
    }

    pub fn run_kb_relocate(
        &self,
        export_settings: &meet_core::settings::ExportSettings,
    ) -> StoreResult<KbRelocateResult> {
        let rec_dir = self.recordings_dir();
        let (res, touched) = kb_export::run_kb_relocate(&rec_dir, export_settings)?;
        for id in touched {
            let _ = self.reindex_id(&id);
        }
        Ok(res)
    }

    pub fn delete_recording(&self, id: &str) -> StoreResult<()> {
        let dir = self.recording_dir(id)?;
        if dir.is_dir() {
            fs::remove_dir_all(&dir)?;
        }
        let mut db = self.db.lock().unwrap();
        db.apply_diff(&[], &[id.to_string()])?;
        Ok(())
    }

    // ── Сквозной трекер обещаний и задач ──────────────────────────────────

    /// Получить все задачи и обещания из встреч + ручные с наложенными статусами.
    pub fn list_action_items(&self, filter: &ActionItemsFilter) -> StoreResult<Vec<ActionItem>> {
        let indexed = {
            let db = self.db.lock().unwrap();
            db.list_indexed_action_items()?
        };
        let state = tasks::load_tasks_state(&self.recordings_dir());
        let mut combined: Vec<ActionItem> = Vec::with_capacity(indexed.len() + state.manual_items.len());
        for mut item in indexed {
            if let Some(st) = state.statuses.get(&item.id) {
                item.status = st.clone();
            }
            combined.push(item);
        }
        for mut m in state.manual_items {
            if let Some(st) = state.statuses.get(&m.id) {
                m.status = st.clone();
            }
            combined.push(m);
        }
        // Сортируем: сначала свежие по дате встречи/создания
        combined.sort_by(|a, b| {
            b.recording_started_at
                .cmp(&a.recording_started_at)
                .then_with(|| b.created_at.cmp(&a.created_at))
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(tasks::filter_action_items(combined, filter))
    }

    /// Обновить статус задачи (`open` | `done` | `dismissed`) — сохраняется в `.meet-tasks-state.json`.
    pub fn set_action_item_status(&self, id: &str, status: &str) -> StoreResult<()> {
        let norm = match status.trim().to_ascii_lowercase().as_str() {
            "done" => "done",
            "dismissed" => "dismissed",
            _ => "open",
        };
        let rec_dir = self.recordings_dir();
        let mut state = tasks::load_tasks_state(&rec_dir);
        state.statuses.insert(id.to_string(), norm.to_string());
        for m in &mut state.manual_items {
            if m.id == id {
                m.status = norm.to_string();
            }
        }
        tasks::save_tasks_state(&rec_dir, &state)?;
        Ok(())
    }

    /// Добавить ручную задачу (с привязкой к встрече или общую).
    pub fn add_manual_action_item(
        &self,
        who: String,
        what: String,
        due: Option<String>,
        recording_id: Option<String>,
        group_id: Option<String>,
    ) -> StoreResult<ActionItem> {
        let what_trim = what.trim().to_string();
        if what_trim.is_empty() {
            return Err(StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Текст задачи не может быть пустым",
            )));
        }
        let who_trim = {
            let w = who.trim();
            if w.is_empty() {
                "Вы".to_string()
            } else {
                w.to_string()
            }
        };
        let now = chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
        let (rec_id, rec_title, rec_started, resolved_group) = if let Some(ref rid) = recording_id {
            if let Ok(detail) = self.get_recording_detail(rid) {
                (
                    detail.summary.id,
                    detail.summary.title,
                    detail.summary.started_at,
                    group_id.or(detail.summary.group_id),
                )
            } else {
                (rid.clone(), rid.clone(), now.clone(), group_id)
            }
        } else {
            (String::new(), "Личная задача".to_string(), now.clone(), group_id)
        };

        let item = ActionItem {
            id: format!("m_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
            recording_id: rec_id,
            recording_title: rec_title,
            recording_started_at: rec_started,
            group_id: resolved_group,
            who: who_trim,
            what: what_trim,
            due: due.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()),
            at_s: None,
            status: "open".to_string(),
            is_manual: true,
            created_at: now,
        };

        let rec_dir = self.recordings_dir();
        let mut state = tasks::load_tasks_state(&rec_dir);
        state.manual_items.push(item.clone());
        tasks::save_tasks_state(&rec_dir, &state)?;
        Ok(item)
    }

    /// Удалить ручную задачу.
    pub fn delete_manual_action_item(&self, id: &str) -> StoreResult<bool> {
        let rec_dir = self.recordings_dir();
        let mut state = tasks::load_tasks_state(&rec_dir);
        let before = state.manual_items.len();
        state.manual_items.retain(|m| m.id != id);
        state.statuses.remove(id);
        let removed = state.manual_items.len() != before;
        if removed {
            tasks::save_tasks_state(&rec_dir, &state)?;
        }
        Ok(removed)
    }

    // ── Брифинг по голосу ─────────────────────────────────────────────────

    /// Собрать мгновенный брифинг по участнику из SQLite и базы голосов:
    /// роль + последние 3 встречи с ним + открытые задачи по нему или из этих встреч.
    pub fn build_speaker_briefing(
        &self,
        speaker_name: &str,
        detected_at_s: f64,
    ) -> StoreResult<Option<SpeakerBriefing>> {
        let trimmed = speaker_name.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }

        let role = voices::list_voices(&self.voices_dir())
            .into_iter()
            .find(|v| v.name.eq_ignore_ascii_case(trimmed) || v.name == trimmed)
            .and_then(|v| v.role)
            .filter(|r| !r.trim().is_empty());

        let recent_meetings = {
            let db = self.db.lock().unwrap();
            db.speaker_recent_meetings(trimmed, 3)?
        };

        let recent_ids: HashSet<String> = recent_meetings.iter().map(|m| m.id.clone()).collect();

        // Берём открытые задачи, назначенные на этого человека или из его последних встреч
        let all_open = self.list_action_items(&ActionItemsFilter {
            status: Some("open".to_string()),
            ..Default::default()
        })?;

        let mut open_tasks: Vec<ActionItem> = all_open
            .into_iter()
            .filter(|t| {
                tasks::matches_speaker_assignee(&t.who, trimmed)
                    || (!t.recording_id.is_empty() && recent_ids.contains(&t.recording_id))
            })
            .take(6)
            .collect();

        // Сначала задачи, назначенные напрямую на участника
        open_tasks.sort_by_key(|t| !tasks::matches_speaker_assignee(&t.who, trimmed));

        if recent_meetings.is_empty() && open_tasks.is_empty() && role.is_none() {
            return Ok(None);
        }

        Ok(Some(SpeakerBriefing {
            speaker: trimmed.to_string(),
            role,
            recent_meetings,
            open_tasks,
            detected_at_s,
        }))
    }

    // ── Слайды и повестка сохранённой встречи ─────────────────────────────

    pub fn list_recording_slides(&self, id: &str) -> StoreResult<Vec<SlideCapture>> {
        let dir = self.recording_dir(id)?;
        Ok(reader::read_slides(&dir))
    }

    pub fn get_recording_agenda(&self, id: &str) -> StoreResult<Vec<AgendaItem>> {
        let dir = self.recording_dir(id)?;
        Ok(reader::read_agenda(&dir))
    }

    pub fn save_recording_agenda(&self, id: &str, items: &[AgendaItem]) -> StoreResult<()> {
        let dir = self.recording_dir(id)?;
        let bytes = serde_json::to_vec_pretty(items)?;
        write_atomic(&dir.join("agenda.json"), &bytes)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn indexes_and_searches_06x_recording_folder() {
        let tmp = tempdir().unwrap();
        let recs = tmp.path().join("recordings");
        let voices_dir = tmp.path().join("voices");
        let rec_dir = recs.join("2026-12-15_10-16");
        fs::create_dir_all(&rec_dir).unwrap();
        fs::create_dir_all(&voices_dir).unwrap();

        fs::write(
            rec_dir.join("meta.json"),
            r#"{"title":"Синк по архитектуре","title_source":"user","category":{"id":"planning","source":"user"}}"#,
        )
        .unwrap();
        fs::write(
            rec_dir.join("transcript.json"),
            r#"{"version":1,"segments":[{"start":1.0,"end":5.5,"speaker":"Илья","text":"Переносим движок на Rust и ONNX"},{"start":6.0,"end":10.2,"speaker":"Вы","text":"Отлично, проверим ребаланс"}]}"#,
        )
        .unwrap();
        fs::write(
            rec_dir.join("words.json"),
            r#"{"version":1,"items":[[1.0,5.5,[[1.0,2.0," Переносим"],[2.1,3.2," движок"]]],[6.0,10.2,[[6.0,7.0," Отлично"]]]]}"#,
        )
        .unwrap();
        fs::write(
            voices_dir.join("Илья.json"),
            r#"{"role":"Тимлид","samples":[{"embedding":[0.1,0.2,0.3],"date":"2026-12-15"}]}"#,
        )
        .unwrap();

        let store = Store::open_custom(recs, voices_dir, None).unwrap();
        let stats = store.sync().unwrap();
        assert_eq!(stats.total_recordings, 1);
        assert_eq!(stats.transcribed_count, 1);
        assert_eq!(stats.voices_count, 1);
        assert!((stats.total_duration_s - 10.2).abs() < 0.01);

        // Префиксный поиск FTS5 по кириллице
        let hits = store
            .list_recordings(&LibraryQuery {
                q: Some("ребал".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "Синк по архитектуре");
        assert!(hits[0].snippet.as_deref().unwrap_or("").contains("<mark>"));

        // Полная карточка + слова 0.6.x
        let detail = store.get_recording_detail("2026-12-15_10-16").unwrap();
        assert_eq!(detail.transcript.as_ref().unwrap().segments.len(), 2);
        assert_eq!(detail.words.as_ref().unwrap()[0].len(), 2);

        // Переименование обновляет meta.json и индекс
        let updated = store.rename_recording("2026-12-15_10-16", "Новое имя").unwrap();
        assert_eq!(updated.title, "Новое имя");
        assert_eq!(updated.title_source, "user");

        // База голосов
        let voices = store.list_voices().unwrap();
        assert_eq!(voices.len(), 1);
        assert_eq!(voices[0].name, "Илья");
        assert_eq!(voices[0].role.as_deref(), Some("Тимлид"));
        assert_eq!(voices[0].embedding_dim, 3);
    }

    #[test]
    fn action_items_and_speaker_briefing_work_end_to_end() {
        let tmp = tempdir().unwrap();
        let recs = tmp.path().join("recordings");
        let voices_dir = tmp.path().join("voices");
        let rec_dir = recs.join("2026-12-16_11-00");
        fs::create_dir_all(&rec_dir).unwrap();
        fs::create_dir_all(&voices_dir).unwrap();

        fs::write(
            rec_dir.join("meta.json"),
            r#"{"title":"Ревью пайплайна","title_source":"user","group":"work"}"#,
        )
        .unwrap();
        fs::write(
            rec_dir.join("transcript.json"),
            r#"{"version":1,"segments":[{"start":10.0,"end":20.0,"speaker":"Егор","text":"Проверим сборку на Windows"}]}"#,
        )
        .unwrap();
        fs::write(
            rec_dir.join("summary.md"),
            "## Главное\nРазобрали ускорение распознавания и сборку инсталлятора.\n\n## Задачи\n\n| Кто | Что сделать | Срок | Таймкод |\n| --- | --- | --- | --- |\n| Егор | Проверить сборку на Windows | Завтра | [00:10] |\n| Вы | Обновить README | Пятница | [00:20] |\n",
        )
        .unwrap();
        fs::write(
            voices_dir.join("Егор.json"),
            r#"{"role":"Ведущий инженер","samples":[{"embedding":[0.2,0.4,0.6]}]}"#,
        )
        .unwrap();

        let store = Store::open_custom(recs, voices_dir, None).unwrap();
        store.sync().unwrap();

        let open = store
            .list_action_items(&ActionItemsFilter {
                status: Some("open".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(open.len(), 2);

        // Фильтр «Мои»
        let mine = store
            .list_action_items(&ActionItemsFilter {
                status: Some("open".into()),
                scope: Some("mine".into()),
                owner_name: Some("Андрей".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].who, "Вы");

        // Отметка выполнения переживает повторный sync
        let egor_task_id = open.iter().find(|t| t.who == "Егор").unwrap().id.clone();
        store.set_action_item_status(&egor_task_id, "done").unwrap();
        store.sync().unwrap();

        let still_open = store
            .list_action_items(&ActionItemsFilter {
                status: Some("open".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(still_open.len(), 1);

        // Ручная задача
        let manual = store
            .add_manual_action_item(
                "Егор".into(),
                "Прислать логи с тестового стенда".into(),
                Some("До вечера".into()),
                Some("2026-12-16_11-00".into()),
                None,
            )
            .unwrap();
        assert!(manual.is_manual);

        // Брифинг по голосу для Егора
        let briefing = store.build_speaker_briefing("Егор", 12.5).unwrap().unwrap();
        assert_eq!(briefing.speaker, "Егор");
        assert_eq!(briefing.role.as_deref(), Some("Ведущий инженер"));
        assert_eq!(briefing.recent_meetings.len(), 1);
        assert_eq!(briefing.recent_meetings[0].title, "Ревью пайплайна");
        assert!(briefing
            .open_tasks
            .iter()
            .any(|t| t.what.contains("Прислать логи")));
    }
}
