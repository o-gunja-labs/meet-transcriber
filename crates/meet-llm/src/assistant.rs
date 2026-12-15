//! Единый чат «Ассистент» по встрече (`assistant/chat.jsonl`), совместимый с 0.6.x.
//! Поддерживает историю живого чата со встречи и продолжение разговора после встречи.

use crate::consent::{AutonomyMode, ConsentGate};
use crate::provider::{complete, LlmConfig, LlmError, LlmRequest};
use crate::tasks::{format_transcript_for_llm, load_transcript};
use meet_core::ChatEntry;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const CHAT_CONTEXT_TRANSCRIPT_CHARS: usize = 36_000;
const CHAT_HISTORY_TURNS: usize = 10;

pub fn chat_log_path(folder: &Path) -> PathBuf {
    folder.join("assistant").join("chat.jsonl")
}

/// Прочитать всю историю чата `assistant/chat.jsonl`.
pub fn load_chat(folder: &Path) -> Vec<ChatEntry> {
    let path = chat_log_path(folder);
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    raw.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<ChatEntry>(line).ok())
        .collect()
}

/// Добавить одну запись в `assistant/chat.jsonl`.
pub fn append_chat_entry(folder: &Path, entry: &ChatEntry) -> Result<(), LlmError> {
    let path = chat_log_path(folder);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    let line = serde_json::to_string(entry).unwrap_or_else(|_| "{}".into());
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
    let now_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);

    let history = load_chat(folder);
    let next_seq = history.iter().filter_map(|e| e.seq).max().unwrap_or(0) + 1;

    let mut user_extra = serde_json::Map::new();
    if let Some(q) = quote.map(str::trim).filter(|s| !s.is_empty()) {
        user_extra.insert("quote".into(), serde_json::json!(q));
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
    let summary_md = fs::read_to_string(folder.join("summary.md")).ok();
    let transcript_block = load_transcript(folder)
        .ok()
        .map(|tr| format_transcript_for_llm(&tr, CHAT_CONTEXT_TRANSCRIPT_CHARS))
        .unwrap_or_else(|| "(Расшифровка пока отсутствует)".into());

    let mut history_block = String::new();
    let recent_start = history.len().saturating_sub(CHAT_HISTORY_TURNS);
    for h in &history[recent_start..] {
        if let Some(ref txt) = h.text {
            let role = if h.kind == "user" {
                "Пользователь"
            } else {
                "Ассистент"
            };
            history_block.push_str(&format!("{role}: {txt}\n"));
        }
    }

    let profile_hint = if profile == "personal" {
        "Это личная встреча (контекст без рабочих ограничений)."
    } else {
        "Это рабочая встреча. Отвечай по делу, структурно и опирайся на факты из расшифровки."
    };
    let mode_hint = match gate.mode {
        AutonomyMode::Readonly => "Режим: только чтение и ответы.",
        AutonomyMode::Confirm => "Режим: с подтверждением действий.",
        AutonomyMode::Auto => "Режим: автономный помощник.",
    };

    let system = format!(
        "Ты — встроенный ассистент Meet по конкретной встрече. {profile_hint} {mode_hint}\n\
         Отвечай по-русски, конкретно, с опорой на цитаты и таймкоды [MM:SS] из расшифровки. \
         Не склеивай фрагменты через «·». Если ответа нет в материалах встречи — так и скажи."
    );

    let mut prompt = String::new();
    if let Some(ref sum) = summary_md {
        prompt.push_str("ИТОГИ ВСТРЕЧИ:\n");
        prompt.push_str(sum);
        prompt.push_str("\n\n");
    }
    prompt.push_str("РАСШИФРОВКА:\n");
    prompt.push_str(&transcript_block);
    prompt.push_str("\n\n");
    if !history_block.is_empty() {
        prompt.push_str("ПРЕДЫДУЩИЕ СООБЩЕНИЯ ЧАТА:\n");
        prompt.push_str(&history_block);
        prompt.push('\n');
    }
    if let Some(q) = quote.map(str::trim).filter(|s| !s.is_empty()) {
        prompt.push_str(&format!("ВЫДЕЛЕННЫЙ ФРАГМЕНТ:\n> {q}\n\n"));
    }
    prompt.push_str(&format!("ВОПРОС ПОЛЬЗОВАТЕЛЯ:\n{}", message.trim()));

    let resp = complete(
        cfg,
        &LlmRequest {
            system,
            prompt,
            json_only: false,
        },
    )?;

    let reply_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(now_ts);

    let mut reply_extra = serde_json::Map::new();
    reply_extra.insert("provider".into(), serde_json::json!(resp.provider));
    if let Some(ref m) = resp.model {
        reply_extra.insert("model".into(), serde_json::json!(m));
    }
    reply_extra.insert("elapsed_ms".into(), serde_json::json!(resp.elapsed_ms));

    let assistant_entry = ChatEntry {
        id: Uuid::new_v4().to_string(),
        kind: "assistant".into(),
        text: Some(resp.text),
        at: Some(reply_ts),
        seq: Some(next_seq + 1),
        after_meeting: true,
        extra: reply_extra,
    };
    append_chat_entry(folder, &assistant_entry)?;

    Ok((user_entry, assistant_entry))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_and_loads_06x_chat_jsonl() {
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
        let loaded = load_chat(dir.path());
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].text.as_deref(), Some("Что решили по релизу?"));
        clear_chat(dir.path()).unwrap();
        assert!(load_chat(dir.path()).is_empty());
    }
}
