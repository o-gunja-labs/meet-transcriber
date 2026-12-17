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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KbRelocateItem {
    pub id: String,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KbRelocatePreview {
    pub count: usize,
    pub items: Vec<KbRelocateItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KbRelocateResult {
    pub moved: usize,
    pub skipped: usize,
    pub errors: Vec<String>,
}

fn compute_desired_dir(
    base_dir: &Path,
    recording_id: &str,
    title: &str,
    folder_template: &str,
) -> PathBuf {
    let date_part = recording_id.get(..10).unwrap_or("2026-01-01");
    let year_part = date_part.get(0..4).unwrap_or("2026");
    let month_part = date_part.get(5..7).unwrap_or("01");
    let day_part = date_part.get(8..10).unwrap_or("01");
    let time_part = recording_id.get(11..16).unwrap_or("00-00");

    let rendered_template = folder_template
        .replace("{date}", date_part)
        .replace("{year}", year_part)
        .replace("{month}", month_part)
        .replace("{day}", day_part)
        .replace("{time}", time_part)
        .replace("{title}", title)
        .replace("{id}", recording_id);

    let mut desired_dir = base_dir.to_path_buf();
    for seg in rendered_template.split(['/', '\\']) {
        let clean = sanitize_filename(seg);
        if !clean.is_empty() && clean != "." && clean != ".." {
            desired_dir.push(clean);
        }
    }
    if desired_dir == base_dir {
        desired_dir.push(sanitize_filename(recording_id));
    }
    desired_dir
}

/// Проверить, какие ранее выгруженные встречи сменят путь при текущих `meetings_dir` / `folder_template`.
pub fn preview_kb_relocate(
    recordings_dir: &Path,
    settings: &ExportSettings,
) -> Result<KbRelocatePreview, StoreError> {
    let base_raw = settings
        .meetings_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Не указана папка встреч базы знаний",
            ))
        })?;
    let base_dir = expand_tilde(base_raw);
    let mut items = Vec::new();
    let Ok(entries) = fs::read_dir(recordings_dir) else {
        return Ok(KbRelocatePreview { count: 0, items });
    };
    for ent in entries.flatten() {
        let rec_dir = ent.path();
        if !rec_dir.is_dir() {
            continue;
        }
        let Some(rec_id) = rec_dir.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Ok(meta) = crate::reader::read_meta_checked(&rec_dir) else {
            continue;
        };
        let Some(prev_str) = meta.kb_export.as_ref().and_then(|k| k.path.as_deref()) else {
            continue;
        };
        let prev_path = PathBuf::from(prev_str);
        if !prev_path.is_dir() {
            continue;
        }
        let title = meta
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(rec_id);
        let desired = compute_desired_dir(&base_dir, rec_id, title, &settings.folder_template);
        if prev_path != desired {
            items.push(KbRelocateItem {
                id: rec_id.to_string(),
                from: prev_path.to_string_lossy().into_owned(),
                to: desired.to_string_lossy().into_owned(),
            });
        }
    }
    items.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(KbRelocatePreview {
        count: items.len(),
        items,
    })
}

/// Перенести ранее выгруженные папки встреч в новый `meetings_dir` / `folder_template`
/// и обновить `meta.json -> kb_export.path`.
pub fn run_kb_relocate(
    recordings_dir: &Path,
    settings: &ExportSettings,
) -> Result<(KbRelocateResult, Vec<String>), StoreError> {
    let preview = preview_kb_relocate(recordings_dir, settings)?;
    let mut moved = 0usize;
    let mut skipped = 0usize;
    let mut errors = Vec::new();
    let mut touched_ids = Vec::new();

    for item in preview.items {
        let src = PathBuf::from(&item.from);
        let desired_to = PathBuf::from(&item.to);
        let case_only = src
            .to_string_lossy()
            .eq_ignore_ascii_case(&desired_to.to_string_lossy());
        let dst = if case_only {
            desired_to
        } else {
            unique_dir_path(&desired_to)
        };
        if !src.is_dir() {
            skipped += 1;
            continue;
        }
        if let Some(parent) = dst.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                errors.push(format!("{}: {e}", item.id));
                continue;
            }
        }
        if let Err(e) = move_dir_cross_fs(&src, &dst, case_only) {
            errors.push(format!("{}: {e}", item.id));
            continue;
        }
        let rec_dir = recordings_dir.join(&item.id);
        if let Ok(mut meta) = crate::reader::read_meta_checked(&rec_dir) {
            if let Some(ref mut kb) = meta.kb_export {
                kb.path = Some(dst.to_string_lossy().into_owned());
            }
            if let Ok(json) = serde_json::to_string_pretty(&meta) {
                let _ = write_atomic(&rec_dir.join("meta.json"), json.as_bytes());
            }
        }
        moved += 1;
        touched_ids.push(item.id);
    }

    Ok((
        KbRelocateResult {
            moved,
            skipped,
            errors,
        },
        touched_ids,
    ))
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
    let title = meta
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(recording_id);
    let desired_dir = compute_desired_dir(&base_dir, recording_id, title, &settings.folder_template);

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
                let case_only = prev_path
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&desired_dir.to_string_lossy());
                let unique_desired = if case_only {
                    desired_dir.clone()
                } else {
                    unique_dir_path(&desired_dir)
                };
                if let Some(parent) = unique_desired.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if move_dir_cross_fs(&prev_path, &unique_desired, case_only).is_ok() {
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

    // 1. Итоги.md (+ прикреплённые слайды экрана, если снимались на встрече)
    let slides = crate::reader::read_slides(recording_dir);
    let mut exported_slides: Vec<meet_core::SlideCapture> = Vec::new();
    if !slides.is_empty() {
        let src_slides_dir = recording_dir.join("slides");
        let dst_slides_dir = target_dir.join("slides");
        if fs::create_dir_all(&dst_slides_dir).is_ok() {
            for slide in slides {
                let src = src_slides_dir.join(&slide.filename);
                let dst = dst_slides_dir.join(&slide.filename);
                if src.is_file() {
                    if (!dst.exists() || force) && fs::copy(&src, &dst).is_ok() {
                        let rel_key = format!("slides/{}", slide.filename);
                        new_hashes.entry(rel_key.clone()).or_insert(None);
                        written_files.push(rel_key);
                    }
                    exported_slides.push(slide);
                }
            }
        }
    }

    if settings.include_summary {
        if let Some(sum) = summary_md {
            let mut linked = link_jira_keys_with_aliases(
                &sum,
                settings.jira_base_url.as_deref(),
                &settings.jira_projects,
                &settings.jira_project_aliases,
            );
            if !exported_slides.is_empty() {
                linked.push_str("\n\n## Слайды и экраны встречи\n\n");
                for slide in &exported_slides {
                    let secs = slide.at_s.max(0.0).round() as u64;
                    let mm = secs / 60;
                    let ss = secs % 60;
                    let caption = slide
                        .caption
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|c| format!(" — {c}"))
                        .unwrap_or_default();
                    linked.push_str(&format!(
                        "### [{mm:02}:{ss:02}]{caption}\n\n![[slides/{}]]\n\n",
                        slide.filename
                    ));
                }
            }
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
            let linked = link_jira_keys_with_aliases(
                &raw_md,
                settings.jira_base_url.as_deref(),
                &settings.jira_projects,
                &settings.jira_project_aliases,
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
        for cand in [
            "playback.opus",
            "sys.opus",
            "source.opus",
            "source.mp3",
            "source.m4a",
            "source.wav",
            "mic.opus",
        ] {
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
    link_jira_keys_with_aliases(text, base_url, projects, &HashMap::new())
}

fn fold_cyrillic_yo(s: &str) -> String {
    s.to_lowercase().replace('ё', "е")
}

/// Линковка прямых (`SMDEV-123`, `SMDEV 123`) и устных (`смдев 123`, `фабрика-42`) упоминаний Jira-задач.
pub fn link_jira_keys_with_aliases(
    text: &str,
    base_url: Option<&str>,
    projects: &[String],
    aliases: &HashMap<String, Vec<String>>,
) -> String {
    let Some(base) = base_url.map(str::trim).filter(|s| !s.is_empty()) else {
        return text.to_string();
    };
    if projects.is_empty() && aliases.is_empty() {
        return text.to_string();
    }
    let base = base.trim_end_matches('/');
    let mut result = text.to_string();

    // 1. Прямые ключи `PROJ-123` и `PROJ 123`
    for proj in projects {
        let code = proj.trim().to_uppercase();
        if code.is_empty() {
            continue;
        }
        result = replace_jira_prefix(&result, &code, &code, base, false);
    }

    // 2. Устные кириллические/латинские алиасы (`смдев 123` -> `[SMDEV-123](...)`)
    for (proj_key, alias_list) in aliases {
        let code = proj_key.trim().to_uppercase();
        if code.is_empty() {
            continue;
        }
        let mut sorted: Vec<&String> = alias_list.iter().collect();
        sorted.sort_by_key(|a| std::cmp::Reverse(a.chars().count()));
        for alias in sorted {
            let clean = alias.trim();
            if clean.chars().count() < 2 {
                continue;
            }
            result = replace_jira_prefix(&result, clean, &code, base, true);
        }
    }

    result
}

fn replace_jira_prefix(
    text: &str,
    needle: &str,
    target_code: &str,
    base: &str,
    case_insensitive: bool,
) -> String {
    let needle_folded = if case_insensitive {
        fold_cyrillic_yo(needle)
    } else {
        needle.to_string()
    };
    let needle_chars: Vec<char> = needle_folded.chars().collect();
    if needle_chars.is_empty() {
        return text.to_string();
    }

    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut out = String::with_capacity(text.len());
    let mut ci = 0usize;

    while ci < chars.len() {
        let (byte_pos, ch) = chars[ci];
        let prev_ok = ci == 0
            || !matches!(
                chars[ci - 1].1,
                c if c.is_alphanumeric() || c == '[' || c == '/' || c == '_'
            );

        if prev_ok && ci + needle_chars.len() < chars.len() {
            let mut matched = true;
            for (k, &nc) in needle_chars.iter().enumerate() {
                let tc = chars[ci + k].1;
                let norm = if case_insensitive {
                    let lc = tc.to_lowercase().next().unwrap_or(tc);
                    if lc == 'ё' { 'е' } else { lc }
                } else {
                    tc
                };
                if norm != nc {
                    matched = false;
                    break;
                }
            }
            if matched {
                let mut sep_i = ci + needle_chars.len();
                let mut has_sep = false;
                while sep_i < chars.len()
                    && matches!(chars[sep_i].1, '-' | '–' | '—' | ' ' | '\u{00A0}' | '#')
                {
                    has_sep = true;
                    sep_i += 1;
                }
                if has_sep && sep_i < chars.len() && chars[sep_i].1.is_ascii_digit() {
                    let num_start_byte = chars[sep_i].0;
                    let mut num_i = sep_i;
                    while num_i < chars.len() && chars[num_i].1.is_ascii_digit() {
                        num_i += 1;
                    }
                    let num_end_byte = if num_i < chars.len() {
                        chars[num_i].0
                    } else {
                        text.len()
                    };
                    let after_ok = num_i >= chars.len() || !chars[num_i].1.is_alphanumeric();
                    if after_ok {
                        let digits = &text[num_start_byte..num_end_byte];
                        let key = format!("{target_code}-{digits}");
                        out.push_str(&format!("[{key}]({base}/browse/{key})"));
                        ci = num_i;
                        continue;
                    }
                }
            }
        }
        let _ = byte_pos;
        out.push(ch);
        ci += 1;
    }

    out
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
        .trim_end_matches('.')
        .trim()
        .to_string()
}

/// Безопасный перенос папки между дисками (Windows `C:` -> `D:`) и при смене регистра на APFS/NTFS.
fn move_dir_cross_fs(src: &Path, dst: &Path, case_only: bool) -> std::io::Result<()> {
    if case_only {
        if let Some(parent) = src.parent() {
            let tmp = parent.join(format!(".meet-move-{}", uuid::Uuid::new_v4().simple()));
            fs::rename(src, &tmp)?;
            return fs::rename(&tmp, dst);
        }
    }
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(_) => {
            copy_dir_recursive(src, dst)?;
            fs::remove_dir_all(src)?;
            Ok(())
        }
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if src_path.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if src_path.is_file() {
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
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

    #[test]
    fn links_spoken_cyrillic_jira_aliases_without_double_wrapping() {
        let mut aliases = HashMap::new();
        aliases.insert("SMDEV".into(), vec!["смдев".into(), "эсэмдев".into()]);
        aliases.insert("FACTORY".into(), vec!["фабрика".into()]);

        let input = "Взяли смдев 412, закрыли Фабрика-19 и уже оформленную [SMDEV-99](https://tasks.example.ru/browse/SMDEV-99).";
        let out = link_jira_keys_with_aliases(
            input,
            Some("https://tasks.example.ru"),
            &["SMDEV".into(), "FACTORY".into()],
            &aliases,
        );
        assert!(out.contains("[SMDEV-412](https://tasks.example.ru/browse/SMDEV-412)"));
        assert!(out.contains("[FACTORY-19](https://tasks.example.ru/browse/FACTORY-19)"));
        assert!(out.contains("[SMDEV-99](https://tasks.example.ru/browse/SMDEV-99)"));
        assert!(!out.contains("[[SMDEV-99]"));
    }
}
