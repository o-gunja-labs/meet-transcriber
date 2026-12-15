//! Пост-обработка встреч через ИИ (совместима с форматами 0.6.x):
//! Итоги (`summary.md`), Анализ (`analysis.json`), Название (`meta.json`) и Улучшение терминов (`transcript.json`).

use crate::provider::{complete, extract_json_block, LlmConfig, LlmError, LlmRequest};
use meet_core::paths::write_atomic;
use meet_core::{Analysis, CategoryRef, Chapter, Insight, RecordingMeta, Transcript};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_PROMPT_CHARS: usize = 48_000;

/// Прочитать `transcript.json` из папки записи.
pub fn load_transcript(folder: &Path) -> Result<Transcript, LlmError> {
    let path = folder.join("transcript.json");
    if !path.is_file() {
        return Err(LlmError::NoTranscript);
    }
    let raw = fs::read_to_string(&path)?;
    serde_json::from_str(&raw).map_err(|e| LlmError::InvalidJson(e.to_string()))
}

/// Отформатировать реплики расшифровки в компактный пронумерованный вид для LLM.
pub fn format_transcript_for_llm(tr: &Transcript, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, seg) in tr.segments.iter().enumerate() {
        let mins = (seg.start / 60.0).floor() as u64;
        let secs = (seg.start % 60.0).floor() as u64;
        let line = format!("[#{idx} {mins:02}:{secs:02}] {}: {}\n", seg.speaker, seg.text);
        if out.len() + line.len() > max_chars {
            out.push_str("\n[…расшифровка сокращена по лимиту контекста…]\n");
            break;
        }
        out.push_str(&line);
    }
    out
}

/// 1. Сформировать структурированные итоги встречи (`summary.md`).
pub fn generate_summary(folder: &Path, cfg: &LlmConfig) -> Result<String, LlmError> {
    let tr = load_transcript(folder)?;
    let body = format_transcript_for_llm(&tr, MAX_PROMPT_CHARS);

    let req = LlmRequest {
        system: concat!(
            "Ты — внимательный технический секретарь рабочих встреч. Пиши строго по-русски, живо, чётко и без воды. ",
            "Не выдумывай факты, которых нет в расшифровке. Не склеивай фрагменты через среднюю точку «·». ",
            "Оформи итоги в чистом Markdown со следующими разделами (пропускай пустые):\n",
            "## Главное\n(2–4 коротких абзаца сути)\n\n",
            "## Решения\n(маркированный список с таймкодами [MM:SS])\n\n",
            "## Задачи\n(таблица или список: кто, что делает, срок если озвучен, таймкод)\n\n",
            "## Открытые вопросы и риски\n(маркированный список)\n\n",
            "## Ключевые темы\n(краткий разбор обсуждения по темам с таймкодами [MM:SS])"
        )
        .to_string(),
        prompt: format!("Расшифровка встречи:\n\n{body}"),
        json_only: false,
    };

    let resp = complete(cfg, &req)?;
    write_atomic(&folder.join("summary.md"), resp.text.as_bytes())?;
    Ok(resp.text)
}

/// 2. Сформировать структурный анализ (`analysis.json`): главы, важность реплик, типы фраз, инсайты и категорию.
pub fn generate_analysis(folder: &Path, cfg: &LlmConfig) -> Result<Analysis, LlmError> {
    let tr = load_transcript(folder)?;
    let seg_count = tr.segments.len();
    let body = format_transcript_for_llm(&tr, MAX_PROMPT_CHARS);

    let req = LlmRequest {
        system: concat!(
            "Ты — аналитик встреч. Верни СТРОГО валидный JSON без пояснений вокруг со следующей схемой:\n",
            "{\n",
            "  \"title\": \"Краткое название встречи (3–7 слов)\",\n",
            "  \"category\": \"standup\" | \"planning\" | \"architecture\" | \"1on1\" | \"client\" | \"demo\" | \"retro\" | \"interview\" | \"other\",\n",
            "  \"chapters\": [{\"start_i\": 0, \"end_i\": 10, \"title\": \"Название главы\", \"short\": \"Коротко\"}],\n",
            "  \"phrase_types\": {\"<индекс реплики>\": \"decision\" | \"action\" | \"question\" | \"risk\"},\n",
            "  \"importance\": {\"<индекс реплики>\": 0.0..1.0},\n",
            "  \"insights\": [{\"kind\": \"decision\" | \"action\" | \"risk\" | \"question\", \"text\": \"Суть\", \"refs\": [индексы]}]\n",
            "}\n",
            "Индексы start_i, end_i, refs и ключи phrase_types/importance должны соответствовать номерам [#N] из расшифровки. ",
            "Включай в phrase_types и importance только действительно значимые реплики."
        )
        .to_string(),
        prompt: format!("Всего реплик: {seg_count}.\n\nРасшифровка:\n\n{body}"),
        json_only: true,
    };

    let resp = complete(cfg, &req)?;
    let val = extract_json_block(&resp.text)?;

    let mut phrase_types = HashMap::new();
    if let Some(obj) = val.get("phrase_types").and_then(|v| v.as_object()) {
        for (k, v) in obj {
            if let Some(kind) = v.as_str() {
                phrase_types.insert(k.clone(), kind.to_string());
            }
        }
    }

    let mut importance = HashMap::new();
    if let Some(obj) = val.get("importance").and_then(|v| v.as_object()) {
        for (k, v) in obj {
            if let Some(score) = v.as_f64() {
                importance.insert(k.clone(), score.clamp(0.0, 1.0));
            }
        }
    }

    let mut chapters = Vec::new();
    if let Some(arr) = val.get("chapters").and_then(|v| v.as_array()) {
        for item in arr {
            let start_i = item.get("start_i").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let end_i = item
                .get("end_i")
                .and_then(|v| v.as_u64())
                .unwrap_or(seg_count.saturating_sub(1) as u64) as usize;
            if let Some(title) = item.get("title").and_then(|v| v.as_str()) {
                chapters.push(Chapter {
                    start_i: start_i.min(seg_count.saturating_sub(1)),
                    end_i: end_i.min(seg_count.saturating_sub(1)),
                    title: title.trim().to_string(),
                    short: item
                        .get("short")
                        .and_then(|v| v.as_str())
                        .map(|s| s.trim().to_string()),
                });
            }
        }
    }

    let mut insights = Vec::new();
    if let Some(arr) = val.get("insights").and_then(|v| v.as_array()) {
        for (i, item) in arr.iter().enumerate() {
            if let Some(text) = item.get("text").and_then(|v| v.as_str()) {
                let refs = item
                    .get("refs")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|n| n.as_u64().map(|x| x as usize))
                            .collect()
                    })
                    .unwrap_or_default();
                insights.push(Insight {
                    id: Some(format!("ins-{i}")),
                    kind: item
                        .get("kind")
                        .and_then(|v| v.as_str())
                        .unwrap_or("note")
                        .to_string(),
                    text: text.trim().to_string(),
                    refs,
                    why: None,
                });
            }
        }
    }

    let category = val
        .get("category")
        .and_then(|v| v.as_str())
        .map(|id| CategoryRef {
            id: Some(id.to_string()),
            source: Some("ai".to_string()),
            confidence: Some(0.85),
        });
    let title = val
        .get("title")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let now_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .ok();

    let analysis = Analysis {
        version: 1,
        model: Some(resp.model.unwrap_or(resp.provider)),
        created_at: now_ts,
        phrase_types,
        importance,
        chapters,
        insights,
        category: category.clone(),
        title: title.clone(),
        extra: Default::default(),
    };

    let json = serde_json::to_string_pretty(&analysis).unwrap_or_else(|_| "{}".into());
    write_atomic(&folder.join("analysis.json"), json.as_bytes())?;

    // Если у записи ещё нет пользовательского названия или категории — бережно дополняем meta.json
    update_meta_from_ai(folder, title.as_deref(), category);

    Ok(analysis)
}

/// 3. Придумать короткое содержательное название встречи и записать в `meta.json`.
pub fn generate_title(folder: &Path, cfg: &LlmConfig) -> Result<String, LlmError> {
    let tr = load_transcript(folder)?;
    let body = format_transcript_for_llm(&tr, 16_000);

    let req = LlmRequest {
        system: "Придумай короткое и точное русское название встречи (от 3 до 7 слов). Верни ТОЛЬКО само название, без кавычек, точки в конце и пояснений.".to_string(),
        prompt: format!("Начало расшифровки встречи:\n\n{body}"),
        json_only: false,
    };

    let resp = complete(cfg, &req)?;
    let clean = resp
        .text
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .trim_matches(['"', '«', '»', '.', ' '])
        .to_string();

    if !clean.is_empty() {
        let meta_path = folder.join("meta.json");
        let mut meta: RecordingMeta = fs::read_to_string(&meta_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        meta.title = Some(clean.clone());
        meta.title_source = Some("ai".to_string());
        let json = serde_json::to_string_pretty(&meta).unwrap_or_else(|_| "{}".into());
        write_atomic(&meta_path, json.as_bytes())?;
    }

    Ok(clean)
}

/// 4. Улучшить термины и опечатки ASR в `transcript.json`, не трогая таймкоды и спикеров.
pub fn improve_transcript(
    folder: &Path,
    cfg: &LlmConfig,
    glossary: Option<&str>,
) -> Result<usize, LlmError> {
    let mut tr = load_transcript(folder)?;
    if tr.segments.is_empty() {
        return Ok(0);
    }

    let body = format_transcript_for_llm(&tr, MAX_PROMPT_CHARS);
    let gloss = glossary
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|g| format!("\nСловарь терминов и имён:\n{g}\n"))
        .unwrap_or_default();

    let req = LlmRequest {
        system: concat!(
            "Ты — редактор технических расшифровок (ASR). Исправь только явные ошибки распознавания ",
            "(искажённые термины, названия технологий, аббревиатуры, имена). Не переписывай живую речь ",
            "и не сокращай реплики. Верни СТРОГО JSON вида {\"edits\": {\"<индекс>\": \"исправленный текст\"}} ",
            "только для тех реплик, где действительно нужна правка."
        )
        .to_string(),
        prompt: format!("{gloss}\nРасшифровка:\n\n{body}"),
        json_only: true,
    };

    let resp = complete(cfg, &req)?;
    let val = extract_json_block(&resp.text)?;
    let edits_obj = val
        .get("edits")
        .and_then(|v| v.as_object())
        .or_else(|| val.as_object());

    let mut applied = 0usize;
    if let Some(obj) = edits_obj {
        for (k, v) in obj {
            let Ok(idx) = k.trim_start_matches('#').parse::<usize>() else {
                continue;
            };
            let Some(new_text) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            if let Some(seg) = tr.segments.get_mut(idx) {
                if seg.text != new_text {
                    seg.text = new_text.to_string();
                    applied += 1;
                }
            }
        }
    }

    if applied > 0 {
        let json = serde_json::to_string_pretty(&tr).unwrap_or_else(|_| "{}".into());
        write_atomic(&folder.join("transcript.json"), json.as_bytes())?;
    }

    Ok(applied)
}

fn update_meta_from_ai(folder: &Path, title: Option<&str>, category: Option<CategoryRef>) {
    let meta_path = folder.join("meta.json");
    let mut meta: RecordingMeta = fs::read_to_string(&meta_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let mut changed = false;
    if meta.title.as_deref().unwrap_or("").trim().is_empty() {
        if let Some(t) = title {
            meta.title = Some(t.to_string());
            meta.title_source = Some("ai".to_string());
            changed = true;
        }
    }
    if meta.category.is_none() {
        if let Some(cat) = category {
            meta.category = Some(cat);
            changed = true;
        }
    }
    if changed {
        if let Ok(json) = serde_json::to_string_pretty(&meta) {
            let _ = write_atomic(&meta_path, json.as_bytes());
        }
    }
}
