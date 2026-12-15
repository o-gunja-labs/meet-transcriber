//! Выгрузка встречи в базу знаний (Obsidian Vault) с защитой пользовательских правок по SHA-256,
//! поддержкой `follow_title` (переименование папки вслед за заголовком) и ссылками на Jira.

use crate::StoreError;
use chrono::Utc;
use meet_core::paths::{expand_tilde, write_atomic};
use meet_core::settings::ExportSettings;
use meet_core::{KbExportMeta, RecordingMeta, Transcript};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportResult {
    pub export_dir: String,
    pub written_files: Vec<String>,
    pub skipped_modified: Vec<String>,
    pub renamed_from: Option<String>,
}

/// Выгрузить встречу в Obsidian Vault согласно `ExportSettings`.
pub fn export_to_kb(
    recording_dir: &Path,
    recording_id: &str,
    settings: &ExportSettings,
    force: bool,
) -> Result<ExportResult, StoreError> {
    let base_raw = settings
        .meetings_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Не указана папка встреч базы знаний в настройках «Экспорт и интеграции»",
            ))
        })?;
    let base_dir = expand_tilde(base_raw);
    fs::create_dir_all(&base_dir)?;

    let meta_path = recording_dir.join("meta.json");
    let mut meta: RecordingMeta = crate::reader::read_meta_checked(recording_dir)?;

    let transcript: Option<Transcript> = fs::read_to_string(recording_dir.join("transcript.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    let summary_md: Option<String> = fs::read_to_string(recording_dir.join("summary.md")).ok();

    let date_part = recording_id.get(..10).unwrap_or("2026-01-01");
    let year_part = date_part.get(0..4).unwrap_or("2026");
    let month_part = date_part.get(5..7).unwrap_or("01");
    let day_part = date_part.get(8..10).unwrap_or("01");
    let time_part = recording_id.get(11..16).unwrap_or("00-00");
    let title = meta
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(recording_id);

    let rendered_template = settings
        .folder_template
        .replace("{date}", date_part)
        .replace("{year}", year_part)
        .replace("{month}", month_part)
        .replace("{day}", day_part)
        .replace("{time}", time_part)
        .replace("{title}", title)
        .replace("{id}", recording_id);

    let mut desired_dir = base_dir.clone();
    for seg in rendered_template.split(['/', '\\']) {
        let clean = sanitize_filename(seg);
        if !clean.is_empty() && clean != "." && clean != ".." {
            desired_dir.push(clean);
        }
    }
    if desired_dir == base_dir {
        desired_dir.push(sanitize_filename(recording_id));
    }

    // follow_title: переносим старую папку только если она осталась внутри base_dir
    // (если пользователь перенёс встречу в Personal/20 Meetings/, не возвращаем её в Work!).
    let mut renamed_from = None;
    let prev_meta = meta.kb_export.clone();
    let base_canon = fs::canonicalize(&base_dir).unwrap_or_else(|_| base_dir.clone());
    let target_dir = if let Some(prev_path_str) = prev_meta.as_ref().and_then(|m| m.path.as_deref()) {
        let prev_path = PathBuf::from(prev_path_str);
        if prev_path.is_dir() {
            let prev_canon = fs::canonicalize(&prev_path).unwrap_or_else(|_| prev_path.clone());
            let inside_base = prev_canon.starts_with(&base_canon);
            if inside_base && prev_path != desired_dir {
                let unique_desired = unique_dir_path(&desired_dir);
                if let Some(parent) = unique_desired.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if fs::rename(&prev_path, &unique_desired).is_ok() {
                    renamed_from = Some(prev_path.to_string_lossy().into_owned());
                    unique_desired
                } else {
                    prev_path
                }
            } else {
                prev_path
            }
        } else {
            unique_dir_path(&desired_dir)
        }
    } else {
        unique_dir_path(&desired_dir)
    };
    fs::create_dir_all(&target_dir)?;

    let prev_hashes = prev_meta
        .as_ref()
        .map(|m| m.files.clone())
        .unwrap_or_default();

    let mut new_hashes: HashMap<String, Option<String>> = prev_hashes.clone();
    let mut written_files = Vec::new();
    let mut skipped_modified = Vec::new();

    let participants = collect_participants(transcript.as_ref());
    let duration_s = meta
        .extra
        .get("duration_s")
        .and_then(|v| v.as_f64())
        .or_else(|| {
            transcript
                .as_ref()
                .and_then(|t| t.segments.last().map(|s| s.end))
        })
        .unwrap_or(0.0);

    // 1. Итоги.md
    if settings.include_summary {
        if let Some(sum) = summary_md {
            let linked =
                link_jira_keys(&sum, settings.jira_base_url.as_deref(), &settings.jira_projects);
            let content = format!(
                "{}\n{}",
                build_frontmatter(date_part, title, &meta, &participants, duration_s, "summary"),
                linked
            );
            let summary_file = ensure_md_ext(&settings.summary_name);
            write_protected(
                &target_dir,
                &summary_file,
                content.as_bytes(),
                &prev_hashes,
                &mut new_hashes,
                &mut written_files,
                &mut skipped_modified,
                force,
            )?;
        }
    }

    // 2. Транскрипт.md
    if let Some(ref tr) = transcript {
        if settings.include_transcript {
            let raw_md = render_transcript_md(tr);
            let linked = link_jira_keys(
                &raw_md,
                settings.jira_base_url.as_deref(),
                &settings.jira_projects,
            );
            let content = format!(
                "{}\n{}",
                build_frontmatter(date_part, title, &meta, &participants, duration_s, "transcript"),
                linked
            );
            let transcript_file = ensure_md_ext(&settings.transcript_name);
            write_protected(
                &target_dir,
                &transcript_file,
                content.as_bytes(),
                &prev_hashes,
                &mut new_hashes,
                &mut written_files,
                &mut skipped_modified,
                force,
            )?;
        }

        if settings.include_srt {
            let srt = render_srt(tr);
            write_protected(
                &target_dir,
                "Субтитры.srt",
                srt.as_bytes(),
                &prev_hashes,
                &mut new_hashes,
                &mut written_files,
                &mut skipped_modified,
                force,
            )?;
        }
    }

    if settings.include_audio {
        for cand in ["playback.opus", "sys.opus", "source.opus", "source.mp3", "source.m4a", "source.wav"] {
            let src = recording_dir.join(cand);
            if src.is_file() {
                let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("opus");
                let dst_name = format!("Запись.{ext}");
                let dst = target_dir.join(&dst_name);
                if (!dst.exists() || force) && fs::copy(&src, &dst).is_ok() {
                    new_hashes.entry(dst_name.clone()).or_insert(None);
                    written_files.push(dst_name);
                }
                break;
            }
        }
    }

    meta.kb_export = Some(KbExportMeta {
        path: Some(target_dir.to_string_lossy().into_owned()),
        at: Some(serde_json::json!(Utc::now().to_rfc3339())),
        files: new_hashes,
        extra: prev_meta.map(|m| m.extra).unwrap_or_default(),
    });
    let meta_json = serde_json::to_string_pretty(&meta)?;
    write_atomic(&meta_path, meta_json.as_bytes())?;

    Ok(ExportResult {
        export_dir: target_dir.to_string_lossy().into_owned(),
        written_files,
        skipped_modified,
        renamed_from,
    })
}

fn unique_dir_path(desired: &Path) -> PathBuf {
    if !desired.exists() {
        return desired.to_path_buf();
    }
    let Some(parent) = desired.parent() else {
        return desired.to_path_buf();
    };
    let stem = desired
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("meeting");
    for n in 2..=99 {
        let cand = parent.join(format!("{stem} ({n})"));
        if !cand.exists() {
            return cand;
        }
    }
    desired.to_path_buf()
}

#[allow(clippy::too_many_arguments)]
fn write_protected(
    target_dir: &Path,
    filename: &str,
    content: &[u8],
    prev_hashes: &HashMap<String, Option<String>>,
    new_hashes: &mut HashMap<String, Option<String>>,
    written_files: &mut Vec<String>,
    skipped_modified: &mut Vec<String>,
    force: bool,
) -> Result<(), StoreError> {
    let path = target_dir.join(filename);
    if !force && path.is_file() {
        if let Ok(existing) = fs::read(&path) {
            let cur_hash = sha256_hex(&existing);
            match prev_hashes.get(filename) {
                Some(Some(recorded)) if recorded == &cur_hash => {
                    // Файл создан Meet и не изменялся пользователем — безопасно обновляем
                }
                _ => {
                    // Файл изменён вручную или создан не Meet (нет записи в prev_hashes) — не затираем!
                    skipped_modified.push(filename.to_string());
                    return Ok(());
                }
            }
        }
    }
    write_atomic(&path, content)?;
    new_hashes.insert(filename.to_string(), Some(sha256_hex(content)));
    written_files.push(filename.to_string());
    Ok(())
}

fn sha256_hex(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn build_frontmatter(
    date: &str,
    title: &str,
    meta: &RecordingMeta,
    participants: &[String],
    duration_s: f64,
    doc_kind: &str,
) -> String {
    let mut fm = String::from("---\n");
    fm.push_str(&format!("title: \"{}\"\n", title.replace('"', "\\\"")));
    fm.push_str(&format!("date: {date}\n"));
    fm.push_str(&format!("type: meeting-{doc_kind}\n"));
    if let Some(cat) = meta.category.as_ref().and_then(|c| c.id.as_deref()) {
        fm.push_str(&format!("category: {cat}\n"));
    }
    if duration_s > 0.0 {
        fm.push_str(&format!("duration_min: {}\n", (duration_s / 60.0).round() as u64));
    }
    if !participants.is_empty() {
        fm.push_str("participants:\n");
        for p in participants {
            fm.push_str(&format!("  - \"{}\"\n", p.replace('"', "\\\"")));
        }
    }
    fm.push_str("source: meet\n---\n");
    fm
}

fn collect_participants(tr: Option<&Transcript>) -> Vec<String> {
    let Some(tr) = tr else {
        return Vec::new();
    };
    let mut seen = Vec::new();
    for seg in &tr.segments {
        let sp = seg.speaker.trim();
        if !sp.is_empty() && !seen.iter().any(|s: &String| s == sp) {
            seen.push(sp.to_string());
        }
    }
    seen
}

fn render_transcript_md(tr: &Transcript) -> String {
    let mut out = String::from("# Расшифровка встречи\n\n");
    for seg in &tr.segments {
        let mins = (seg.start / 60.0).floor() as u64;
        let secs = (seg.start % 60.0).floor() as u64;
        out.push_str(&format!(
            "**{}** `[{mins:02}:{secs:02}]`\n{}\n\n",
            seg.speaker, seg.text
        ));
    }
    out
}

fn render_srt(tr: &Transcript) -> String {
    let mut out = String::new();
    for (i, seg) in tr.segments.iter().enumerate() {
        out.push_str(&format!(
            "{}\n{} --> {}\n{}: {}\n\n",
            i + 1,
            fmt_srt_time(seg.start),
            fmt_srt_time(seg.end),
            seg.speaker,
            seg.text
        ));
    }
    out
}

fn fmt_srt_time(s: f64) -> String {
    let ms_total = (s.max(0.0) * 1000.0).round() as u64;
    let ms = ms_total % 1000;
    let total_s = ms_total / 1000;
    let secs = total_s % 60;
    let mins = (total_s / 60) % 60;
    let hrs = total_s / 3600;
    format!("{hrs:02}:{mins:02}:{secs:02},{ms:03}")
}

/// Превратить упоминания ключей Jira (`SMDEV-123`) в Markdown-ссылки, если заданы `jira_base_url` и проекты.
pub fn link_jira_keys(text: &str, base_url: Option<&str>, projects: &[String]) -> String {
    let Some(base) = base_url.map(str::trim).filter(|s| !s.is_empty()) else {
        return text.to_string();
    };
    if projects.is_empty() {
        return text.to_string();
    }
    let base = base.trim_end_matches('/');
    let mut result = text.to_string();
    for proj in projects {
        let prefix = format!("{}-", proj.trim().to_uppercase());
        if prefix.len() <= 1 {
            continue;
        }
        let mut out = String::with_capacity(result.len());
        let bytes = result.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if result[i..].starts_with(&prefix) {
                let prev_ok = i == 0
                    || !result[..i]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '[' || c == '/');
                if prev_ok {
                    let num_start = i + prefix.len();
                    let mut num_end = num_start;
                    while num_end < bytes.len() && bytes[num_end].is_ascii_digit() {
                        num_end += 1;
                    }
                    if num_end > num_start {
                        let key = &result[i..num_end];
                        out.push_str(&format!("[{key}]({base}/browse/{key})"));
                        i = num_end;
                        continue;
                    }
                }
            }
            let ch = result[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        result = out;
    }
    result
}

fn ensure_md_ext(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.to_ascii_lowercase().ends_with(".md") {
        trimmed.to_string()
    } else {
        format!("{trimmed}.md")
    }
}

fn sanitize_filename(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                ' '
            } else {
                c
            }
        })
        .collect();
    cleaned
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use meet_core::Segment;

    #[test]
    fn exports_with_jira_links_and_protects_manual_edits_via_sha256() {
        let rec = tempfile::tempdir().unwrap();
        let kb = tempfile::tempdir().unwrap();

        let tr = Transcript {
            version: 1,
            segments: vec![Segment {
                start: 12.0,
                end: 18.0,
                speaker: "Илья".into(),
                text: "Закроем задачу SMDEV-42 до пятницы.".into(),
                uncertain: false,
                overlap: false,
                track: Some("sys".into()),
                extra: Default::default(),
            }],
            ..Default::default()
        };
        fs::write(
            rec.path().join("transcript.json"),
            serde_json::to_string(&tr).unwrap(),
        )
        .unwrap();
        fs::write(rec.path().join("summary.md"), "## Главное\nОбсудили SMDEV-42.").unwrap();

        let settings = ExportSettings {
            meetings_dir: Some(kb.path().to_string_lossy().into_owned()),
            jira_base_url: Some("https://tasks.example.ru".into()),
            jira_projects: vec!["SMDEV".into()],
            ..Default::default()
        };

        let res1 = export_to_kb(rec.path(), "2026-12-15_10-00", &settings, false).unwrap();
        assert_eq!(res1.written_files.len(), 2);
        let sum_name = ensure_md_ext(&settings.summary_name);
        let sum_path = PathBuf::from(&res1.export_dir).join(&sum_name);
        let sum_text = fs::read_to_string(&sum_path).unwrap();
        assert!(sum_text.contains("[SMDEV-42](https://tasks.example.ru/browse/SMDEV-42)"));

        // Пользователь вручную поправил Итоги.md в Obsidian
        fs::write(&sum_path, "Мои ручные заметки").unwrap();

        let res2 = export_to_kb(rec.path(), "2026-12-15_10-00", &settings, false).unwrap();
        assert_eq!(res2.skipped_modified, vec![sum_name]);
        assert_eq!(fs::read_to_string(&sum_path).unwrap(), "Мои ручные заметки");
    }
}
