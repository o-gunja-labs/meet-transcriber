//! Системные службы настольного приложения:
//! автозапуск с ОС (LaunchAgent / Windows Run), словарь терминов (`hotwords.txt`),
//! правила автозамен (`replacements.json`), профиль «Мой голос», диагностика и проверка обновлений.

use meet_audio::{capture_mic_sample_16k, check_permissions, AudioPermissions};
use meet_core::paths::write_atomic;
use meet_core::{AppPaths, Settings, VoiceFile, VoiceSample};
use meet_llm::{detect_providers, LlmConfig, ProviderInfo};
use meet_ml::diarize::extract_voice_embedding;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplacementRule {
    pub find: String,
    pub replace: String,
    #[serde(default)]
    pub case_sensitive: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OwnerVoiceStatus {
    pub enrolled: bool,
    pub owner_name: String,
    pub sample_count: usize,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticsPayload {
    pub version: String,
    pub platform: String,
    pub data_dir: String,
    pub recordings_dir: String,
    pub voices_dir: String,
    pub models_dir: String,
    pub recordings_bytes: u64,
    pub models_bytes: u64,
    pub cache_bytes: u64,
    pub permissions: AudioPermissions,
    pub providers: Vec<ProviderInfo>,
    pub http_api_enabled: bool,
    pub http_api_port: u16,
    pub autostart_enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateInfo {
    pub current: String,
    pub latest: Option<String>,
    pub has_update: bool,
    #[serde(default)]
    pub is_prerelease: bool,
    pub url: Option<String>,
    pub notes: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LegacyArtifact {
    pub id: String,
    pub label: String,
    pub path: String,
    pub bytes: u64,
    pub is_dir: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LegacyCleanupReport {
    pub total_bytes: u64,
    pub items: Vec<LegacyArtifact>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LegacyCleanupResult {
    pub freed_bytes: u64,
    pub removed_count: usize,
    pub errors: Vec<String>,
}

/// Фактическая отображаемая версия сборки (учитывает `MEET_RELEASE_VERSION`, например `1.0.0-beta`).
pub fn app_version() -> &'static str {
    match option_env!("MEET_RELEASE_VERSION") {
        Some(v) if !v.is_empty() => v,
        _ => env!("CARGO_PKG_VERSION"),
    }
}

#[cfg(target_os = "macos")]
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Установить или удалить автозапуск Meet при входе в ОС.
pub fn apply_autostart(enabled: bool) -> Result<bool, String> {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var("HOME").map_err(|e| e.to_string())?;
        let agents_dir = PathBuf::from(home).join("Library").join("LaunchAgents");
        let plist = agents_dir.join("com.meet.desktop.plist");
        let legacy_plist = agents_dir.join("Meet.plist");
        // Убираем старый LaunchAgent от 0.6.x, чтобы не запускать две копии
        if legacy_plist.is_file() {
            let _ = fs::remove_file(&legacy_plist);
        }
        if !enabled {
            if plist.is_file() {
                let _ = fs::remove_file(&plist);
            }
            return Ok(false);
        }
        fs::create_dir_all(&agents_dir).map_err(|e| e.to_string())?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let exe_escaped = xml_escape(&exe.to_string_lossy());
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>com.meet.desktop</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe_escaped}</string>
    <string>--autostart</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
</dict>
</plist>
"#
        );
        write_atomic(&plist, xml.as_bytes()).map_err(|e| e.to_string())?;
        Ok(true)
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        if !enabled {
            let _ = Command::new("reg")
                .args(["delete", key, "/v", "Meet", "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            return Ok(false);
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let status = Command::new("reg")
            .args([
                "add",
                key,
                "/v",
                "Meet",
                "/t",
                "REG_SZ",
                "/d",
                &format!("\"{}\" --autostart", exe.display()),
                "/f",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err("Не удалось записать ключ автозапуска в реестр".into());
        }
        Ok(true)
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        Ok(enabled)
    }
}

pub fn is_autostart_registered() -> bool {
    #[cfg(target_os = "macos")]
    {
        std::env::var("HOME")
            .map(|h| {
                PathBuf::from(h)
                    .join("Library")
                    .join("LaunchAgents")
                    .join("com.meet.desktop.plist")
                    .is_file()
            })
            .unwrap_or(false)
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        Command::new("reg")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                "/v",
                "Meet",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        false
    }
}

pub fn hotwords_path(paths: &AppPaths) -> PathBuf {
    paths.data_dir.join("hotwords.txt")
}

pub fn read_hotwords(paths: &AppPaths) -> String {
    fs::read_to_string(hotwords_path(paths)).unwrap_or_default()
}

pub fn save_hotwords(paths: &AppPaths, text: &str) -> Result<(), String> {
    let p = hotwords_path(paths);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    write_atomic(&p, text.as_bytes()).map_err(|e| e.to_string())
}

pub fn replacements_path(paths: &AppPaths) -> PathBuf {
    paths.data_dir.join("replacements.json")
}

pub fn read_replacements(paths: &AppPaths) -> Vec<ReplacementRule> {
    let mut out: Vec<ReplacementRule> = Vec::new();
    let mut seen = std::collections::HashSet::<String>::new();

    // 1. Читаем `replacements.json` (1.0)
    if let Ok(raw) = fs::read_to_string(replacements_path(paths)) {
        if let Ok(list) = serde_json::from_str::<Vec<ReplacementRule>>(&raw) {
            for r in list {
                let key = fold_yo(&r.find.trim().to_lowercase());
                if !key.is_empty() && seen.insert(key) {
                    out.push(r);
                }
            }
        }
    }

    // 2. Подтягиваем `asr.replacements` из `config.json` (формат 0.6.8: [{"from", "to"}])
    if let Ok(raw) = fs::read_to_string(paths.config_path()) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
            if let Some(arr) = val
                .get("asr")
                .and_then(|a| a.get("replacements"))
                .and_then(|r| r.as_array())
            {
                for item in arr {
                    let find = item
                        .get("from")
                        .or_else(|| item.get("find"))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .unwrap_or("");
                    let replace = item
                        .get("to")
                        .or_else(|| item.get("replace"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if find.is_empty() {
                        continue;
                    }
                    let key = fold_yo(&find.to_lowercase());
                    if seen.insert(key) {
                        out.push(ReplacementRule {
                            find: find.to_string(),
                            replace: replace.to_string(),
                            case_sensitive: item
                                .get("case_sensitive")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false),
                        });
                    }
                }
            }
        }
    }
    out
}

pub(crate) fn fold_yo(s: &str) -> String {
    s.replace('ё', "е")
}

pub fn save_replacements(paths: &AppPaths, rules: &[ReplacementRule]) -> Result<(), String> {
    let p = replacements_path(paths);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let json = serde_json::to_string_pretty(rules).map_err(|e| e.to_string())?;
    write_atomic(&p, json.as_bytes()).map_err(|e| e.to_string())
}

/// Применить список правил автозамен к `transcript.json` записи.
pub fn apply_replacements_to_folder(folder: &Path, rules: &[ReplacementRule]) -> usize {
    if rules.is_empty() {
        return 0;
    }
    let tr_path = folder.join("transcript.json");
    let Ok(raw) = fs::read_to_string(&tr_path) else {
        return 0;
    };
    let Ok(mut tr) = serde_json::from_str::<meet_core::Transcript>(&raw) else {
        return 0;
    };
    let mut changed = 0usize;
    for seg in &mut tr.segments {
        let mut text = seg.text.clone();
        for rule in rules {
            if rule.find.trim().is_empty() {
                continue;
            }
            if rule.case_sensitive {
                text = text.replace(&rule.find, &rule.replace);
            } else {
                text = replace_case_insensitive(&text, &rule.find, &rule.replace);
            }
        }
        if text != seg.text {
            seg.text = text;
            changed += 1;
        }
    }
    if changed > 0 {
        if let Ok(out) = serde_json::to_string_pretty(&tr) {
            let _ = write_atomic(&tr_path, out.as_bytes());
        }
    }
    changed
}

pub fn replace_case_insensitive(text: &str, find: &str, replace: &str) -> String {
    let needle = fold_yo(&find.to_lowercase());
    if needle.is_empty() {
        return text.to_string();
    }
    let mut result = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let needle_chars: Vec<char> = needle.chars().collect();
    let nlen = needle_chars.len();
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let check_left_boundary = needle_chars.first().copied().map(is_word).unwrap_or(false);
    let check_right_boundary = needle_chars.last().copied().map(is_word).unwrap_or(false);

    let mut i = 0usize;
    while i < chars.len() {
        if i + nlen <= chars.len() {
            let left_ok = !check_left_boundary || i == 0 || !is_word(chars[i - 1]);
            let right_ok =
                !check_right_boundary || i + nlen == chars.len() || !is_word(chars[i + nlen]);
            if left_ok && right_ok {
                let slice_matches = chars[i..i + nlen].iter().zip(&needle_chars).all(|(c, nc)| {
                    let lc = c.to_lowercase().next().unwrap_or(*c);
                    let folded = if lc == 'ё' { 'е' } else { lc };
                    folded == *nc
                });
                if slice_matches {
                    result.push_str(replace);
                    i += nlen;
                    continue;
                }
            }
        }
        result.push(chars[i]);
        i += 1;
    }
    result
}

/// Профиль «Мой голос» — совместим с 0.6.8 (`<voices_dir>/_owner/owner.json`) и 1.0 (`data_dir/owner_voice.json`).
pub fn owner_voice_path(paths: &AppPaths, settings: &Settings) -> PathBuf {
    let v06 = settings.voices_dir(paths).join("_owner").join("owner.json");
    if v06.is_file() {
        return v06;
    }
    let legacy = paths.data_dir.join("owner_voice.json");
    if legacy.is_file() {
        return legacy;
    }
    v06
}

pub fn get_owner_voice(paths: &AppPaths, settings: &Settings) -> OwnerVoiceStatus {
    let owner_name = settings.asr.owner_name.clone();
    let path = owner_voice_path(paths, settings);
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(vf) = serde_json::from_str::<VoiceFile>(&raw) {
            if !vf.samples.is_empty() {
                let updated_at = vf.samples.last().and_then(|s| s.date.clone());
                return OwnerVoiceStatus {
                    enrolled: true,
                    owner_name,
                    sample_count: vf.samples.len(),
                    updated_at,
                };
            }
        }
    }
    OwnerVoiceStatus {
        enrolled: false,
        owner_name,
        sample_count: 0,
        updated_at: None,
    }
}

pub fn enroll_owner_voice(
    paths: &AppPaths,
    settings: &Settings,
    seconds: u32,
) -> Result<OwnerVoiceStatus, String> {
    let pcm = capture_mic_sample_16k(
        settings.recording.mic_device.as_deref(),
        settings.recording.skip_bluetooth_mic,
        seconds,
    )?;
    let models_dir = settings.models_dir(paths);
    let emb = extract_voice_embedding(&models_dir, &pcm)
        .map_err(|e| format!("Не удалось извлечь вектор голоса (убедитесь, что модели ONNX скачаны): {e}"))?;

    let path = settings.voices_dir(paths).join("_owner").join("owner.json");
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut vf: VoiceFile = fs::read_to_string(&path)
        .or_else(|_| fs::read_to_string(paths.data_dir.join("owner_voice.json")))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    vf.samples.push(VoiceSample {
        embedding: emb,
        source: Some("enroll".into()),
        label: Some(settings.asr.owner_name.clone()),
        date: Some(today.clone()),
        recording: None,
        id: Some(Uuid::new_v4().simple().to_string()),
        extra: Default::default(),
    });
    let json = serde_json::to_string_pretty(&vf).map_err(|e| e.to_string())?;
    write_atomic(&path, json.as_bytes()).map_err(|e| e.to_string())?;

    Ok(OwnerVoiceStatus {
        enrolled: true,
        owner_name: settings.asr.owner_name.clone(),
        sample_count: vf.samples.len(),
        updated_at: Some(today),
    })
}

pub fn delete_owner_voice(paths: &AppPaths, settings: &Settings) -> Result<OwnerVoiceStatus, String> {
    for p in [
        settings.voices_dir(paths).join("_owner").join("owner.json"),
        paths.data_dir.join("owner_voice.json"),
    ] {
        if p.is_file() {
            fs::remove_file(&p).map_err(|e| e.to_string())?;
        }
    }
    Ok(get_owner_voice(paths, settings))
}

pub fn get_diagnostics(paths: &AppPaths, settings: &Settings) -> DiagnosticsPayload {
    let rec_dir = settings.recordings_dir(paths);
    let voices_dir = settings.voices_dir(paths);
    let models_dir = settings.models_dir(paths);
    let cache_dir = std::env::temp_dir().join("meet-playback-cache");
    let llm_cfg = LlmConfig::from(&settings.llm);

    DiagnosticsPayload {
        version: app_version().to_string(),
        platform: format!("{} ({})", std::env::consts::OS, std::env::consts::ARCH),
        data_dir: paths.data_dir.to_string_lossy().into_owned(),
        recordings_dir: rec_dir.to_string_lossy().into_owned(),
        voices_dir: voices_dir.to_string_lossy().into_owned(),
        models_dir: models_dir.to_string_lossy().into_owned(),
        recordings_bytes: dir_size(&rec_dir),
        models_bytes: dir_size(&models_dir),
        cache_bytes: dir_size(&cache_dir),
        permissions: check_permissions(),
        providers: detect_providers(&llm_cfg),
        http_api_enabled: settings.developer.http_api_enabled,
        http_api_port: settings.developer.http_api_port,
        autostart_enabled: is_autostart_registered(),
    }
}

pub fn check_for_updates() -> UpdateInfo {
    let current = app_version().to_string();
    // Список последних релизов включает и стабильные, и pre-release (бета-сборки).
    let url = "https://api.github.com/repos/rnv812/meet-transcriber/releases?per_page=15";
    let res = ureq::get(url)
        .header("User-Agent", "Meet/1.0")
        .header("Accept", "application/vnd.github+json")
        .call();

    match res {
        Ok(mut resp) => match resp.body_mut().read_to_string() {
            Ok(body) => match serde_json::from_str::<serde_json::Value>(&body) {
                Ok(v) => pick_best_release(&v, &current),
                Err(e) => UpdateInfo {
                    current,
                    latest: None,
                    has_update: false,
                    is_prerelease: false,
                    url: None,
                    notes: None,
                    error: Some(e.to_string()),
                },
            },
            Err(e) => UpdateInfo {
                current,
                latest: None,
                has_update: false,
                is_prerelease: false,
                url: None,
                notes: None,
                error: Some(e.to_string()),
            },
        },
        Err(e) => UpdateInfo {
            current,
            latest: None,
            has_update: false,
            is_prerelease: false,
            url: None,
            notes: None,
            error: Some(format!("Не удалось проверить обновления: {e}")),
        },
    }
}

fn pick_best_release(list: &serde_json::Value, current: &str) -> UpdateInfo {
    let Some(items) = list.as_array() else {
        return UpdateInfo {
            current: current.to_string(),
            latest: None,
            has_update: false,
            is_prerelease: false,
            url: None,
            notes: None,
            error: Some("Неожиданный формат ответа GitHub Releases".into()),
        };
    };

    struct ReleaseCandidate {
        parsed: Semver,
        version: String,
        is_prerelease: bool,
        html_url: Option<String>,
        notes: Option<String>,
    }

    let mut best: Option<ReleaseCandidate> = None;
    for item in items {
        if item.get("draft").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        let Some(tag_raw) = item.get("tag_name").and_then(|s| s.as_str()) else {
            continue;
        };
        let version = tag_raw.trim().trim_start_matches(['v', 'V']).to_string();
        let Some(parsed) = parse_semver(&version) else {
            continue;
        };
        let is_prerelease = item
            .get("prerelease")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || !parsed.pre.is_empty();
        let html_url = item
            .get("html_url")
            .and_then(|s| s.as_str())
            .map(String::from);
        let notes = item.get("body").and_then(|s| s.as_str()).map(String::from);

        let replace = match &best {
            None => true,
            Some(prev) => parsed > prev.parsed,
        };
        if replace {
            best = Some(ReleaseCandidate {
                parsed,
                version,
                is_prerelease,
                html_url,
                notes,
            });
        }
    }

    match best {
        Some(c) => {
            let has_update = is_newer_version(&c.version, current);
            UpdateInfo {
                current: current.to_string(),
                latest: Some(c.version),
                has_update,
                is_prerelease: c.is_prerelease,
                url: c.html_url,
                notes: c.notes,
                error: None,
            }
        }
        None => UpdateInfo {
            current: current.to_string(),
            latest: None,
            has_update: false,
            is_prerelease: false,
            url: None,
            notes: None,
            error: None,
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Semver {
    core: [u64; 3],
    pre: Vec<String>,
}

fn parse_semver(text: &str) -> Option<Semver> {
    let text = text.trim().trim_start_matches(['v', 'V']);
    let text = text.split_once('+').map_or(text, |(c, _)| c);
    let (core_str, pre_str) = match text.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (text, None),
    };
    let mut parts = core_str.split('.');
    let mut core = [0u64; 3];
    for slot in &mut core {
        let p = parts.next()?;
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *slot = p.parse().ok()?;
    }
    if parts.next().is_some() {
        return None;
    }
    let pre = match pre_str {
        None => Vec::new(),
        Some(p) => {
            let items: Vec<String> = p.split('.').map(str::to_string).collect();
            if items.iter().any(|s| s.is_empty()) {
                return None;
            }
            items
        }
    };
    Some(Semver { core, pre })
}

impl Ord for Semver {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        self.core.cmp(&other.core).then_with(|| {
            match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => {
                    for (a, b) in self.pre.iter().zip(&other.pre) {
                        let ord = match (a.parse::<u64>(), b.parse::<u64>()) {
                            (Ok(x), Ok(y)) => x.cmp(&y),
                            (Ok(_), Err(_)) => Ordering::Less,
                            (Err(_), Ok(_)) => Ordering::Greater,
                            (Err(_), Err(_)) => a.cmp(b),
                        };
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                    self.pre.len().cmp(&other.pre.len())
                }
            }
        })
    }
}

impl PartialOrd for Semver {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn is_newer_version(candidate: &str, current: &str) -> bool {
    match (parse_semver(candidate), parse_semver(current)) {
        (Some(c), Some(cur)) => c > cur,
        _ => false,
    }
}

fn dir_size(path: &Path) -> u64 {
    let mut total = 0u64;
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                total += meta.len();
            } else if meta.is_dir() {
                total += dir_size(&p);
            }
        }
    }
    total
}

fn path_size(path: &Path) -> u64 {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => dir_size(path),
        Ok(meta) => meta.len(),
        Err(_) => 0,
    }
}

/// Прочитать путь внешней папки движка/моделей из указателя 0.6.x (`storage.json` / `storage-models.json`).
fn read_legacy_pointer(data_dir: &Path, filename: &str) -> Option<PathBuf> {
    let raw = fs::read_to_string(data_dir.join(filename)).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let path_str = val
        .as_str()
        .or_else(|| val.get("path").and_then(|v| v.as_str()))
        .or_else(|| val.get("root").and_then(|v| v.as_str()))?;
    let trimmed = path_str.trim();
    if trimmed.is_empty() {
        return None;
    }
    let p = PathBuf::from(trimmed);
    p.is_dir().then_some(p)
}

/// Найти строго известные устаревшие файлы и папки от Meet 0.6.x.
/// Пользовательские данные (`recordings`, `voices`, `config.json`, `hotwords.txt`,
/// `owner_voice.json`, `index-v1.db`) и модели Meet 1.0 (`sherpa-onnx-*`, `silero_*`, `wespeaker_*`)
/// никогда не попадают в этот список.
pub fn scan_legacy_artifacts(paths: &AppPaths, settings: &Settings) -> LegacyCleanupReport {
    use std::collections::HashSet;

    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut items: Vec<LegacyArtifact> = Vec::new();

    let mut push_path = |id: &str, label: &str, p: PathBuf| {
        if !p.exists() {
            return;
        }
        let canon = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        if !seen.insert(canon) {
            return;
        }
        let is_dir = p.is_dir();
        let bytes = path_size(&p);
        items.push(LegacyArtifact {
            id: id.to_string(),
            label: label.to_string(),
            path: p.to_string_lossy().into_owned(),
            bytes,
            is_dir,
        });
    };

    // 1. Старый Python-движок 0.6.x (`engine/` в data_dir или во внешней папке из storage.json)
    push_path(
        "legacy-engine",
        "Python-движок 0.6.x (venv, PyTorch, pyannote)",
        paths.data_dir.join("engine"),
    );
    if let Some(ext_root) = read_legacy_pointer(&paths.data_dir, "storage.json") {
        push_path(
            "legacy-engine-ext",
            "Python-движок 0.6.x (внешняя папка)",
            ext_root.join("engine"),
        );
    }

    // 2. Старые модели распознавания 0.6.x (`gigaam/`, `hf/`, `xet/`)
    let mut model_roots = vec![settings.models_dir(paths), paths.default_models_dir()];
    if let Some(ext_root) = read_legacy_pointer(&paths.data_dir, "storage.json") {
        model_roots.push(ext_root.join("models"));
    }
    if let Some(ext_models) = read_legacy_pointer(&paths.data_dir, "storage-models.json") {
        model_roots.push(ext_models);
    }

    let legacy_model_dirs = [
        ("gigaam", "Старые веса GigaAM 0.6.x (PyTorch)"),
        ("hf", "Кэш моделей Hugging Face 0.6.x"),
        ("xet", "Кэш загрузчика моделей 0.6.x (xet)"),
    ];
    for root in model_roots {
        for (sub, label) in legacy_model_dirs {
            push_path(&format!("legacy-model-{sub}"), label, root.join(sub));
        }
    }

    // 3. Служебные файлы резидента 0.6.x (agy-clean используется самим Meet 1.0, его не трогаем!)
    let legacy_files = [
        "watch.log",
        "gpu.lock",
        "tray.lock",
        "command",
        "last_version",
        "wizard_done",
        "login-path.txt",
        "autostart.json",
        "storage.json",
        "storage-models.json",
    ];
    for fname in legacy_files {
        push_path(
            &format!("legacy-file-{fname}"),
            &format!("Служебный файл 0.6.x ({fname})"),
            paths.data_dir.join(fname),
        );
    }

    // 4. Компоненты старого установщика Windows 0.6.x в data_dir
    #[cfg(target_os = "windows")]
    {
        push_path(
            "legacy-win-desktop",
            "Старый исполняемый файл meet-desktop.exe",
            paths.data_dir.join("meet-desktop.exe"),
        );
        let res_dir = paths.data_dir.join("resources");
        for bin in ["uv.exe", "ffmpeg.exe"] {
            push_path(
                &format!("legacy-win-{bin}"),
                &format!("Старый компонент 0.6.x ({bin})"),
                res_dir.join(bin),
            );
        }
        if let Ok(entries) = fs::read_dir(&res_dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) == Some("whl") {
                    let name = p
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    push_path(
                        &format!("legacy-win-whl-{name}"),
                        &format!("Установочный пакет 0.6.x ({name})"),
                        p,
                    );
                }
            }
        }
    }

    items.sort_by_key(|a| std::cmp::Reverse(a.bytes));
    let total_bytes = items.iter().map(|i| i.bytes).sum();
    LegacyCleanupReport { total_bytes, items }
}

/// Удалить все найденные устаревшие артефакты 0.6.x.
pub fn clean_legacy_artifacts(paths: &AppPaths, settings: &Settings) -> LegacyCleanupResult {
    let report = scan_legacy_artifacts(paths, settings);
    let mut freed_bytes = 0u64;
    let mut removed_count = 0usize;
    let mut errors = Vec::new();

    for item in report.items {
        let p = PathBuf::from(&item.path);
        if !p.exists() {
            continue;
        }
        let res = if item.is_dir {
            fs::remove_dir_all(&p)
        } else {
            fs::remove_file(&p)
        };
        match res {
            Ok(()) => {
                freed_bytes += item.bytes;
                removed_count += 1;
            }
            Err(e) => {
                errors.push(format!("{}: {e}", item.label));
            }
        }
    }

    LegacyCleanupResult {
        freed_bytes,
        removed_count,
        errors,
    }
}

// ── Категории и группы (совместимы с 0.6.x) ──────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CategoryDef {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub color: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupDef {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub color: Option<String>,
}

fn default_categories() -> Vec<CategoryDef> {
    vec![
        CategoryDef { id: "meeting".into(), label: "Встреча".into(), color: Some("#3b82f6".into()) },
        CategoryDef { id: "standup".into(), label: "Дейлик".into(), color: Some("#10b981".into()) },
        CategoryDef { id: "one_on_one".into(), label: "1-on-1".into(), color: Some("#8b5cf6".into()) },
        CategoryDef { id: "interview".into(), label: "Интервью".into(), color: Some("#f59e0b".into()) },
        CategoryDef { id: "demo".into(), label: "Демо".into(), color: Some("#06b6d4".into()) },
        CategoryDef { id: "personal".into(), label: "Личное".into(), color: Some("#ec4899".into()) },
    ]
}

pub fn list_categories(paths: &AppPaths) -> Vec<CategoryDef> {
    // 1. Пользовательские категории 1.0 (`categories.json`)
    if let Ok(raw) = fs::read_to_string(paths.data_dir.join("categories.json")) {
        if let Some(parsed) = parse_categories_json(&raw) {
            return parsed;
        }
    }
    // 2. Категории из `config.json` 0.6.8 (`categories: [{id, name, color, description}]`)
    if let Ok(raw) = fs::read_to_string(paths.config_path()) {
        if let Some(parsed) = parse_categories_json(&raw) {
            return parsed;
        }
    }
    default_categories()
}

fn parse_categories_json(raw: &str) -> Option<Vec<CategoryDef>> {
    if let Ok(list) = serde_json::from_str::<Vec<CategoryDef>>(raw) {
        if !list.is_empty() {
            return Some(list);
        }
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
        if let Some(arr) = v.get("categories").and_then(|x| x.as_array()) {
            let parsed: Vec<CategoryDef> = arr
                .iter()
                .filter_map(|item| {
                    let id = item.get("id").and_then(|s| s.as_str())?.to_string();
                    let label = item
                        .get("label")
                        .or_else(|| item.get("name"))
                        .and_then(|s| s.as_str())
                        .unwrap_or(&id)
                        .to_string();
                    let color = item.get("color").and_then(|s| s.as_str()).map(String::from);
                    Some(CategoryDef { id, label, color })
                })
                .collect();
            if !parsed.is_empty() {
                return Some(parsed);
            }
        }
    }
    None
}

pub fn save_categories(paths: &AppPaths, categories: &[CategoryDef]) -> Result<(), String> {
    let clean: Vec<CategoryDef> = categories
        .iter()
        .filter(|c| !c.id.trim().is_empty() && !c.label.trim().is_empty())
        .map(|c| CategoryDef {
            id: c.id.trim().to_string(),
            label: c.label.trim().to_string(),
            color: c.color.clone(),
        })
        .collect();
    let bytes = serde_json::to_vec_pretty(&clean).map_err(|e| e.to_string())?;
    write_atomic(&paths.data_dir.join("categories.json"), &bytes).map_err(|e| e.to_string())
}

pub fn list_groups(paths: &AppPaths, recordings_dir: &Path) -> Vec<GroupDef> {
    // Приоритет 1: `<recordings_dir>/.meet-groups.json` (0.6.8, синхронизируется Syncthing)
    let sync_path = recordings_dir.join(".meet-groups.json");
    if let Ok(raw) = fs::read_to_string(&sync_path) {
        if let Some(parsed) = parse_groups_json(&raw) {
            return parsed;
        }
    }
    // Приоритет 2: `<data_dir>/groups.json`
    if let Ok(raw) = fs::read_to_string(paths.data_dir.join("groups.json")) {
        if let Some(parsed) = parse_groups_json(&raw) {
            return parsed;
        }
    }
    Vec::new()
}

fn parse_groups_json(raw: &str) -> Option<Vec<GroupDef>> {
    if let Ok(list) = serde_json::from_str::<Vec<GroupDef>>(raw) {
        return Some(list);
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw) {
        if let Some(arr) = v.get("groups").and_then(|x| x.as_array()) {
            let parsed: Vec<GroupDef> = arr
                .iter()
                .filter_map(|item| {
                    let id = item.get("id").and_then(|s| s.as_str())?.to_string();
                    let name = item
                        .get("name")
                        .or_else(|| item.get("label"))
                        .and_then(|s| s.as_str())
                        .unwrap_or(&id)
                        .to_string();
                    let color = item.get("color").and_then(|s| s.as_str()).map(String::from);
                    Some(GroupDef { id, name, color })
                })
                .collect();
            return Some(parsed);
        }
    }
    None
}

pub fn save_groups(
    paths: &AppPaths,
    recordings_dir: &Path,
    groups: &[GroupDef],
) -> Result<(), String> {
    let clean: Vec<GroupDef> = groups
        .iter()
        .filter(|g| !g.id.trim().is_empty() && !g.name.trim().is_empty())
        .map(|g| GroupDef {
            id: g.id.trim().to_string(),
            name: g.name.trim().to_string(),
            color: g.color.clone(),
        })
        .collect();

    // Пишем в формате 0.6.8 `{"version": 1, "groups": [...]}` в `<recordings_dir>/.meet-groups.json`
    let sync_path = recordings_dir.join(".meet-groups.json");
    let wrapper = serde_json::json!({
        "version": 1,
        "groups": clean,
    });
    let bytes = serde_json::to_vec_pretty(&wrapper).map_err(|e| e.to_string())?;
    if recordings_dir.is_dir() {
        write_atomic(&sync_path, &bytes).map_err(|e| e.to_string())?;
    } else {
        write_atomic(&paths.data_dir.join("groups.json"), &bytes).map_err(|e| e.to_string())?;
    }
    Ok(())
}

// ── Объединение нескольких записей в одну (аудио + транскрипт + слова) ───────

pub fn merge_recordings(
    store: &meet_store::Store,
    ids: &[String],
    title: Option<String>,
    keep_originals: bool,
) -> Result<meet_core::RecordingSummary, String> {
    if ids.len() < 2 {
        return Err("Выберите минимум 2 записи для объединения".into());
    }

    let mut details = Vec::with_capacity(ids.len());
    for id in ids {
        let d = store.get_recording_detail(id).map_err(|e| e.to_string())?;
        details.push(d);
    }
    details.sort_by(|a, b| a.summary.started_at.cmp(&b.summary.started_at));

    let first_prefix = details[0]
        .summary
        .id
        .get(..16)
        .unwrap_or(&details[0].summary.id);
    let base_id = format!("{first_prefix}_merged");
    let rec_root = store.recordings_dir();
    fs::create_dir_all(&rec_root).map_err(|e| e.to_string())?;

    let mut new_id = base_id.clone();
    let mut suffix = 2usize;
    while rec_root.join(&new_id).exists() {
        new_id = format!("{base_id}_{suffix}");
        suffix += 1;
    }
    let dest_dir = rec_root.join(&new_id);
    fs::create_dir_all(&dest_dir).map_err(|e| e.to_string())?;

    let opus_path = dest_dir.join("source.opus");
    let mut opus_writer =
        meet_audio::encoder::OpusTrackWriter::create(&opus_path, 64).map_err(|e| e.to_string())?;
    let mut resampler =
        meet_audio::encoder::StreamResampler::new(16_000, meet_audio::encoder::OPUS_SAMPLE_RATE);
    let mut pcm48_buf = Vec::new();
    let mut any_audio = false;

    let mut merged_segments: Vec<meet_core::Segment> = Vec::new();
    let mut merged_word_items: Vec<serde_json::Value> = Vec::new();
    let mut merged_summaries: Vec<String> = Vec::new();
    let mut offset_s = 0.0f64;

    for det in &details {
        let dir = PathBuf::from(&det.summary.path);
        // 1. Декодируем аудиодорожку (миксуя sys + mic если есть обе)
        let sys_pcm = store
            .resolve_audio_file(&det.summary.id, "sys")
            .ok()
            .and_then(|p| meet_ml::audio::decode_to_mono_16k(&p).ok());
        let mic_pcm = store
            .resolve_audio_file(&det.summary.id, "mic")
            .ok()
            .and_then(|p| meet_ml::audio::decode_to_mono_16k(&p).ok());

        let part_pcm: Option<Vec<f32>> = match (sys_pcm, mic_pcm) {
            (Some(sys), Some(mic)) => {
                let len = sys.len().max(mic.len());
                let mut mixed = Vec::with_capacity(len);
                for i in 0..len {
                    let s = sys.get(i).copied().unwrap_or(0.0);
                    let m = mic.get(i).copied().unwrap_or(0.0);
                    mixed.push((s + m).tanh());
                }
                Some(mixed)
            }
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => store
                .resolve_audio_file(&det.summary.id, "both")
                .ok()
                .and_then(|p| meet_ml::audio::decode_to_mono_16k(&p).ok()),
        };

        let mut part_dur_s = det.summary.duration_s;
        if let Some(pcm16) = part_pcm {
            if !pcm16.is_empty() {
                any_audio = true;
                part_dur_s = pcm16.len() as f64 / 16_000.0;
                pcm48_buf.clear();
                resampler.push_mono(&pcm16, &mut pcm48_buf);
                opus_writer
                    .push_48k_mono(&pcm48_buf)
                    .map_err(|e| e.to_string())?;
            }
        }

        // 2. Смещаем сегменты транскрипта
        if let Some(ref tr) = det.transcript {
            for seg in &tr.segments {
                if seg.end > part_dur_s {
                    part_dur_s = seg.end;
                }
                let mut shifted = seg.clone();
                shifted.start += offset_s;
                shifted.end += offset_s;
                merged_segments.push(shifted);
            }
        }

        // 3. Смещаем words.json если есть
        if let Some(ref words_groups) = det.words {
            for wg in words_groups {
                if wg.is_empty() {
                    continue;
                }
                let s0 = wg.first().map(|w| w.start + offset_s).unwrap_or(offset_s);
                let e0 = wg.last().map(|w| w.end + offset_s).unwrap_or(offset_s);
                let ws: Vec<serde_json::Value> = wg
                    .iter()
                    .map(|w| {
                        serde_json::json!([
                            ((w.start + offset_s) * 100.0).round() / 100.0,
                            ((w.end + offset_s) * 100.0).round() / 100.0,
                            w.text
                        ])
                    })
                    .collect();
                merged_word_items.push(serde_json::json!([
                    (s0 * 100.0).round() / 100.0,
                    (e0 * 100.0).round() / 100.0,
                    ws
                ]));
            }
        }

        if let Some(ref sm) = det.summary_md {
            if !sm.trim().is_empty() {
                merged_summaries.push(format!("## {}\n\n{}", det.summary.title, sm.trim()));
            }
        }

        // Небольшая пауза 0.5 сек между склеенными частями
        let _ = dir;
        if any_audio {
            let _ = opus_writer.push_silence(meet_audio::encoder::OPUS_SAMPLE_RATE as usize / 2);
        }
        offset_s += part_dur_s + 0.5;
    }

    let _ = opus_writer.finish();
    if !any_audio {
        let _ = fs::remove_file(&opus_path);
    }

    let merged_title = title
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{} (объединённая)", details[0].summary.title));

    let mut meta = meet_core::RecordingMeta {
        title: Some(merged_title),
        title_source: Some("user".into()),
        source: Some("merged".into()),
        category: details[0].meta.category.clone(),
        group: details[0].meta.group.clone(),
        ..Default::default()
    };
    meta.extra.insert(
        "merged_from".into(),
        serde_json::json!(details.iter().map(|d| d.summary.id.clone()).collect::<Vec<_>>()),
    );
    let meta_bytes = serde_json::to_vec_pretty(&meta).map_err(|e| e.to_string())?;
    write_atomic(&dest_dir.join("meta.json"), &meta_bytes).map_err(|e| e.to_string())?;

    if !merged_segments.is_empty() {
        let tr = meet_core::Transcript {
            version: 1,
            segments: merged_segments,
            ..Default::default()
        };
        let tr_bytes = serde_json::to_vec_pretty(&tr).map_err(|e| e.to_string())?;
        write_atomic(&dest_dir.join("transcript.json"), &tr_bytes).map_err(|e| e.to_string())?;
    }

    if !merged_word_items.is_empty() {
        let w_json = serde_json::json!({ "version": 1, "items": merged_word_items });
        let w_bytes = serde_json::to_vec(&w_json).map_err(|e| e.to_string())?;
        write_atomic(&dest_dir.join("words.json"), &w_bytes).map_err(|e| e.to_string())?;
    }

    if !merged_summaries.is_empty() {
        let combined = merged_summaries.join("\n\n---\n\n");
        write_atomic(&dest_dir.join("summary.md"), combined.as_bytes())
            .map_err(|e| e.to_string())?;
    }

    let summary = store.reindex_id(&new_id).map_err(|e| e.to_string())?;
    if !keep_originals {
        for orig_id in ids {
            if orig_id != &new_id {
                let _ = store.delete_recording(orig_id);
            }
        }
    }
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_orders_prereleases_and_final_versions_correctly() {
        assert!(is_newer_version("1.0.0-beta", "0.6.8"));
        assert!(is_newer_version("1.0.0-beta.2", "1.0.0-beta"));
        assert!(is_newer_version("1.0.0-beta.10", "1.0.0-beta.2"));
        assert!(is_newer_version("1.0.0-rc.1", "1.0.0-beta.9"));
        assert!(is_newer_version("1.0.0", "1.0.0-beta"));
        assert!(is_newer_version("1.0.0", "1.0.0-rc.1"));
        assert!(!is_newer_version("1.0.0-beta", "1.0.0"));
        assert!(!is_newer_version("0.6.8", "1.0.0-beta"));
        assert!(!is_newer_version("1.0.0-beta", "1.0.0-beta"));
    }

    #[test]
    fn pick_best_release_includes_prereleases_and_ignores_drafts() {
        let json = serde_json::json!([
            {
                "tag_name": "v1.0.0-beta.3",
                "draft": true,
                "prerelease": true,
                "html_url": "https://example.com/draft"
            },
            {
                "tag_name": "v1.0.0-beta.2",
                "draft": false,
                "prerelease": true,
                "html_url": "https://example.com/beta2",
                "body": "Beta 2"
            },
            {
                "tag_name": "v0.6.8",
                "draft": false,
                "prerelease": false,
                "html_url": "https://example.com/068"
            }
        ]);
        let info = pick_best_release(&json, "1.0.0-beta");
        assert!(info.has_update);
        assert!(info.is_prerelease);
        assert_eq!(info.latest.as_deref(), Some("1.0.0-beta.2"));
        assert_eq!(info.url.as_deref(), Some("https://example.com/beta2"));
    }

    #[test]
    fn legacy_cleanup_removes_only_06x_files_and_preserves_user_data() {
        let data_dir =
            std::env::temp_dir().join(format!("meet-legacy-test-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&data_dir).unwrap();
        let paths = AppPaths {
            data_dir: data_dir.clone(),
        };
        let settings = Settings::default();

        // Пользовательские данные и новые модели 1.0 (должны выжить)
        fs::create_dir_all(data_dir.join("recordings/2026-01-01")).unwrap();
        fs::write(data_dir.join("recordings/2026-01-01/meta.json"), b"{}").unwrap();
        fs::create_dir_all(data_dir.join("voices")).unwrap();
        fs::write(data_dir.join("voices/alice.json"), b"{}").unwrap();
        fs::write(data_dir.join("config.json"), b"{\"version\":3}").unwrap();
        fs::create_dir_all(data_dir.join("models/sherpa-onnx-gigaam")).unwrap();
        fs::write(data_dir.join("models/silero_vad_v5.onnx"), b"onnx").unwrap();
        // Активный профиль agy-clean используется самим Meet 1.0 и тоже должен выжить
        fs::create_dir_all(data_dir.join("agy-clean/config")).unwrap();
        fs::write(data_dir.join("agy-clean/config/mcp_config.json"), b"{}").unwrap();

        // Устаревший мусор 0.6.x (должен удалиться)
        fs::create_dir_all(data_dir.join("engine/venv")).unwrap();
        fs::write(data_dir.join("engine/venv/python"), vec![0u8; 1024]).unwrap();
        fs::create_dir_all(data_dir.join("models/gigaam")).unwrap();
        fs::write(data_dir.join("models/gigaam/weights.ckpt"), vec![0u8; 2048]).unwrap();
        fs::write(data_dir.join("watch.log"), b"old log").unwrap();

        let report = scan_legacy_artifacts(&paths, &settings);
        assert!(report.total_bytes >= 3072);
        assert!(report.items.iter().any(|i| i.id == "legacy-engine"));
        assert!(report.items.iter().any(|i| i.id == "legacy-model-gigaam"));
        assert!(!report.items.iter().any(|i| i.path.contains("agy-clean")));

        let res = clean_legacy_artifacts(&paths, &settings);
        assert!(res.errors.is_empty());
        assert!(res.freed_bytes >= 3072);
        assert!(!data_dir.join("engine").exists());
        assert!(!data_dir.join("models/gigaam").exists());
        assert!(!data_dir.join("watch.log").exists());

        // Всё важное нетронуто
        assert!(data_dir.join("recordings/2026-01-01/meta.json").is_file());
        assert!(data_dir.join("voices/alice.json").is_file());
        assert!(data_dir.join("config.json").is_file());
        assert!(data_dir.join("models/sherpa-onnx-gigaam").is_dir());
        assert!(data_dir.join("models/silero_vad_v5.onnx").is_file());
        assert!(data_dir.join("agy-clean/config/mcp_config.json").is_file());

        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn fold_yo_normalizes_cyrillic_and_deduplicates_replacement_rules() {
        assert_eq!(fold_yo(&"Артём".to_lowercase()), fold_yo(&"артем".to_lowercase()));

        let dir = std::env::temp_dir().join(format!("meet-repl-test-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let tr = serde_json::json!({
            "segments": [
                { "start": 0.0, "end": 2.0, "speaker": "Вы", "text": "Подключаем кликхаус и кафку" }
            ]
        });
        fs::write(dir.join("transcript.json"), tr.to_string()).unwrap();

        let rules = vec![ReplacementRule {
            find: "кликхаус".into(),
            replace: "ClickHouse".into(),
            case_sensitive: false,
        }];
        let changed = apply_replacements_to_folder(&dir, &rules);
        assert_eq!(changed, 1);
        let after = fs::read_to_string(dir.join("transcript.json")).unwrap();
        assert!(after.contains("ClickHouse"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tauri_deadlock_guard_critical_commands_must_be_async() {
        // Охранный тест против Tauri 2 / wry#583 и tray.set_tooltip deadlock:
        // команды, управляющие записью и созданием/показом окон, обязаны быть `pub async fn`,
        // чтобы никогда не выполняться синхронно на главном UI-потоке.
        let src = include_str!("commands.rs");
        for fn_name in [
            "start_recording",
            "stop_recording",
            "set_recording_title",
            "open_live_hud",
            "close_live_hud",
            "set_hud_mode",
            "set_hud_pinned",
            "toggle_hud_maximize",
            "show_main_window",
            "hide_tray_panel",
        ] {
            let expected = format!("pub async fn {fn_name}");
            assert!(
                src.contains(&expected),
                "Критическая Tauri-команда `{fn_name}` должна быть объявлена как `{expected}` (защита от deadlock на main thread)"
            );
        }
    }
}
