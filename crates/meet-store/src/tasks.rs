//! Извлечение задач и обещаний из итогов встреч (`summary.md`, `analysis.json`)
//! и хранение пользовательских статусов / ручных задач в `.meet-tasks-state.json`.

use meet_core::paths::write_atomic;
use meet_core::{ActionItem, ActionItemsFilter, Analysis, Transcript};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use unicode_normalization::UnicodeNormalization;

const STATE_FILE: &str = ".meet-tasks-state.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TasksState {
    #[serde(default)]
    pub statuses: HashMap<String, String>,
    #[serde(default)]
    pub manual_items: Vec<ActionItem>,
}

pub fn load_tasks_state(recordings_dir: &Path) -> TasksState {
    let path = recordings_dir.join(STATE_FILE);
    fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<TasksState>(&s).ok())
        .unwrap_or_default()
}

pub fn save_tasks_state(recordings_dir: &Path, state: &TasksState) -> std::io::Result<()> {
    fs::create_dir_all(recordings_dir)?;
    let bytes = serde_json::to_vec_pretty(state)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write_atomic(&recordings_dir.join(STATE_FILE), &bytes)
}

/// Извлечь задачи и обещания из `summary.md` (таблицы и списки в секциях задач)
/// с резервным извлечением из `analysis.json` (`insights`).
pub fn extract_action_items(
    recording_id: &str,
    recording_title: &str,
    recording_started_at: &str,
    group_id: Option<&str>,
    summary_md: Option<&str>,
    analysis: Option<&Analysis>,
    transcript: Option<&Transcript>,
) -> Vec<ActionItem> {
    let mut raw_items: Vec<RawTask> = Vec::new();

    if let Some(md) = summary_md {
        raw_items.extend(parse_summary_tasks(md));
    }

    if raw_items.is_empty() {
        if let Some(an) = analysis {
            raw_items.extend(extract_from_analysis(an, transcript));
        }
    }

    let mut used_ids: HashMap<String, usize> = HashMap::new();
    let mut seen_keys: HashSet<String> = HashSet::new();
    let mut out = Vec::new();

    for r in raw_items {
        let what = clean_cell(&r.what);
        if what.len() < 4 || is_placeholder_text(&what) {
            continue;
        }
        let norm_key = normalize_key(&what);
        if norm_key.is_empty() || !seen_keys.insert(norm_key.clone()) {
            continue;
        }
        let base_id = stable_task_id(recording_id, &norm_key);
        let count = used_ids.entry(base_id.clone()).or_insert(0);
        *count += 1;
        let id = if *count == 1 {
            base_id
        } else {
            format!("{base_id}_{count}")
        };

        let who = {
            let w = clean_cell(&r.who);
            if w.is_empty() || is_placeholder_text(&w) {
                "Не уточнено".to_string()
            } else {
                w
            }
        };
        let due = r
            .due
            .as_deref()
            .map(clean_cell)
            .filter(|s| !s.is_empty() && !is_placeholder_text(s));

        out.push(ActionItem {
            id,
            recording_id: recording_id.to_string(),
            recording_title: recording_title.to_string(),
            recording_started_at: recording_started_at.to_string(),
            group_id: group_id.map(String::from),
            who,
            what,
            due,
            at_s: r.at_s,
            status: if r.initially_done {
                "done".to_string()
            } else {
                "open".to_string()
            },
            is_manual: false,
            created_at: recording_started_at.to_string(),
        });
    }

    out
}

#[derive(Debug)]
struct RawTask {
    who: String,
    what: String,
    due: Option<String>,
    at_s: Option<f64>,
    initially_done: bool,
}

fn parse_summary_tasks(md: &str) -> Vec<RawTask> {
    let lines: Vec<&str> = md.lines().collect();
    let mut out = Vec::new();
    let mut in_task_section = false;
    let mut i = 0;

    while i < lines.len() {
        let trimmed = lines[i].trim();

        // Заголовки секций `# ...` / `## ...` / `### ...`
        if trimmed.starts_with('#') {
            let heading = trimmed.trim_start_matches('#').trim().to_lowercase();
            in_task_section = is_task_heading(&heading);
            i += 1;
            continue;
        }

        // Проверяем Markdown-таблицу внутри секции задач ИЛИ любую таблицу с колонками «Кто / Что сделать»
        if trimmed.starts_with('|') && i + 1 < lines.len() && is_md_table_separator(lines[i + 1]) {
            let headers = split_md_row(trimmed);
            if let Some(cols) = detect_table_columns(&headers, in_task_section) {
                i += 2; // пропускаем заголовок и разделитель
                while i < lines.len() {
                    let row_line = lines[i].trim();
                    if !row_line.starts_with('|') {
                        break;
                    }
                    if is_md_table_separator(row_line) {
                        i += 1;
                        continue;
                    }
                    let cells = split_md_row(row_line);
                    let what_raw = cols
                        .what
                        .and_then(|idx| cells.get(idx))
                        .cloned()
                        .unwrap_or_default();
                    let who_raw = cols
                        .who
                        .and_then(|idx| cells.get(idx))
                        .cloned()
                        .unwrap_or_default();
                    let due_raw = cols
                        .due
                        .and_then(|idx| cells.get(idx))
                        .cloned()
                        .filter(|s| !s.trim().is_empty());
                    let time_raw = cols
                        .time
                        .and_then(|idx| cells.get(idx))
                        .cloned()
                        .unwrap_or_default();

                    let (what_clean, inline_ts) = strip_and_extract_timestamp(&what_raw);
                    let at_s = parse_timestamp(&time_raw).or(inline_ts);

                    if !what_clean.trim().is_empty() {
                        out.push(RawTask {
                            who: who_raw,
                            what: what_clean,
                            due: due_raw,
                            at_s,
                            initially_done: false,
                        });
                    }
                    i += 1;
                }
                continue;
            }
        }

        // Маркированный или нумерованный список внутри секции задач
        if in_task_section {
            if let Some(task) = parse_list_task_line(trimmed) {
                out.push(task);
            }
        }

        i += 1;
    }

    out
}

fn is_task_heading(heading_lower: &str) -> bool {
    let h = heading_lower.trim();
    [
        "задач",
        "action item",
        "actions",
        "действ",
        "договорённост",
        "договоренност",
        "следующие шаги",
        "next step",
        "поручен",
        "обещан",
        "to-do",
        "todo",
    ]
    .iter()
    .any(|kw| h.contains(kw))
}

#[derive(Debug, Clone, Copy)]
struct TableCols {
    who: Option<usize>,
    what: Option<usize>,
    due: Option<usize>,
    time: Option<usize>,
}

fn detect_table_columns(headers: &[String], in_task_section: bool) -> Option<TableCols> {
    if headers.len() < 2 {
        return None;
    }
    let mut who = None;
    let mut what = None;
    let mut due = None;
    let mut time = None;

    for (idx, h) in headers.iter().enumerate() {
        let low = h.trim().to_lowercase();
        if who.is_none()
            && (low == "кто"
                || low.contains("ответств")
                || low.contains("исполнит")
                || low.contains("участник")
                || low == "owner"
                || low == "who"
                || low == "assignee")
        {
            who = Some(idx);
        } else if what.is_none()
            && (low.contains("что сделать")
                || low.contains("задач")
                || low.contains("действ")
                || low.contains("обещан")
                || low.contains("описан")
                || low == "что"
                || low == "what"
                || low == "task"
                || low == "action")
        {
            what = Some(idx);
        } else if due.is_none()
            && (low.contains("срок")
                || low.contains("дедлайн")
                || low.contains("когда")
                || low.contains("дата")
                || low == "due"
                || low == "deadline")
        {
            due = Some(idx);
        } else if time.is_none()
            && (low.contains("таймкод")
                || low.contains("время")
                || low.contains("момент")
                || low == "time"
                || low == "timestamp")
        {
            time = Some(idx);
        }
    }

    if what.is_some() && (in_task_section || who.is_some() || due.is_some()) {
        return Some(TableCols {
            who,
            what,
            due,
            time,
        });
    }

    if in_task_section && headers.len() >= 2 {
        return Some(TableCols {
            who: Some(0),
            what: Some(1),
            due: (headers.len() >= 3).then_some(2),
            time: (headers.len() >= 4).then_some(3),
        });
    }

    None
}

fn is_md_table_separator(line: &str) -> bool {
    let t = line.trim();
    if !t.starts_with('|') {
        return false;
    }
    let cells = split_md_row(t);
    !cells.is_empty()
        && cells.iter().all(|c| {
            let s = c.trim();
            !s.is_empty() && s.chars().all(|ch| matches!(ch, '-' | ':' | ' ')) && s.contains('-')
        })
}

fn split_md_row(line: &str) -> Vec<String> {
    let trimmed = line.trim().trim_start_matches('|').trim_end_matches('|');
    trimmed.split('|').map(|s| s.trim().to_string()).collect()
}

fn parse_list_task_line(trimmed: &str) -> Option<RawTask> {
    let body = if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("• "))
    {
        rest.trim()
    } else {
        // Нумерованный список `1. ...`
        let dot_pos = trimmed.find(". ")?;
        if dot_pos == 0 || dot_pos > 3 || !trimmed[..dot_pos].chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        trimmed[dot_pos + 2..].trim()
    };

    if body.is_empty() {
        return None;
    }

    let (initially_done, rest) = if let Some(r) = body.strip_prefix("[x] ").or_else(|| body.strip_prefix("[X] ")) {
        (true, r.trim())
    } else if let Some(r) = body.strip_prefix("[ ] ") {
        (false, r.trim())
    } else {
        (false, body)
    };

    let (rest_no_ts, at_s) = strip_and_extract_timestamp(rest);
    let (who, what) = split_leading_actor(&rest_no_ts);

    Some(RawTask {
        who,
        what,
        due: None,
        at_s,
        initially_done,
    })
}

/// Разделить «**Андрей**: проверить билд» или «Андрей — проверить билд» на `(who, what)`.
fn split_leading_actor(text: &str) -> (String, String) {
    for sep in [": ", " — ", " – ", " - "] {
        if let Some(pos) = text.find(sep) {
            let left = clean_cell(&text[..pos]);
            let right = text[pos + sep.len()..].trim();
            if !left.is_empty()
                && left.chars().count() <= 36
                && left.split_whitespace().count() <= 4
                && !right.is_empty()
            {
                return (left, right.to_string());
            }
        }
    }
    (String::new(), text.trim().to_string())
}

fn extract_from_analysis(an: &Analysis, transcript: Option<&Transcript>) -> Vec<RawTask> {
    let mut out = Vec::new();
    for ins in &an.insights {
        let kind = ins.kind.trim().to_lowercase();
        if !matches!(
            kind.as_str(),
            "task" | "action" | "action_item" | "commitment" | "todo" | "followup"
        ) {
            continue;
        }
        let text = ins.text.trim();
        if text.is_empty() {
            continue;
        }
        let (clean_text, inline_ts) = strip_and_extract_timestamp(text);
        let (mut who, what) = split_leading_actor(&clean_text);

        let mut at_s = inline_ts;
        if let (Some(tr), Some(&seg_idx)) = (transcript, ins.refs.first()) {
            if let Some(seg) = tr.segments.get(seg_idx) {
                if at_s.is_none() {
                    at_s = Some(seg.start);
                }
                if who.is_empty() && !seg.speaker.trim().is_empty() {
                    who = seg.speaker.clone();
                }
            }
        }

        out.push(RawTask {
            who,
            what,
            due: None,
            at_s,
            initially_done: false,
        });
    }
    out
}

/// Убрать таймкоды `[06:06]` / `[01:12:05]` из строки и вернуть первый найденный таймкод в секундах.
pub fn strip_and_extract_timestamp(input: &str) -> (String, Option<f64>) {
    let mut first_ts: Option<f64> = None;
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        if chars[i] == '[' {
            if let Some(close_rel) = chars[i + 1..].iter().position(|&c| c == ']') {
                let inner: String = chars[i + 1..i + 1 + close_rel].iter().collect();
                if let Some(sec) = parse_timestamp(&inner) {
                    if first_ts.is_none() {
                        first_ts = Some(sec);
                    }
                    i += close_rel + 2;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }

    let cleaned = out.split_whitespace().collect::<Vec<_>>().join(" ");
    (cleaned, first_ts)
}

/// Распознать таймкод формата `[MM:SS]`, `MM:SS`, `HH:MM:SS` или диапазон `[06:06]–[06:17]`.
pub fn parse_timestamp(raw: &str) -> Option<f64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    // Вытащим первую последовательность из цифр и `:`
    let mut token = String::new();
    let mut started = false;
    for ch in s.chars() {
        if ch.is_ascii_digit() || ch == ':' {
            token.push(ch);
            started = true;
        } else if started {
            break;
        }
    }
    let parts: Vec<&str> = token.split(':').collect();
    match parts.as_slice() {
        [mm, ss] => {
            let m: f64 = mm.parse().ok()?;
            let sec: f64 = ss.parse().ok()?;
            if sec < 60.0 {
                Some(m * 60.0 + sec)
            } else {
                None
            }
        }
        [hh, mm, ss] => {
            let h: f64 = hh.parse().ok()?;
            let m: f64 = mm.parse().ok()?;
            let sec: f64 = ss.parse().ok()?;
            if m < 60.0 && sec < 60.0 {
                Some(h * 3600.0 + m * 60.0 + sec)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn clean_cell(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    // Снимаем простые markdown-обёртки
    s = s.replace("**", "").replace("__", "").replace('`', "");
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_placeholder_text(s: &str) -> bool {
    let low = s.trim().to_lowercase();
    matches!(
        low.as_str(),
        "" | "-"
            | "—"
            | "–"
            | "n/a"
            | "нет"
            | "нет задач"
            | "не указан"
            | "не указано"
            | "не указана"
            | "не озвучен"
            | "не озвучено"
            | "не определён"
            | "не определен"
            | "не уточнено"
            | "не задан"
            | "none"
            | "tbd"
    )
}

fn normalize_key(s: &str) -> String {
    s.nfc()
        .collect::<String>()
        .to_lowercase()
        .replace('ё', "е")
        .chars()
        .filter(|c| c.is_alphanumeric() || c.is_whitespace())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn stable_task_id(recording_id: &str, norm_what: &str) -> String {
    let mut h = Sha256::new();
    h.update(recording_id.as_bytes());
    h.update(b"|");
    h.update(norm_what.as_bytes());
    let digest = h.finalize();
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

/// Проверить, относится ли исполнитель `who` к владельцу приложения («Вы», «Я» или `owner_name`).
pub fn is_mine_assignee(who: &str, owner_name: Option<&str>) -> bool {
    let w = normalize_key(who);
    if w.is_empty() {
        return false;
    }
    if w.split_whitespace()
        .any(|tok| matches!(tok, "вы" | "я" | "мне" | "меня" | "me" | "you"))
    {
        return true;
    }
    if let Some(owner) = owner_name.map(normalize_key).filter(|s| !s.is_empty()) {
        let w_words: Vec<&str> = w.split_whitespace().collect();
        let o_words: Vec<&str> = owner.split_whitespace().collect();
        if w == owner || (o_words.len() >= 2 && w.contains(&owner)) {
            return true;
        }
        // Совпадение по одному имени допускаем только если у исполнителя не указана другая фамилия
        if w_words.len() == 1
            && o_words
                .first()
                .is_some_and(|first| first.chars().count() >= 3 && w_words[0] == *first)
        {
            return true;
        }
    }
    false
}

/// Проверить, совпадает ли исполнитель `who` с конкретным спикером (для фильтра и брифинга по голосу).
pub fn matches_speaker_assignee(who: &str, speaker_name: &str) -> bool {
    let w = normalize_key(who);
    let spk = normalize_key(speaker_name);
    if w.is_empty() || spk.is_empty() {
        return false;
    }
    if w == spk || w.contains(&spk) {
        return true;
    }
    if let Some(first) = spk.split_whitespace().next() {
        if first.chars().count() >= 3 && w.split_whitespace().any(|tok| tok == first) {
            return true;
        }
    }
    false
}

/// Применить `ActionItemsFilter` к объединённому списку задач (из SQLite + ручных).
pub fn filter_action_items(items: Vec<ActionItem>, filter: &ActionItemsFilter) -> Vec<ActionItem> {
    let status_filter = filter
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("open");
    let scope = filter
        .scope
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("all");
    let who_filter = filter
        .who
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let group_filter = filter
        .group_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let q_norm = filter
        .q
        .as_deref()
        .map(normalize_key)
        .filter(|s| !s.is_empty());
    let owner_name = filter.owner_name.as_deref();

    items
        .into_iter()
        .filter(|item| {
            if status_filter != "all" && item.status != status_filter {
                return false;
            }
            match scope {
                "mine" if !is_mine_assignee(&item.who, owner_name) => return false,
                "others" if is_mine_assignee(&item.who, owner_name) => return false,
                _ => {}
            }
            if let Some(w) = who_filter {
                if !matches_speaker_assignee(&item.who, w) {
                    return false;
                }
            }
            if let Some(g) = group_filter {
                if item.group_id.as_deref() != Some(g) {
                    return false;
                }
            }
            if let Some(ref q) = q_norm {
                let hay = format!(
                    "{} {} {} {}",
                    normalize_key(&item.what),
                    normalize_key(&item.who),
                    normalize_key(&item.recording_title),
                    item.due.as_deref().map(normalize_key).unwrap_or_default()
                );
                if !hay.contains(q) {
                    return false;
                }
            }
            true
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_markdown_task_table() {
        let md = r#"
## Главное
Обсудили релиз 1.0.

## Задачи

| Кто | Что сделать | Срок | Таймкод |
| --- | --- | --- | --- |
| Андрей Сивуха | Добавить настройку слова-обращения | До пятницы | [06:06] |
| Не уточнено (Вы / Андрей Алейников) | Вернуть опцию YOLO для правок прототипов | Не озвучен | [07:02] |
| — | Нет задач | — | — |
"#;
        let items = extract_action_items(
            "2026-12-17_14-00",
            "Демо ассистента",
            "2026-12-17T14:00:00",
            Some("work"),
            Some(md),
            None,
            None,
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].who, "Андрей Сивуха");
        assert_eq!(items[0].what, "Добавить настройку слова-обращения");
        assert_eq!(items[0].due.as_deref(), Some("До пятницы"));
        assert_eq!(items[0].at_s, Some(366.0));
        assert_eq!(items[0].status, "open");

        assert_eq!(items[1].due, None);
        assert_eq!(items[1].at_s, Some(422.0));
    }

    #[test]
    fn parses_checklist_and_bullets_in_task_section() {
        let md = r#"
## Договорённости
- [ ] **Егор**: проверить пайплайн на Windows [02:15]
- [x] Вы — выкатить релиз-кандидат [1:02:05]
- Обновить документацию после демо
"#;
        let items = extract_action_items(
            "2026-12-17_15-00",
            "Синк",
            "2026-12-17T15:00:00",
            None,
            Some(md),
            None,
            None,
        );
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].who, "Егор");
        assert_eq!(items[0].what, "проверить пайплайн на Windows");
        assert_eq!(items[0].at_s, Some(135.0));
        assert_eq!(items[0].status, "open");

        assert_eq!(items[1].who, "Вы");
        assert_eq!(items[1].at_s, Some(3725.0));
        assert_eq!(items[1].status, "done");

        assert_eq!(items[2].who, "Не уточнено");
        assert_eq!(items[2].what, "Обновить документацию после демо");
    }

    #[test]
    fn owner_and_speaker_matching_works() {
        assert!(is_mine_assignee("Вы", Some("Андрей Сивуха")));
        assert!(is_mine_assignee("Андрей", Some("Андрей Сивуха")));
        assert!(is_mine_assignee("Андрей Сивуха", Some("Андрей Сивуха")));
        assert!(is_mine_assignee("Не уточнено (Вы / Егор)", Some("Андрей")));
        assert!(!is_mine_assignee("Андрей Алейников", Some("Андрей Сивуха")));
        assert!(!is_mine_assignee("Егор Петров", Some("Андрей Сивуха")));

        assert!(matches_speaker_assignee("Егор", "Егор Петров"));
        assert!(matches_speaker_assignee("Андрей Алейников", "Андрей Алейников"));
        assert!(!matches_speaker_assignee("Денис", "Егор Петров"));
    }

    #[test]
    fn stable_ids_survive_rescan() {
        let md = "## Задачи\n| Кто | Что сделать | Срок | Таймкод |\n|---|---|---|---|\n| Вы | Сделать сборку | Сегодня | [01:00] |\n";
        let a = extract_action_items("r1", "T", "2026-12-17", None, Some(md), None, None);
        let b = extract_action_items("r1", "T", "2026-12-17", None, Some(md), None, None);
        assert_eq!(a[0].id, b[0].id);
    }
}
