//! Единый чат «Ассистент» по встрече (`assistant/chat.jsonl`), совместимый с 0.6.x.
//! Поддерживает историю живого чата со встречи и продолжение разговора после встречи.

use crate::consent::{AutonomyMode, ConsentGate};
use crate::provider::{
    complete_interactive, strip_think_blocks, AssistantStreamEvent, ConsentPrompt, LlmConfig,
    LlmError, LlmRequest,
};
use crate::tasks::{
    format_transcript_for_llm, load_transcript, wrap_transcript_fence, PROMPT_INJECTION_GUARD,
};
use meet_core::ChatEntry;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const CHAT_CONTEXT_TRANSCRIPT_CHARS: usize = 160_000;
const CHAT_HISTORY_TURNS: usize = 10;
const KB_MAP_MAX_CHARS: usize = 2500;

/// Собрать компактную карту папок и недавних `.md`-заметок базы знаний (до 2 уровней),
/// строго пропуская служебные каталоги и пути из `kb_exclude`.
pub fn build_kb_map(kb_dir: &Path, kb_exclude: &[String], max_chars: usize) -> Option<String> {
    if !kb_dir.is_dir() || max_chars < 64 {
        return None;
    }
    let excluded: Vec<String> = kb_exclude
        .iter()
        .map(|s| s.trim().replace('\\', "/").to_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let is_excluded = |rel: &str| -> bool {
        let lower = rel.replace('\\', "/").to_lowercase();
        excluded
            .iter()
            .any(|ex| lower == *ex || lower.starts_with(&format!("{ex}/")) || lower.contains(ex))
    };

    let skip_name = |name: &str| -> bool {
        name.starts_with('.')
            || matches!(
                name,
                ".obsidian" | ".git" | ".stversions" | ".trash" | "node_modules" | "target"
            )
    };

    let mut top_dirs: Vec<(String, PathBuf)> = Vec::new();
    let mut top_notes: Vec<(std::time::SystemTime, String)> = Vec::new();
    let Ok(entries) = fs::read_dir(kb_dir) else {
        return None;
    };
    for ent in entries.flatten() {
        let path = ent.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if skip_name(name) || is_excluded(name) {
            continue;
        }
        if path.is_dir() {
            top_dirs.push((name.to_string(), path));
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        {
            let mtime = ent
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(UNIX_EPOCH);
            top_notes.push((mtime, name.to_string()));
        }
    }
    top_dirs.sort_by_key(|a| a.0.to_lowercase());
    top_notes.sort_by_key(|a| std::cmp::Reverse(a.0));

    let mut out = String::from("# Карта базы знаний\n");
    if !top_notes.is_empty() {
        let names: Vec<&str> = top_notes.iter().take(6).map(|(_, n)| n.as_str()).collect();
        out.push_str(&format!("- (корень): {}\n", names.join(", ")));
    }

    for (dir_name, dir_path) in top_dirs {
        if out.chars().count() >= max_chars {
            break;
        }
        let mut sub_dirs: Vec<String> = Vec::new();
        let mut notes: Vec<(std::time::SystemTime, String)> = Vec::new();
        if let Ok(sub_entries) = fs::read_dir(&dir_path) {
            for ent in sub_entries.flatten() {
                let p = ent.path();
                let Some(n) = p.file_name().and_then(|x| x.to_str()) else {
                    continue;
                };
                let rel = format!("{dir_name}/{n}");
                if skip_name(n) || is_excluded(&rel) {
                    continue;
                }
                if p.is_dir() {
                    sub_dirs.push(format!("{n}/"));
                } else if p
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("md"))
                {
                    let mtime = ent
                        .metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(UNIX_EPOCH);
                    notes.push((mtime, n.to_string()));
                }
            }
        }
        sub_dirs.sort();
        notes.sort_by_key(|a| std::cmp::Reverse(a.0));
        let mut items: Vec<String> = sub_dirs.into_iter().take(6).collect();
        for (_, n) in notes.into_iter().take(5) {
            items.push(n);
        }
        let line = if items.is_empty() {
            format!("- {dir_name}/\n")
        } else {
            format!("- {dir_name}/: {}\n", items.join(", "))
        };
        if out.chars().count() + line.chars().count() > max_chars {
            break;
        }
        out.push_str(&line);
    }

    if out.lines().count() <= 1 {
        None
    } else {
        Some(out.trim_end().to_string())
    }
}

fn append_attachments_to_dirs_and_prompt(
    attachments: &[PathBuf],
    add_dirs: &mut Vec<PathBuf>,
    prompt: &mut String,
) {
    let valid: Vec<&PathBuf> = attachments
        .iter()
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    if valid.is_empty() {
        return;
    }
    prompt.push_str("ПРИЛОЖЕННЫЕ ФАЙЛЫ:\n");
    for p in &valid {
        prompt.push_str(&format!("- {}\n", p.display()));
        if let Some(parent) = p.parent() {
            let parent_buf = parent.to_path_buf();
            if parent_buf.is_dir() && !add_dirs.contains(&parent_buf) {
                add_dirs.push(parent_buf);
            }
        }
    }
    prompt.push('\n');

    // Для документов (.docx, .xlsx, .pptx, .pdf, .md, .csv и др.) сразу прикладываем
    // извлечённый текст — так их сможет прочитать даже локальная Ollama / OpenAI API без инструментов.
    for p in valid {
        if let Some(extracted) = crate::attachments::extract_attachment_text(p, 16_000) {
            let fname = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("файл");
            prompt.push_str(&format!(
                "СОДЕРЖИМОЕ ФАЙЛА «{fname}»:\n```\n{extracted}\n```\n\n"
            ));
        }
    }
}

pub fn chat_log_path(folder: &Path) -> PathBuf {
    folder.join("assistant").join("chat.jsonl")
}

/// Прочитать всю историю чата `assistant/chat.jsonl`, схлопывая 0.6.8 патчи `rec: "patch"` (`set`) по `id`.
pub fn load_chat(folder: &Path) -> Vec<ChatEntry> {
    let path = chat_log_path(folder);
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    parse_chat_jsonl(&raw)
}

/// Парсер `chat.jsonl`, совместимый с event-sourcing форматом 0.6.8 (`rec: "msg"` / `rec: "patch"`).
pub fn parse_chat_jsonl(raw: &str) -> Vec<ChatEntry> {
    let mut order: Vec<String> = Vec::new();
    let mut by_id: HashMap<String, ChatEntry> = HashMap::new();
    let mut fallback_idx = 0usize;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let Some(obj) = val.as_object() else {
            continue;
        };
        let is_patch = obj.get("rec").and_then(Value::as_str) == Some("patch");
        if is_patch {
            let Some(id) = obj
                .get("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if let Some(existing) = by_id.get_mut(id) {
                if let Some(set_obj) = obj.get("set").and_then(Value::as_object) {
                    apply_chat_patch(existing, set_obj);
                } else {
                    apply_chat_patch(existing, obj);
                }
            }
            continue;
        }

        let Ok(entry) = serde_json::from_value::<ChatEntry>(val) else {
            continue;
        };
        let key = if entry.id.is_empty() {
            fallback_idx += 1;
            format!("_anon_{fallback_idx}")
        } else {
            entry.id.clone()
        };
        if let Some(existing) = by_id.get_mut(&key) {
            if entry.text.is_some() {
                existing.text = entry.text;
            }
            if !entry.kind.is_empty() {
                existing.kind = entry.kind;
            }
            if entry.at.is_some() {
                existing.at = entry.at;
            }
            if entry.seq.is_some() {
                existing.seq = entry.seq;
            }
            if entry.after_meeting {
                existing.after_meeting = true;
            }
            for (k, v) in entry.extra {
                existing.extra.insert(k, v);
            }
        } else {
            order.push(key.clone());
            by_id.insert(key, entry);
        }
    }

    order
        .into_iter()
        .filter_map(|k| by_id.remove(&k))
        .collect()
}

fn apply_chat_patch(target: &mut ChatEntry, patch: &Map<String, Value>) {
    for (k, v) in patch {
        match k.as_str() {
            "rec" | "v" | "id" => {}
            "text" => {
                target.text = v.as_str().map(String::from);
            }
            "kind" => {
                if let Some(s) = v.as_str() {
                    target.kind = s.to_string();
                }
            }
            "at" => {
                if let Some(n) = v.as_f64() {
                    target.at = Some(n);
                }
            }
            "seq" => {
                if let Some(n) = v.as_u64() {
                    target.seq = Some(n);
                }
            }
            "after_meeting" => {
                if let Some(b) = v.as_bool() {
                    target.after_meeting = b;
                }
            }
            other => {
                target.extra.insert(other.to_string(), v.clone());
            }
        }
    }
}

/// Добавить одну запись в `assistant/chat.jsonl` в формате 0.6.8+ (`"v": 1, "rec": "msg"`).
pub fn append_chat_entry(folder: &Path, entry: &ChatEntry) -> Result<(), LlmError> {
    let path = chat_log_path(folder);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut val = serde_json::to_value(entry).unwrap_or_else(|_| serde_json::json!({}));
    if let Some(obj) = val.as_object_mut() {
        obj.entry("v").or_insert_with(|| serde_json::json!(1));
        obj.entry("rec").or_insert_with(|| serde_json::json!("msg"));
    }
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    let line = serde_json::to_string(&val).unwrap_or_else(|_| "{}".into());
    writeln!(file, "{line}")?;
    Ok(())
}

/// Очистить историю чата по встрече.
pub fn clear_chat(folder: &Path) -> Result<(), LlmError> {
    let path = chat_log_path(folder);
    if path.is_file() {
        fs::remove_file(path)?;
    }
    Ok(())
}

/// Отфильтровать историю чата для LLM: оставляем только диалоговые сообщения (`user`/`agent`/`assistant`),
/// пропуская системные записи (`tool`, `meeting`, `attachment` и др.).
fn format_chat_history_for_llm(history: &[ChatEntry], max_turns: usize) -> String {
    let dialog: Vec<&ChatEntry> = history
        .iter()
        .filter(|h| matches!(h.kind.as_str(), "user" | "agent" | "assistant"))
        .filter(|h| {
            h.text
                .as_deref()
                .map(str::trim)
                .is_some_and(|s| !s.is_empty())
        })
        .collect();
    let recent_start = dialog.len().saturating_sub(max_turns);
    let mut out = String::new();
    for h in &dialog[recent_start..] {
        if let Some(ref txt) = h.text {
            let role = if h.kind == "user" {
                "Пользователь"
            } else {
                "Ассистент"
            };
            out.push_str(&format!("{role}: {}\n", txt.trim()));
        }
    }
    out
}

/// Собрать хвост живых реплик с ограничением по количеству символов Unicode (`.chars().count()`).
fn format_live_lines_for_llm(lines: &[String], max_lines: usize, max_chars: usize) -> String {
    if lines.is_empty() {
        return "(Живых реплик пока не распознано)".to_string();
    }
    let tail_start = lines.len().saturating_sub(max_lines);
    let slice = &lines[tail_start..];

    // Идём с конца, чтобы в приоритете были самые свежие реплики
    let mut kept_rev: Vec<&str> = Vec::new();
    let mut used_chars = 0usize;
    let mut truncated = false;
    for line in slice.iter().rev() {
        let line_chars = line.chars().count() + 1; // +1 за '\n'
        if !kept_rev.is_empty() && used_chars + line_chars > max_chars {
            truncated = true;
            break;
        }
        kept_rev.push(line.as_str());
        used_chars += line_chars;
    }
    kept_rev.reverse();
    let mut out = String::new();
    if truncated {
        out.push_str("[…ранние реплики сокращены по лимиту контекста…]\n");
    }
    out.push_str(&kept_rev.join("\n"));
    out
}

/// Задать вопрос ассистенту по встрече с учётом контекста расшифровки, итогов, истории чата и цитаты.
pub fn ask_assistant(
    folder: &Path,
    cfg: &LlmConfig,
    profile: &str,
    autonomy: &str,
    kb_exclude: &[String],
    message: &str,
    quote: Option<&str>,
) -> Result<(ChatEntry, ChatEntry), LlmError> {
    ask_assistant_streaming(
        folder,
        cfg,
        profile,
        autonomy,
        kb_exclude,
        message,
        quote,
        |_| {},
    )
}

/// Задать вопрос ассистенту с потоковой передачей фрагментов ответа в колбэк `on_chunk`.
#[allow(clippy::too_many_arguments)]
pub fn ask_assistant_streaming<F>(
    folder: &Path,
    cfg: &LlmConfig,
    profile: &str,
    autonomy: &str,
    kb_exclude: &[String],
    message: &str,
    quote: Option<&str>,
    on_chunk: F,
) -> Result<(ChatEntry, ChatEntry), LlmError>
where
    F: FnMut(&str),
{
    ask_assistant_streaming_with_attachments(
        folder,
        cfg,
        profile,
        autonomy,
        kb_exclude,
        message,
        quote,
        &[],
        on_chunk,
    )
}

#[derive(Default)]
struct RecordedTool {
    id: String,
    name: String,
    summary: String,
    ok: Option<bool>,
    preview: String,
}

fn collect_tool_event(tools: &mut Vec<RecordedTool>, ev: &AssistantStreamEvent) {
    match ev {
        AssistantStreamEvent::ToolUse { id, name, summary } => {
            if let Some(existing) = tools.iter_mut().find(|t| t.id == *id) {
                existing.name = name.clone();
                if !summary.is_empty() {
                    existing.summary = summary.clone();
                }
            } else {
                tools.push(RecordedTool {
                    id: id.clone(),
                    name: name.clone(),
                    summary: summary.clone(),
                    ok: None,
                    preview: String::new(),
                });
            }
        }
        AssistantStreamEvent::ToolResult { id, ok, preview } => {
            if let Some(existing) = tools.iter_mut().find(|t| t.id == *id) {
                existing.ok = Some(*ok);
                existing.preview = preview.clone();
            }
        }
        AssistantStreamEvent::TextDelta { .. } => {}
    }
}

fn persist_tool_entries(
    folder: &Path,
    tools: &[RecordedTool],
    next_seq: &mut u64,
    ts: f64,
    after_meeting: bool,
) {
    for t in tools {
        let mut extra = Map::new();
        extra.insert("v".into(), serde_json::json!(1));
        extra.insert("rec".into(), serde_json::json!("msg"));
        extra.insert("tool_id".into(), serde_json::json!(t.id));
        extra.insert("tool_name".into(), serde_json::json!(t.name));
        if !t.summary.is_empty() {
            extra.insert("summary".into(), serde_json::json!(t.summary));
        }
        extra.insert("ok".into(), serde_json::json!(t.ok.unwrap_or(true)));
        if !t.preview.is_empty() {
            extra.insert("preview".into(), serde_json::json!(t.preview));
        }
        let label = if t.summary.is_empty() {
            t.name.clone()
        } else {
            format!("{}: {}", t.name, t.summary)
        };
        let entry = ChatEntry {
            id: Uuid::new_v4().to_string(),
            kind: "tool".into(),
            text: Some(label),
            at: Some(ts),
            seq: Some(*next_seq),
            after_meeting,
            extra,
        };
        *next_seq += 1;
        let _ = append_chat_entry(folder, &entry);
    }
}

/// Задать вопрос ассистенту по встрече с прикреплёнными файлами/скриншотами и стримингом ответа.
#[allow(clippy::too_many_arguments)]
pub fn ask_assistant_streaming_with_attachments<F>(
    folder: &Path,
    cfg: &LlmConfig,
    profile: &str,
    autonomy: &str,
    kb_exclude: &[String],
    message: &str,
    quote: Option<&str>,
    attachments: &[PathBuf],
    mut on_chunk: F,
) -> Result<(ChatEntry, ChatEntry), LlmError>
where
    F: FnMut(&str),
{
    ask_assistant_interactive(
        folder,
        cfg,
        profile,
        autonomy,
        kb_exclude,
        message,
        quote,
        attachments,
        |ev| {
            if let AssistantStreamEvent::TextDelta { delta } = ev {
                on_chunk(&delta);
            }
        },
        |_| false,
    )
}

/// Полный интерактивный чат по встрече: стриминг текста, `tool_use` / `tool_result` и `ConsentGate`.
#[allow(clippy::too_many_arguments)]
pub fn ask_assistant_interactive<FE, FC>(
    folder: &Path,
    cfg: &LlmConfig,
    profile: &str,
    autonomy: &str,
    kb_exclude: &[String],
    message: &str,
    quote: Option<&str>,
    attachments: &[PathBuf],
    mut on_event: FE,
    on_consent: FC,
) -> Result<(ChatEntry, ChatEntry), LlmError>
where
    FE: FnMut(AssistantStreamEvent),
    FC: FnMut(ConsentPrompt) -> bool,
{
    let now_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);

    let history = load_chat(folder);
    let next_seq = history.iter().filter_map(|e| e.seq).max().unwrap_or(0) + 1;

    let mut user_extra = Map::new();
    user_extra.insert("v".into(), serde_json::json!(1));
    user_extra.insert("rec".into(), serde_json::json!("msg"));
    if let Some(q) = quote.map(str::trim).filter(|s| !s.is_empty()) {
        user_extra.insert("quote".into(), serde_json::json!(q));
    }
    if !attachments.is_empty() {
        let att_list: Vec<String> = attachments
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        user_extra.insert("attachments".into(), serde_json::json!(att_list));
    }

    let user_entry = ChatEntry {
        id: Uuid::new_v4().to_string(),
        kind: "user".into(),
        text: Some(message.trim().to_string()),
        at: Some(now_ts),
        seq: Some(next_seq),
        after_meeting: true,
        extra: user_extra,
    };
    append_chat_entry(folder, &user_entry)?;

    let gate = ConsentGate::new(AutonomyMode::parse(autonomy), kb_exclude.to_vec());
    let app_paths = meet_core::AppPaths::discover();
    let app_settings = meet_core::Settings::load(&app_paths);
    let knowledge_dir = app_settings.knowledge_dir();
    let recordings_dir = app_settings.recordings_dir(&app_paths);
    let lexicon = if profile != "personal" {
        crate::tasks::load_lexicon_for_llm(&app_paths.data_dir)
    } else {
        None
    };
    let kb_map_block = if profile != "personal" && app_settings.assist.kb_map {
        knowledge_dir
            .as_deref()
            .and_then(|kb| build_kb_map(kb, kb_exclude, KB_MAP_MAX_CHARS))
    } else {
        None
    };
    let mut add_dirs = vec![folder.to_path_buf()];
    if let Some(ref kb) = knowledge_dir {
        if kb.is_dir() && !add_dirs.contains(kb) {
            add_dirs.push(kb.clone());
        }
    }
    if recordings_dir.is_dir() && !add_dirs.contains(&recordings_dir) {
        add_dirs.push(recordings_dir.clone());
    }

    let summary_md = fs::read_to_string(folder.join("summary.md")).ok();
    let transcript_block = load_transcript(folder)
        .ok()
        .map(|tr| format_transcript_for_llm(&tr, CHAT_CONTEXT_TRANSCRIPT_CHARS))
        .unwrap_or_else(|| "(Расшифровка пока отсутствует)".into());

    let history_block = format_chat_history_for_llm(&history, CHAT_HISTORY_TURNS);

    let profile_hint = if profile == "personal" {
        "Это личная встреча (контекст без рабочих ограничений)."
    } else {
        "Это рабочая встреча. Отвечай по делу, структурно и опирайся на факты."
    };
    let mode_hint = match gate.mode {
        AutonomyMode::Readonly => "Режим: только чтение, поиск, скиллы и ответы (без изменений файлов и команд).",
        AutonomyMode::Confirm => "Режим: чтение, скиллы и MCP на чтение свободны; для изменений файлов, команд и внешних действий вызывай инструмент — Meet сам покажет пользователю карточку подтверждения.",
        AutonomyMode::Auto => "Режим: Авто — по просьбе пользователя разрешены чтение, создание и редактирование файлов, запуск команд, скиллы и MCP (удаление спрашивает подтверждение).",
        AutonomyMode::Yolo => "Режим YOLO: полный доступ к редактированию файлов, командам, скиллам и MCP без подтверждения (кроме исключённых папок).",
    };
    let kb_hint = knowledge_dir
        .as_ref()
        .map(|p| format!("База знаний пользователя: {}.", p.display()))
        .unwrap_or_default();
    let exclude_hint = if kb_exclude.is_empty() {
        String::new()
    } else {
        format!("Закрытые пути (не открывать): {}.", kb_exclude.join(", "))
    };
    let glossary_hint = lexicon
        .as_deref()
        .map(|g| format!("\n\n{g}"))
        .unwrap_or_default();
    let kb_map_hint = kb_map_block
        .as_deref()
        .map(|m| format!("\n\n{m}"))
        .unwrap_or_default();

    let system = format!(
        "Ты — встроенный ассистент Meet по конкретной встрече. {profile_hint} {mode_hint}\n\
         Папка встречи: {}. {kb_hint} {exclude_hint}\n\
         У тебя есть доступ к инструментам, скиллам окружения (skills / плагины / правила) и MCP-серверам пользователя. \
         Если вопрос касается самой встречи — опирайся на расшифровку с таймкодами [MM:SS]; если задача требует скилла, \
         базы знаний, Jira, GitLab, Atlas или других подключённых инструментов — смело используй их.\n\
         Отвечай по-русски, конкретно, не склеивай фрагменты через «·».{glossary_hint}{kb_map_hint}\n\
         {PROMPT_INJECTION_GUARD}",
        folder.display()
    );

    let mut prompt = String::new();
    if let Some(ref sum) = summary_md {
        prompt.push_str("ИТОГИ ВСТРЕЧИ:\n");
        prompt.push_str(sum);
        prompt.push_str("\n\n");
    }
    prompt.push_str("РАСШИФРОВКА:\n");
    prompt.push_str(&wrap_transcript_fence(&transcript_block));
    prompt.push_str("\n\n");
    if !history_block.is_empty() {
        prompt.push_str("ПРЕДЫДУЩИЕ СООБЩЕНИЯ ЧАТА:\n");
        prompt.push_str(&history_block);
        prompt.push('\n');
    }
    if let Some(q) = quote.map(str::trim).filter(|s| !s.is_empty()) {
        prompt.push_str(&format!("ВЫДЕЛЕННЫЙ ФРАГМЕНТ:\n> {q}\n\n"));
    }
    append_attachments_to_dirs_and_prompt(attachments, &mut add_dirs, &mut prompt);
    let trimmed_msg = message.trim();
    if let Some(rest) = trimmed_msg.strip_prefix('/') {
        let cmd_name = rest.split_whitespace().next().unwrap_or("");
        if !cmd_name.is_empty() && !cmd_name.contains('/') {
            if let Some(skill) =
                crate::slash::find_harness_skill(&cfg.provider, Some(folder), cmd_name)
                    .filter(|c| c.source == "skill" || c.path.is_some())
            {
                if let Some(ref sp) = skill.path {
                    if let Some(parent) = Path::new(sp).parent() {
                        let pb = parent.to_path_buf();
                        if pb.is_dir() && !add_dirs.contains(&pb) {
                            add_dirs.push(pb);
                        }
                    }
                    prompt.push_str(&format!(
                        "ВЫЗВАН НАВЫК ХАРНЕССА `/{}` (файл `{}`). Прочитай его инструкции и выполни:\n",
                        skill.name, sp
                    ));
                }
            }
        }
    }
    if !history.is_empty() {
        if let Some(override_note) = crate::participant::autonomy_session_override_note(gate.mode) {
            prompt.push_str(override_note);
            prompt.push_str("\n\n");
        }
    }
    prompt.push_str(&format!("ВОПРОС ПОЛЬЗОВАТЕЛЯ:\n{trimmed_msg}"));

    let mut recorded_tools: Vec<RecordedTool> = Vec::new();
    let resp = complete_interactive(
        cfg,
        &LlmRequest {
            system,
            prompt,
            json_only: false,
            allow_mcp: true,
            cwd: Some(folder.to_path_buf()),
            add_dirs,
            autonomy: autonomy.to_string(),
            kb_exclude: kb_exclude.to_vec(),
        },
        |ev| {
            collect_tool_event(&mut recorded_tools, &ev);
            on_event(ev);
        },
        on_consent,
    )?;

    let reply_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(now_ts);

    let mut reply_seq = next_seq + 1;
    persist_tool_entries(folder, &recorded_tools, &mut reply_seq, reply_ts, true);

    let mut reply_extra = Map::new();
    reply_extra.insert("v".into(), serde_json::json!(1));
    reply_extra.insert("rec".into(), serde_json::json!("msg"));
    reply_extra.insert("provider".into(), serde_json::json!(resp.provider));
    if let Some(ref m) = resp.model {
        reply_extra.insert("model".into(), serde_json::json!(m));
    }
    reply_extra.insert("elapsed_ms".into(), serde_json::json!(resp.elapsed_ms));

    let clean_text = strip_think_blocks(&resp.text).trim().to_string();
    let assistant_entry = ChatEntry {
        id: Uuid::new_v4().to_string(),
        kind: "assistant".into(),
        text: Some(clean_text),
        at: Some(reply_ts),
        seq: Some(reply_seq),
        after_meeting: true,
        extra: reply_extra,
    };
    append_chat_entry(folder, &assistant_entry)?;

    Ok((user_entry, assistant_entry))
}

/// Задать вопрос живому ассистенту прямо во время идущей записи (по живым репликам из памяти).
/// Переписка сразу сохраняется в `assistant/chat.jsonl` папки записи (если запись не временная).
#[allow(clippy::too_many_arguments)]
pub fn ask_live_assistant(
    folder: Option<&Path>,
    live_transcript_lines: &[String],
    cfg: &LlmConfig,
    profile: &str,
    autonomy: &str,
    kb_exclude: &[String],
    message: &str,
) -> Result<(ChatEntry, ChatEntry), LlmError> {
    ask_live_assistant_with_history(
        folder,
        &[],
        live_transcript_lines,
        cfg,
        profile,
        autonomy,
        kb_exclude,
        message,
    )
}

/// Вариант `ask_live_assistant`, принимающий историю из памяти (`memory_history`) для
/// пре-митинг чата и временных встреч без папки на диске.
#[allow(clippy::too_many_arguments)]
pub fn ask_live_assistant_with_history(
    folder: Option<&Path>,
    memory_history: &[ChatEntry],
    live_transcript_lines: &[String],
    cfg: &LlmConfig,
    profile: &str,
    autonomy: &str,
    kb_exclude: &[String],
    message: &str,
) -> Result<(ChatEntry, ChatEntry), LlmError> {
    ask_live_assistant_streaming(
        folder,
        memory_history,
        live_transcript_lines,
        cfg,
        profile,
        autonomy,
        kb_exclude,
        message,
        &[],
        |_| {},
    )
}

/// Живой ассистент со стримингом чанков, вложениями и картой базы знаний (`kb_map`).
#[allow(clippy::too_many_arguments)]
pub fn ask_live_assistant_streaming<F>(
    folder: Option<&Path>,
    memory_history: &[ChatEntry],
    live_transcript_lines: &[String],
    cfg: &LlmConfig,
    profile: &str,
    autonomy: &str,
    kb_exclude: &[String],
    message: &str,
    attachments: &[PathBuf],
    mut on_chunk: F,
) -> Result<(ChatEntry, ChatEntry), LlmError>
where
    F: FnMut(&str),
{
    ask_live_assistant_interactive(
        folder,
        memory_history,
        live_transcript_lines,
        cfg,
        profile,
        autonomy,
        kb_exclude,
        message,
        attachments,
        |ev| {
            if let AssistantStreamEvent::TextDelta { delta } = ev {
                on_chunk(&delta);
            }
        },
        |_| false,
    )
}

/// Интерактивный живой ассистент со стримингом текста, `tool_use` / `tool_result` и `ConsentGate`.
#[allow(clippy::too_many_arguments)]
pub fn ask_live_assistant_interactive<FE, FC>(
    folder: Option<&Path>,
    memory_history: &[ChatEntry],
    live_transcript_lines: &[String],
    cfg: &LlmConfig,
    profile: &str,
    autonomy: &str,
    kb_exclude: &[String],
    message: &str,
    attachments: &[PathBuf],
    mut on_event: FE,
    on_consent: FC,
) -> Result<(ChatEntry, ChatEntry), LlmError>
where
    FE: FnMut(AssistantStreamEvent),
    FC: FnMut(ConsentPrompt) -> bool,
{
    let now_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);

    let history = folder
        .map(load_chat)
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| memory_history.to_vec());
    let next_seq = history.iter().filter_map(|e| e.seq).max().unwrap_or(0) + 1;

    let mut user_extra = Map::new();
    user_extra.insert("v".into(), serde_json::json!(1));
    user_extra.insert("rec".into(), serde_json::json!("msg"));
    if !attachments.is_empty() {
        let att_list: Vec<String> = attachments
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        user_extra.insert("attachments".into(), serde_json::json!(att_list));
    }

    let user_entry = ChatEntry {
        id: Uuid::new_v4().to_string(),
        kind: "user".into(),
        text: Some(message.trim().to_string()),
        at: Some(now_ts),
        seq: Some(next_seq),
        after_meeting: false,
        extra: user_extra,
    };
    if let Some(dir) = folder {
        let _ = append_chat_entry(dir, &user_entry);
    }

    let gate = ConsentGate::new(AutonomyMode::parse(autonomy), kb_exclude.to_vec());
    let app_paths = meet_core::AppPaths::discover();
    let app_settings = meet_core::Settings::load(&app_paths);
    let knowledge_dir = app_settings.knowledge_dir();
    let lexicon = if profile != "personal" {
        crate::tasks::load_lexicon_for_llm(&app_paths.data_dir)
    } else {
        None
    };
    let kb_map_block = if profile != "personal" && app_settings.assist.kb_map {
        knowledge_dir
            .as_deref()
            .and_then(|kb| build_kb_map(kb, kb_exclude, KB_MAP_MAX_CHARS))
    } else {
        None
    };
    let mut add_dirs = Vec::new();
    if let Some(dir) = folder {
        if dir.is_dir() {
            add_dirs.push(dir.to_path_buf());
        }
    }
    if let Some(ref kb) = knowledge_dir {
        if kb.is_dir() && !add_dirs.contains(kb) {
            add_dirs.push(kb.clone());
        }
    }
    let cwd = folder
        .filter(|d| d.is_dir())
        .map(Path::to_path_buf)
        .or_else(|| knowledge_dir.clone().filter(|d| d.is_dir()));

    let history_block = format_chat_history_for_llm(&history, CHAT_HISTORY_TURNS);

    let profile_hint = if profile == "personal" {
        "Это личный созвон."
    } else {
        "Это рабочий созвон."
    };
    let mode_hint = match gate.mode {
        AutonomyMode::Readonly => "Режим: только ответы, поиск и подсказки.",
        AutonomyMode::Confirm => "Режим: чтение, скиллы и MCP на чтение свободны; для изменений файлов, команд и внешних действий вызывай инструмент — Meet покажет пользователю карточку подтверждения.",
        AutonomyMode::Auto => "Режим: Авто — по просьбе пользователя разрешены чтение, создание и редактирование файлов, запуск команд, скиллы и MCP (удаление спрашивает подтверждение).",
        AutonomyMode::Yolo => "Режим YOLO: полный доступ к редактированию файлов, командам, скиллам и MCP без подтверждения (кроме исключённых папок).",
    };
    let glossary_hint = lexicon
        .as_deref()
        .map(|g| format!("\n\n{g}"))
        .unwrap_or_default();
    let kb_map_hint = kb_map_block
        .as_deref()
        .map(|m| format!("\n\n{m}"))
        .unwrap_or_default();

    let system = format!(
        "Ты — живой ассистент Meet прямо во время идущего звонка. {profile_hint} {mode_hint}\n\
         У тебя есть доступ к скиллам окружения, базе знаний и MCP-серверам пользователя. \
         Отвечай максимально кратко, чётко и по делу по-русски, чтобы человек успел прочитать за 3 секунды во время разговора. \
         Не склеивай фрагменты через «·».{glossary_hint}{kb_map_hint}\n\
         {PROMPT_INJECTION_GUARD}"
    );

    let transcript_text =
        format_live_lines_for_llm(live_transcript_lines, 120, CHAT_CONTEXT_TRANSCRIPT_CHARS);

    let mut prompt = String::new();
    prompt.push_str("ЖИВАЯ РАСШИФРОВКА ТЕКУЩЕГО ЗВОНКА:\n");
    prompt.push_str(&wrap_transcript_fence(&transcript_text));
    prompt.push_str("\n\n");
    if !history_block.is_empty() {
        prompt.push_str("ПРЕДЫДУЩИЕ СООБЩЕНИЯ:\n");
        prompt.push_str(&history_block);
        prompt.push('\n');
    }
    append_attachments_to_dirs_and_prompt(attachments, &mut add_dirs, &mut prompt);
    if !history.is_empty() {
        if let Some(override_note) = crate::participant::autonomy_session_override_note(gate.mode) {
            prompt.push_str(override_note);
            prompt.push_str("\n\n");
        }
    }
    prompt.push_str(&format!("ЗАПРОС:\n{}", message.trim()));

    let mut recorded_tools: Vec<RecordedTool> = Vec::new();
    let resp = complete_interactive(
        cfg,
        &LlmRequest {
            system,
            prompt,
            json_only: false,
            allow_mcp: true,
            cwd,
            add_dirs,
            autonomy: autonomy.to_string(),
            kb_exclude: kb_exclude.to_vec(),
        },
        |ev| {
            collect_tool_event(&mut recorded_tools, &ev);
            on_event(ev);
        },
        on_consent,
    )?;

    let reply_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(now_ts);

    let mut reply_seq = next_seq + 1;
    if let Some(dir) = folder {
        persist_tool_entries(dir, &recorded_tools, &mut reply_seq, reply_ts, false);
    }

    let mut reply_extra = Map::new();
    reply_extra.insert("v".into(), serde_json::json!(1));
    reply_extra.insert("rec".into(), serde_json::json!("msg"));
    reply_extra.insert("provider".into(), serde_json::json!(resp.provider));
    reply_extra.insert("elapsed_ms".into(), serde_json::json!(resp.elapsed_ms));

    let clean_text = strip_think_blocks(&resp.text).trim().to_string();
    let assistant_entry = ChatEntry {
        id: Uuid::new_v4().to_string(),
        kind: "assistant".into(),
        text: Some(clean_text),
        at: Some(reply_ts),
        seq: Some(reply_seq),
        after_meeting: false,
        extra: reply_extra,
    };
    if let Some(dir) = folder {
        let _ = append_chat_entry(dir, &assistant_entry);
    }

    Ok((user_entry, assistant_entry))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_and_loads_06x_chat_jsonl_with_v1_rec_msg() {
        let dir = tempfile::tempdir().unwrap();
        let e1 = ChatEntry {
            id: "1".into(),
            kind: "user".into(),
            text: Some("Что решили по релизу?".into()),
            at: Some(100.0),
            seq: Some(1),
            after_meeting: true,
            extra: Default::default(),
        };
        append_chat_entry(dir.path(), &e1).unwrap();

        let raw = fs::read_to_string(chat_log_path(dir.path())).unwrap();
        let written: Value = serde_json::from_str(raw.trim()).unwrap();
        assert_eq!(written["v"], 1);
        assert_eq!(written["rec"], "msg");

        let loaded = load_chat(dir.path());
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].text.as_deref(), Some("Что решили по релизу?"));
        clear_chat(dir.path()).unwrap();
        assert!(load_chat(dir.path()).is_empty());
    }

    #[test]
    fn collapses_068_patch_records_and_filters_system_kinds() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = chat_log_path(dir.path());
        fs::create_dir_all(log_path.parent().unwrap()).unwrap();
        let jsonl = concat!(
            r#"{"v":1,"rec":"msg","id":"m1","kind":"user","text":"Вопрос","at":1.0,"seq":1}"#, "\n",
            r#"{"v":1,"rec":"msg","id":"t1","kind":"tool","text":"read_file(...)","at":1.5,"seq":2}"#, "\n",
            r#"{"v":1,"rec":"msg","id":"a1","kind":"agent","text":"Черновик","at":2.0,"seq":3,"status":"pending"}"#, "\n",
            r#"{"v":1,"rec":"patch","id":"a1","set":{"text":"Финальный ответ","status":"done"}}"#, "\n",
            r#"{"v":1,"rec":"msg","id":"s1","kind":"meeting","text":"Встреча завершена","at":3.0,"seq":4}"#, "\n",
            r#"{"v":1,"rec":"msg","id":"att1","kind":"attachment","text":"spec.pdf","at":4.0,"seq":5}"#, "\n"
        );
        fs::write(&log_path, jsonl).unwrap();

        let loaded = load_chat(dir.path());
        assert_eq!(loaded.len(), 5);
        assert_eq!(loaded[2].id, "a1");
        assert_eq!(loaded[2].text.as_deref(), Some("Финальный ответ"));
        assert_eq!(loaded[2].extra.get("status"), Some(&serde_json::json!("done")));

        let llm_hist = format_chat_history_for_llm(&loaded, 10);
        assert!(llm_hist.contains("Пользователь: Вопрос"));
        assert!(llm_hist.contains("Ассистент: Финальный ответ"));
        assert!(!llm_hist.contains("read_file"));
        assert!(!llm_hist.contains("Встреча завершена"));
        assert!(!llm_hist.contains("spec.pdf"));
    }

    #[test]
    fn live_lines_truncation_uses_char_count() {
        let lines = vec![
            "Первая кириллическая строка".to_string(),
            "Вторая кириллическая строка".to_string(),
            "Третья кириллическая строка".to_string(),
        ];
        // 2 строки * 28 символов = 56 символов (>100 байт UTF-8)
        let formatted = format_live_lines_for_llm(&lines, 10, 60);
        assert!(!formatted.contains("Первая"));
        assert!(formatted.contains("Вторая"));
        assert!(formatted.contains("Третья"));
    }

    #[test]
    fn builds_kb_map_respecting_excludes_and_hidden_dirs() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("Projects/SmartMonitor")).unwrap();
        fs::write(dir.path().join("Projects/roadmap.md"), "# Road").unwrap();
        fs::create_dir_all(dir.path().join("Personal/Secrets")).unwrap();
        fs::write(dir.path().join("Personal/Secrets/pass.md"), "secret").unwrap();
        fs::create_dir_all(dir.path().join(".obsidian")).unwrap();
        fs::write(dir.path().join(".obsidian/app.json"), "{}").unwrap();

        let map = build_kb_map(dir.path(), &["Personal/Secrets".into()], 2000).unwrap();
        assert!(map.contains("Projects/"));
        assert!(map.contains("roadmap.md"));
        assert!(!map.contains("Secrets"));
        assert!(!map.contains(".obsidian"));
    }
}
