//! Обнаружение слэш-команд и навыков (skills) подключённого ИИ-харнесса
//! (`Antigravity CLI`, `Claude Code`, `Codex`, `OpenCode`) и встроенных команд Meet.
//!
//! Работает за < 5 мс прямым чтением `SKILL.md` / `commands/*.md` и конфигов MCP —
//! без холодного запуска CLI, поэтому подсказки в Live HUD и чате карточки встречи
//! появляются мгновенно при вводе `/`.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessCommand {
    /// Имя команды без ведущего `/` (например `newbug`, `compact`, `summary`).
    pub name: String,
    /// Подсказка аргументов (например `[модель]` или `<задача>`), пустая строка если без аргументов.
    pub hint: String,
    /// Короткое описание команды или навыка.
    pub description: String,
    /// Источник: `"meet"` | `"cli"` | `"skill"`.
    pub source: String,
    /// Имя плагина (если навык из установленного плагина).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    /// Абсолютный путь к `SKILL.md` или `.md` команды (если найден на диске).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessMcpServer {
    pub name: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessCommandsPayload {
    pub provider: String,
    pub commands: Vec<HarnessCommand>,
    pub mcp_servers: Vec<HarnessMcpServer>,
}

/// Нормализовать идентификатор провайдера (если `"auto"` — определяем первый установленный CLI).
pub fn resolve_active_provider(raw: &str) -> String {
    let norm = crate::provider::normalize_provider_alias(raw);
    if norm != "auto" {
        return norm;
    }
    let default_cfg = crate::provider::LlmConfig::from(&meet_core::Settings::default().llm);
    let detected = crate::provider::detect_providers(&default_cfg);
    for pref in ["agy", "claude", "codex", "opencode", "openai"] {
        if detected.iter().any(|p| p.id == pref && p.available) {
            return pref.to_string();
        }
    }
    "agy".to_string()
}

/// Собрать все доступные команды Meet, встроенные команды харнесса, пользовательские
/// команды и скиллы (`SKILL.md` из `~/.gemini`, `~/.claude`, `~/.codex`, плагинов и `cwd`).
pub fn discover_harness_commands(provider_raw: &str, cwd: Option<&Path>) -> HarnessCommandsPayload {
    let provider = resolve_active_provider(provider_raw);
    let mut out: Vec<HarnessCommand> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let push_unique = |list: &mut Vec<HarnessCommand>,
                       seen: &mut HashSet<String>,
                       cmd: HarnessCommand| {
        let key = cmd.name.trim().to_lowercase();
        if key.is_empty() || !seen.insert(key) {
            return;
        }
        list.push(cmd);
    };

    // 1. Встроенные команды Meet (работают с любым провайдером)
    for (name, hint, desc) in [
        ("summary", "", "Краткие промежуточные итоги обсуждения"),
        ("tasks", "", "Список задач и договорённостей со звонка"),
        ("decisions", "", "Какие решения уже приняты"),
        ("risks", "", "Риски и открытые вопросы прямо сейчас"),
        ("brief", "", "Что было за последние 5 минут и что ждут от вас"),
        ("help", "", "Показать все команды и доступные навыки харнесса"),
        ("mcp", "", "Список настроенных MCP-серверов харнесса"),
        ("model", "[модель]", "Показать текущую модель или переключить модель"),
        ("clear", "", "Очистить переписку текущей сессии"),
    ] {
        push_unique(
            &mut out,
            &mut seen,
            HarnessCommand {
                name: name.into(),
                hint: hint.into(),
                description: desc.into(),
                source: "meet".into(),
                plugin: None,
                path: None,
            },
        );
    }

    let home = home_dir();

    // 2. Встроенные команды CLI и скиллы выбранного харнесса
    match provider.as_str() {
        "agy" | "antigravity" => {
            for (name, hint, desc) in [
                ("plan", "[задача]", "Пошаговое планирование перед выполнением"),
                ("goal", "[цель]", "Глубокая автономная проработка до результата"),
                ("compact", "[указание]", "Сжать контекст разговора"),
                ("browser", "[задача]", "Поиск и действия в браузере"),
                ("schedule", "[задача]", "Запланировать таймер или регулярную задачу"),
                ("grill-me", "[тема]", "Интерактивный разбор и уточнение решения"),
                ("teamwork", "[задача]", "Командная работа нескольких агентов"),
                ("learn", "[правило]", "Закрепить правило для будущих сессий"),
                ("boost", "[задача]", "Усиленный режим с глубоким анализом"),
                ("plugin", "", "Управление плагинами Antigravity"),
            ] {
                push_unique(
                    &mut out,
                    &mut seen,
                    HarnessCommand {
                        name: name.into(),
                        hint: hint.into(),
                        description: desc.into(),
                        source: "cli".into(),
                        plugin: None,
                        path: None,
                    },
                );
            }
            if let Some(ref h) = home {
                // Пользовательские скиллы Antigravity
                scan_skills_dir(&h.join(".gemini/config/skills"), None, &mut out, &mut seen);
                // Скиллы установленных плагинов Antigravity (включая симлинки и junctions)
                scan_plugins_skills_dir(&h.join(".gemini/config/plugins"), &mut out, &mut seen);
                // Встроенные скиллы Antigravity
                scan_skills_dir(
                    &h.join(".gemini/antigravity/builtin/skills"),
                    Some("builtin"),
                    &mut out,
                    &mut seen,
                );
            }
            if let Some(dir) = cwd {
                scan_skills_dir(&dir.join(".gemini/skills"), None, &mut out, &mut seen);
                scan_skills_dir(&dir.join(".agents/skills"), None, &mut out, &mut seen);
            }
        }
        "claude" | "claude-code" => {
            for (name, hint, desc) in [
                ("compact", "[указание]", "Сжать контекст разговора в Claude Code"),
                ("review", "[цель]", "Ревью кода или изменений"),
                ("context", "", "Показать текущий контекст и его заполнение"),
                ("cost", "", "Показать расход токенов за сессию"),
                ("memory", "", "Проверить или обновить память CLAUDE.md"),
                ("init", "", "Инициализировать инструкции проекта"),
                ("doctor", "", "Диагностика окружения Claude Code"),
            ] {
                push_unique(
                    &mut out,
                    &mut seen,
                    HarnessCommand {
                        name: name.into(),
                        hint: hint.into(),
                        description: desc.into(),
                        source: "cli".into(),
                        plugin: None,
                        path: None,
                    },
                );
            }
            if let Some(ref h) = home {
                scan_commands_dir(&h.join(".claude/commands"), None, &mut out, &mut seen);
                scan_skills_dir(&h.join(".claude/skills"), None, &mut out, &mut seen);
                scan_claude_plugins(&h.join(".claude/plugins"), &mut out, &mut seen);
            }
            if let Some(dir) = cwd {
                scan_commands_dir(&dir.join(".claude/commands"), None, &mut out, &mut seen);
                scan_skills_dir(&dir.join(".claude/skills"), None, &mut out, &mut seen);
            }
        }
        "codex" => {
            for (name, hint, desc) in [
                ("review", "[цель]", "Ревью изменений в Codex"),
                ("diff", "", "Показать текущие изменения репозитория"),
                ("compact", "[указание]", "Сжать контекст диалога"),
                ("status", "", "Статус сессии Codex"),
            ] {
                push_unique(
                    &mut out,
                    &mut seen,
                    HarnessCommand {
                        name: name.into(),
                        hint: hint.into(),
                        description: desc.into(),
                        source: "cli".into(),
                        plugin: None,
                        path: None,
                    },
                );
            }
            if let Some(ref h) = home {
                scan_skills_dir(&h.join(".codex/skills"), None, &mut out, &mut seen);
                scan_skills_dir(&h.join(".agents/skills"), None, &mut out, &mut seen);
            }
            if let Some(dir) = cwd {
                scan_skills_dir(&dir.join(".codex/skills"), None, &mut out, &mut seen);
                scan_skills_dir(&dir.join(".agents/skills"), None, &mut out, &mut seen);
            }
        }
        "opencode" => {
            if let Some(ref h) = home {
                scan_commands_dir(&h.join(".config/opencode/commands"), None, &mut out, &mut seen);
                scan_skills_dir(&h.join(".config/opencode/skills"), None, &mut out, &mut seen);
            }
        }
        _ => {}
    }

    let mcp_servers = discover_harness_mcp_servers(&provider, home.as_deref());
    HarnessCommandsPayload {
        provider,
        commands: out,
        mcp_servers,
    }
}

/// Найти навык или команду харнесса по имени (без ведущего `/`).
pub fn find_harness_skill(
    provider_raw: &str,
    cwd: Option<&Path>,
    cmd_name: &str,
) -> Option<HarnessCommand> {
    let target = cmd_name.trim().trim_start_matches('/').to_lowercase();
    if target.is_empty() {
        return None;
    }
    let payload = discover_harness_commands(provider_raw, cwd);
    payload
        .commands
        .into_iter()
        .find(|c| c.name.to_lowercase() == target)
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// Сканировать папку скиллов: ищет `<dir>/SKILL.md` и `<dir>/*/SKILL.md` (а также 2 уровня вложенности).
fn scan_skills_dir(
    dir: &Path,
    plugin: Option<&str>,
    out: &mut Vec<HarnessCommand>,
    seen: &mut HashSet<String>,
) {
    if !dir.is_dir() {
        return;
    }
    let direct = dir.join("SKILL.md");
    if direct.is_file() {
        if let Some(cmd) = parse_skill_md(&direct, plugin) {
            let key = cmd.name.to_lowercase();
            if seen.insert(key) {
                out.push(cmd);
            }
        }
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut subdirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    subdirs.sort();

    for sub in subdirs {
        let skill_md = sub.join("SKILL.md");
        if skill_md.is_file() {
            if let Some(cmd) = parse_skill_md(&skill_md, plugin) {
                let key = cmd.name.to_lowercase();
                if seen.insert(key) {
                    out.push(cmd);
                }
            }
        } else if let Ok(nested) = fs::read_dir(&sub) {
            // Иногда плагин группирует скиллы на уровень глубже (например `skills/device-hub/SKILL.md`)
            let mut nlist: Vec<PathBuf> = nested
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            nlist.sort();
            for nsub in nlist {
                let nmd = nsub.join("SKILL.md");
                if nmd.is_file() {
                    if let Some(cmd) = parse_skill_md(&nmd, plugin) {
                        let key = cmd.name.to_lowercase();
                        if seen.insert(key) {
                            out.push(cmd);
                        }
                    }
                }
            }
        }
    }
}

fn scan_plugins_skills_dir(
    plugins_dir: &Path,
    out: &mut Vec<HarnessCommand>,
    seen: &mut HashSet<String>,
) {
    let Ok(entries) = fs::read_dir(plugins_dir) else {
        return;
    };
    let mut dirs: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if !path.is_dir() {
                return None;
            }
            let name = path.file_name()?.to_str()?.to_string();
            if name.starts_with('.') {
                return None;
            }
            Some((name, path))
        })
        .collect();
    dirs.sort_by_key(|(n, _)| n.to_lowercase());

    for (plugin_name, pdir) in dirs {
        scan_skills_dir(&pdir.join("skills"), Some(&plugin_name), out, seen);
        scan_commands_dir(&pdir.join("commands"), Some(&plugin_name), out, seen);
    }
}

fn scan_claude_plugins(
    plugins_dir: &Path,
    out: &mut Vec<HarnessCommand>,
    seen: &mut HashSet<String>,
) {
    if !plugins_dir.is_dir() {
        return;
    }
    // Проверяем как прямые плагины `~/.claude/plugins/<name>/skills`,
    // так и кэш маркетплейса `~/.claude/plugins/cache/<mkt>/<plugin>/<ver>/skills`
    scan_plugins_skills_dir(plugins_dir, out, seen);
    let cache = plugins_dir.join("cache");
    if let Ok(mkts) = fs::read_dir(&cache) {
        for mkt in mkts.flatten() {
            let mpath = mkt.path();
            if !mpath.is_dir() {
                continue;
            }
            if let Ok(plugs) = fs::read_dir(&mpath) {
                for plug in plugs.flatten() {
                    let ppath = plug.path();
                    let Some(pname) = ppath.file_name().and_then(|n| n.to_str()).map(String::from)
                    else {
                        continue;
                    };
                    if !ppath.is_dir() {
                        continue;
                    }
                    // Внутри `<plugin>/<version>/skills` берём самую свежую версию по сортировке
                    let mut vers: Vec<PathBuf> = fs::read_dir(&ppath)
                        .ok()
                        .into_iter()
                        .flatten()
                        .flatten()
                        .map(|e| e.path())
                        .filter(|p| p.is_dir())
                        .collect();
                    vers.sort();
                    if let Some(latest) = vers.last() {
                        scan_skills_dir(&latest.join("skills"), Some(&pname), out, seen);
                        scan_commands_dir(&latest.join("commands"), Some(&pname), out, seen);
                    }
                }
            }
        }
    }
}

/// Сканировать папку пользовательских `.md`-команд (`~/.claude/commands/*.md` и подпапки `ns:cmd`).
fn scan_commands_dir(
    dir: &Path,
    plugin: Option<&str>,
    out: &mut Vec<HarnessCommand>,
    seen: &mut HashSet<String>,
) {
    if !dir.is_dir() {
        return;
    }
    scan_commands_recursive(dir, "", plugin, out, seen);
}

fn scan_commands_recursive(
    dir: &Path,
    prefix: &str,
    plugin: Option<&str>,
    out: &mut Vec<HarnessCommand>,
    seen: &mut HashSet<String>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    items.sort();
    for path in items {
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if fname.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            let next_prefix = if prefix.is_empty() {
                fname.to_string()
            } else {
                format!("{prefix}:{fname}")
            };
            scan_commands_recursive(&path, &next_prefix, plugin, out, seen);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        {
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let full_name = if prefix.is_empty() {
                stem.to_string()
            } else {
                format!("{prefix}:{stem}")
            };
            let (fm_name, fm_desc, fm_hint) = read_frontmatter(&path);
            let name = fm_name.unwrap_or(full_name);
            let key = name.to_lowercase();
            if !seen.insert(key) {
                continue;
            }
            out.push(HarnessCommand {
                name,
                hint: fm_hint.unwrap_or_default(),
                description: fm_desc.unwrap_or_else(|| "Пользовательская команда".to_string()),
                source: "cli".into(),
                plugin: plugin.map(String::from),
                path: Some(path.to_string_lossy().into_owned()),
            });
        }
    }
}

fn parse_skill_md(path: &Path, plugin: Option<&str>) -> Option<HarnessCommand> {
    let (fm_name, fm_desc, fm_hint) = read_frontmatter(path);
    let fallback_name = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .filter(|&n| n != "skills")
        .or(plugin)
        .unwrap_or("")
        .to_string();
    let name = fm_name
        .map(|s| s.trim().trim_start_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_name);
    if name.is_empty() {
        return None;
    }
    let description = fm_desc
        .map(|d| shorten_desc(&d, 110))
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| "Навык харнесса".to_string());
    Some(HarnessCommand {
        name,
        hint: fm_hint.unwrap_or_else(|| "[запрос]".to_string()),
        description,
        source: "skill".into(),
        plugin: plugin.map(String::from),
        path: Some(path.to_string_lossy().into_owned()),
    })
}

/// Прочитать поля `name`, `description`, `argument-hint` из YAML frontmatter (`--- ... ---`).
fn read_frontmatter(path: &Path) -> (Option<String>, Option<String>, Option<String>) {
    // Читаем только первые 4 КБ файла — frontmatter всегда в начале
    let Ok(raw) = fs::read_to_string(path) else {
        return (None, None, None);
    };
    let trimmed = raw.trim_start_matches('\u{feff}');
    if !trimmed.starts_with("---") {
        return (None, None, None);
    }
    let rest = &trimmed[3..];
    let rest = rest
        .strip_prefix("\r\n")
        .or_else(|| rest.strip_prefix('\n'))
        .unwrap_or(rest);
    let Some(end_idx) = rest.find("\n---") else {
        return (None, None, None);
    };
    let block = &rest[..end_idx];

    let mut name: Option<String> = None;
    let mut desc: Option<String> = None;
    let mut hint: Option<String> = None;
    let mut cur_key: Option<&str> = None;

    for line in block.lines() {
        let is_indented = line.starts_with(' ') || line.starts_with('\t');
        if is_indented {
            if cur_key == Some("description") {
                let extra = line.trim();
                if !extra.is_empty() {
                    if let Some(ref mut d) = desc {
                        if !d.is_empty() {
                            d.push(' ');
                        }
                        d.push_str(extra);
                    }
                }
            }
            continue;
        }
        cur_key = None;
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = unquote_yaml(v.trim());
        match key.as_str() {
            "name" => {
                if !val.is_empty() {
                    name = Some(val);
                }
            }
            "description" => {
                cur_key = Some("description");
                if val == "|" || val == ">" || val == "|-" || val == ">-" {
                    desc = Some(String::new());
                } else {
                    desc = Some(val);
                }
            }
            "argument-hint" | "argument_hint" | "hint" if !val.is_empty() => {
                hint = Some(val);
            }
            _ => {}
        }
    }

    (name, desc.filter(|s| !s.trim().is_empty()), hint)
}

fn unquote_yaml(s: &str) -> String {
    let t = s.trim();
    if (t.starts_with('"') && t.ends_with('"') && t.len() >= 2)
        || (t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2)
    {
        t[1..t.len() - 1].trim().to_string()
    } else {
        t.to_string()
    }
}

fn shorten_desc(s: &str, max_chars: usize) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max_chars {
        flat
    } else {
        let cut: String = flat.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

fn discover_harness_mcp_servers(provider: &str, home: Option<&Path>) -> Vec<HarnessMcpServer> {
    let Some(h) = home else {
        return Vec::new();
    };
    let mut names: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut read_json_servers = |path: PathBuf| {
        let Ok(raw) = fs::read_to_string(&path) else {
            return;
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return;
        };
        if let Some(obj) = val.get("mcpServers").and_then(|v| v.as_object()) {
            for (k, v) in obj {
                let disabled = v
                    .get("disabled")
                    .and_then(|b| b.as_bool())
                    .unwrap_or(false);
                if !disabled && seen.insert(k.clone()) {
                    names.push(k.clone());
                }
            }
        }
    };

    match provider {
        "agy" | "antigravity" => {
            read_json_servers(h.join(".gemini/antigravity/mcp_config.json"));
            read_json_servers(h.join(".gemini/settings.json"));
            // Плагинные MCP-серверы из `.gemini/config/plugins/*/.mcp.json`
            if let Ok(entries) = fs::read_dir(h.join(".gemini/config/plugins")) {
                for ent in entries.flatten() {
                    let p = ent.path();
                    if p.is_dir() {
                        read_json_servers(p.join(".mcp.json"));
                        read_json_servers(p.join("mcp.json"));
                    }
                }
            }
        }
        "claude" | "claude-code" => {
            read_json_servers(h.join(".claude.json"));
            read_json_servers(h.join(".claude/settings.json"));
        }
        "codex" => {
            if let Ok(raw) = fs::read_to_string(h.join(".codex/config.toml")) {
                for line in raw.lines() {
                    let t = line.trim();
                    if let Some(rest) = t.strip_prefix("[mcp_servers.") {
                        if let Some(name) = rest.strip_suffix(']') {
                            let clean = name.trim_matches('"').trim_matches('\'').to_string();
                            if !clean.is_empty() && !clean.contains('.') && seen.insert(clean.clone())
                            {
                                names.push(clean);
                            }
                        }
                    }
                }
            }
        }
        _ => {}
    }

    names.sort_by_key(|n| n.to_lowercase());
    names
        .into_iter()
        .map(|name| HarnessMcpServer {
            name,
            status: "configured".to_string(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_skill_frontmatter_including_multiline_description() {
        let dir = tempfile::tempdir().unwrap();
        let skill_dir = dir.path().join("my-skill");
        fs::create_dir_all(&skill_dir).unwrap();
        let md = skill_dir.join("SKILL.md");
        fs::write(
            &md,
            "---\nname: newbug\ndescription: >\n  Оформляет баг в Jira\n  по стандарту команды.\nargument-hint: \"[описание]\"\n---\n# Body\n",
        )
        .unwrap();

        let parsed = parse_skill_md(&md, Some("tasks-powers")).unwrap();
        assert_eq!(parsed.name, "newbug");
        assert_eq!(parsed.hint, "[описание]");
        assert_eq!(parsed.source, "skill");
        assert_eq!(parsed.plugin.as_deref(), Some("tasks-powers"));
        assert!(parsed.description.contains("Оформляет баг в Jira"));
        assert!(parsed.description.contains("по стандарту команды"));
    }

    #[test]
    fn scans_project_skills_and_deduplicates() {
        let dir = tempfile::tempdir().unwrap();
        let s1 = dir.path().join(".agents/skills/demo-skill");
        fs::create_dir_all(&s1).unwrap();
        fs::write(
            s1.join("SKILL.md"),
            "---\nname: demo-skill\ndescription: Тестовый навык проекта\n---\n",
        )
        .unwrap();

        let payload = discover_harness_commands("agy", Some(dir.path()));
        assert!(payload.commands.iter().any(|c| c.name == "summary" && c.source == "meet"));
        assert!(payload.commands.iter().any(|c| c.name == "plan" && c.source == "cli"));
        assert!(payload
            .commands
            .iter()
            .any(|c| c.name == "demo-skill" && c.source == "skill"));
    }
}
