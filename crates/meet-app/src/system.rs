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
use std::process::Command;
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
    #[serde(default)]
    pub asset_name: Option<String>,
    #[serde(default)]
    pub asset_url: Option<String>,
    #[serde(default)]
    pub checksums_url: Option<String>,
    #[serde(default)]
    pub asset_size: Option<u64>,
    pub notes: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateInstallResult {
    pub installed_path: String,
    pub sha256_verified: bool,
    pub restarting: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateProgress {
    pub stage: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LegacyArtifact {
    pub id: String,
    pub label: String,
    pub path: String,
    pub bytes: u64,
    pub is_dir: bool,
    #[serde(default = "default_true_bool")]
    pub default_selected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

fn default_true_bool() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CliInstallStatus {
    pub bundled_path: Option<String>,
    pub in_path: bool,
    pub installed_path: Option<String>,
    pub hint: String,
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

/// На macOS процессы, запущенные из Finder/Dock (через launchd), получают урезанный `PATH`
/// (`/usr/bin:/bin:/usr/sbin:/sbin`). Подтягиваем пользовательский login `PATH` один раз при старте,
/// чтобы хуки (`claude`, `agy`, `python3`, `meet`, `uv`) и CLI-провайдеры всегда находились.
pub fn adopt_login_path() {
    #[cfg(target_os = "macos")]
    {
        use std::collections::HashSet;
        let cur = std::env::var("PATH").unwrap_or_default();
        let mut entries: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut push_path = |p: &str| {
            let trimmed = p.trim();
            if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                entries.push(trimmed.to_string());
            }
        };

        // 1. Login shell PATH (если shell ответит быстро)
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string());
        if let Ok(out) = Command::new(&shell)
            .args(["-lc", "printf '%s' \"$PATH\""])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
        {
            if out.status.success() {
                let raw = String::from_utf8_lossy(&out.stdout);
                for part in raw.split(':') {
                    push_path(part);
                }
            }
        }

        // 2. Стандартные пользовательские и Homebrew пути
        if let Ok(home) = std::env::var("HOME") {
            push_path(&format!("{home}/.local/bin"));
            push_path(&format!("{home}/.cargo/bin"));
            push_path(&format!("{home}/.npm-global/bin"));
            push_path(&format!("{home}/.bun/bin"));
        }
        push_path("/opt/homebrew/bin");
        push_path("/opt/homebrew/sbin");
        push_path("/usr/local/bin");

        // 3. Текущий PATH процесса
        for part in cur.split(':') {
            push_path(part);
        }

        if !entries.is_empty() {
            let joined = entries.join(":");
            std::env::set_var("PATH", joined);
        }
    }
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
pub fn apply_replacements_to_text(input: &str, rules: &[ReplacementRule]) -> String {
    let mut text = input.to_string();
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
    text
}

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
    let mut changed_indices = Vec::new();
    for (idx, seg) in tr.segments.iter_mut().enumerate() {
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
            changed_indices.push(idx);
        }
    }
    if !changed_indices.is_empty() {
        let _ = write_atomic(&folder.join("transcript.json.bak"), raw.as_bytes());
        if let Ok(out) = serde_json::to_string_pretty(&tr) {
            let _ = write_atomic(&tr_path, out.as_bytes());
        }
        meet_store::speakers::invalidate_words_for_indices(folder, &changed_indices);
        meet_store::speakers::sync_transcript_markdown(folder, &tr.segments);
    }
    changed_indices.len()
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

/// Вывести профиль «Мой голос» из существующих записей микрофона (без диктовки 5 с).
pub fn derive_owner_voice(
    paths: &AppPaths,
    settings: &Settings,
    store: &meet_store::Store,
    recording_id: Option<&str>,
) -> Result<OwnerVoiceStatus, String> {
    let candidates: Vec<String> = if let Some(id) = recording_id.filter(|s| !s.trim().is_empty()) {
        vec![id.to_string()]
    } else {
        store
            .list_recordings(&meet_core::LibraryQuery {
                limit: Some(15),
                ..Default::default()
            })
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|r| r.tracks.mic)
            .take(5)
            .map(|r| r.id)
            .collect()
    };

    if candidates.is_empty() {
        return Err("В библиотеке пока нет записей с дорожкой микрофона".into());
    }

    let owner_name = settings.asr.owner_name.clone();
    let models_dir = settings.models_dir(paths);
    let mut collected_pcm: Vec<f32> = Vec::new();
    let mut used_rec_id: Option<String> = None;
    const TARGET_SAMPLES: usize = 16_000 * 18; // до 18 с чистой речи

    for rec_id in candidates {
        if collected_pcm.len() >= TARGET_SAMPLES {
            break;
        }
        let Ok(dir) = store.recording_dir(&rec_id) else {
            continue;
        };
        let mic_path = ["mic.opus", "mic.wav"]
            .iter()
            .map(|n| dir.join(n))
            .find(|p| p.is_file());
        let Some(mic_path) = mic_path else {
            continue;
        };
        let Ok(pcm) = meet_ml::audio::decode_to_mono_16k(&mic_path) else {
            continue;
        };
        if pcm.len() < 16_000 * 2 {
            continue;
        }

        // Если есть расшифровка, выбираем чистые реплики владельца с дорожки mic
        let mut took_from_segments = false;
        if let Ok(detail) = store.get_recording_detail(&rec_id) {
            if let Some(tr) = detail.transcript {
                for seg in tr.segments {
                    if collected_pcm.len() >= TARGET_SAMPLES {
                        break;
                    }
                    let is_mic = seg.track.as_deref() == Some("mic");
                    let is_owner = seg.speaker == owner_name || seg.speaker == "Вы";
                    if !is_mic || !is_owner || seg.overlap || (seg.end - seg.start) < 1.2 {
                        continue;
                    }
                    let i0 = ((seg.start * 16_000.0).round() as usize).min(pcm.len());
                    let i1 = ((seg.end * 16_000.0).round() as usize).min(pcm.len());
                    if i1 > i0 + 8_000 {
                        let need = TARGET_SAMPLES.saturating_sub(collected_pcm.len());
                        let end = (i0 + need).min(i1);
                        collected_pcm.extend_from_slice(&pcm[i0..end]);
                        took_from_segments = true;
                        used_rec_id.get_or_insert_with(|| rec_id.clone());
                    }
                }
            }
        }

        // Фолбэк: если расшифровки ещё нет — берём активные нетихие участки `mic`
        if !took_from_segments && collected_pcm.len() < 16_000 * 5 {
            for chunk in pcm.chunks(16_000 / 2) {
                if collected_pcm.len() >= TARGET_SAMPLES {
                    break;
                }
                let rms = (chunk.iter().map(|x| x * x).sum::<f32>() / chunk.len() as f32).sqrt();
                if rms > 0.015 {
                    collected_pcm.extend_from_slice(chunk);
                    used_rec_id.get_or_insert_with(|| rec_id.clone());
                }
            }
        }
    }

    if collected_pcm.len() < 16_000 * 3 {
        return Err("Недостаточно чистой речи на дорожке микрофона (нужно минимум 3 с)".into());
    }

    let emb = extract_voice_embedding(&models_dir, &collected_pcm)
        .map_err(|e| format!("Не удалось извлечь вектор голоса (проверьте модели ONNX): {e}"))?;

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
        source: Some("derived".into()),
        label: Some(owner_name.clone()),
        date: Some(today.clone()),
        recording: used_rec_id,
        id: Some(Uuid::new_v4().simple().to_string()),
        extra: Default::default(),
    });
    let json = serde_json::to_string_pretty(&vf).map_err(|e| e.to_string())?;
    write_atomic(&path, json.as_bytes()).map_err(|e| e.to_string())?;

    Ok(OwnerVoiceStatus {
        enrolled: true,
        owner_name,
        sample_count: vf.samples.len(),
        updated_at: Some(today),
    })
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

fn empty_update_info(current: &str, error: Option<String>) -> UpdateInfo {
    UpdateInfo {
        current: current.to_string(),
        latest: None,
        has_update: false,
        is_prerelease: false,
        url: None,
        asset_name: None,
        asset_url: None,
        checksums_url: None,
        asset_size: None,
        notes: None,
        error,
    }
}

fn build_update_http_agent(timeout_secs: u64) -> ureq::Agent {
    let mut cfg_builder = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(timeout_secs)));
    match meet_llm::resolve_proxy_url(None) {
        Some(p) => {
            if let Ok(parsed) = ureq::Proxy::new(&p) {
                cfg_builder = cfg_builder.proxy(Some(parsed));
            } else {
                cfg_builder = cfg_builder.proxy(None);
            }
        }
        None => {
            cfg_builder = cfg_builder.proxy(None);
        }
    }
    ureq::Agent::new_with_config(cfg_builder.build())
}

pub fn check_for_updates() -> UpdateInfo {
    let current = app_version().to_string();
    let url = "https://api.github.com/repos/o-gunja-labs/meet-transcriber/releases?per_page=15";
    let agent = build_update_http_agent(15);
    let res = agent
        .get(url)
        .header("User-Agent", "Meet/1.0")
        .header("Accept", "application/vnd.github+json")
        .call();

    match res {
        Ok(mut resp) => match resp.body_mut().read_to_string() {
            Ok(body) => match serde_json::from_str::<serde_json::Value>(&body) {
                Ok(v) => pick_best_release(&v, &current),
                Err(e) => empty_update_info(&current, Some(e.to_string())),
            },
            Err(e) => empty_update_info(&current, Some(e.to_string())),
        },
        Err(e) => empty_update_info(&current, Some(format!("Не удалось проверить обновления: {e}"))),
    }
}

fn select_platform_assets(
    assets: &[serde_json::Value],
) -> (Option<String>, Option<String>, Option<u64>, Option<String>) {
    let mut checksums_url: Option<String> = None;
    let mut best_asset: Option<(i32, String, String, Option<u64>)> = None;

    for a in assets {
        let Some(name) = a.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let Some(dl_url) = a.get("browser_download_url").and_then(|v| v.as_str()) else {
            continue;
        };
        let size = a.get("size").and_then(|v| v.as_u64());
        let lower = name.to_ascii_lowercase();
        if lower == "sha256sums.txt" {
            checksums_url = Some(dl_url.to_string());
            continue;
        }
        let score = if cfg!(target_os = "macos") {
            if lower.ends_with(".dmg") {
                let arch_match = (cfg!(target_arch = "aarch64")
                    && (lower.contains("aarch64") || lower.contains("arm64")))
                    || (cfg!(target_arch = "x86_64")
                        && (lower.contains("x86_64") || lower.contains("x64")));
                if arch_match { 100 } else { 40 }
            } else {
                0
            }
        } else if cfg!(target_os = "windows") {
            if lower.ends_with("-setup.exe") || lower.ends_with("setup.exe") {
                100
            } else if lower.ends_with(".msi") {
                60
            } else {
                0
            }
        } else {
            0
        };
        if score > 0 && best_asset.as_ref().is_none_or(|b| score > b.0) {
            best_asset = Some((score, name.to_string(), dl_url.to_string(), size));
        }
    }

    match best_asset {
        Some((_, n, u, sz)) => (Some(n), Some(u), sz, checksums_url),
        None => (None, None, None, checksums_url),
    }
}

pub fn parse_sha256_sums(raw: &str, filename: &str) -> Option<String> {
    let target_lower = filename.trim().to_ascii_lowercase();
    for line in raw.lines() {
        let mut parts = line.split_whitespace();
        let hash = parts.next()?.trim();
        let fname = parts
            .next()
            .map(|s| s.trim_start_matches('*').trim())
            .unwrap_or("");
        if hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && fname.to_ascii_lowercase() == target_lower
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

pub fn compute_file_sha256(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = fs::File::open(path).map_err(|e| format!("Не удалось открыть файл: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn is_allowed_update_url(url: &str) -> bool {
    const ALLOWED_PREFIXES: &[&str] = &[
        "https://github.com/o-gunja-labs/meet-transcriber/releases/download/",
        "https://github.com/rnv812/meet-transcriber/releases/download/",
    ];
    ALLOWED_PREFIXES.iter().any(|prefix| url.starts_with(prefix))
}

/// Скачать установщик релиза, проверить контрольную сумму `SHA256SUMS.txt` и запустить установку.
pub fn download_and_install_update<F>(
    asset_url: &str,
    asset_name: &str,
    checksums_url: Option<&str>,
    mut on_progress: F,
) -> Result<UpdateInstallResult, String>
where
    F: FnMut(UpdateProgress),
{
    if !is_allowed_update_url(asset_url) {
        return Err("Адрес файла обновления не принадлежит репозиторию Meet".into());
    }
    if let Some(cu) = checksums_url {
        if !is_allowed_update_url(cu) {
            return Err("Адрес SHA256SUMS.txt не принадлежит репозиторию Meet".into());
        }
    }
    let clean_name = Path::new(asset_name)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Некорректное имя файла обновления".to_string())?;

    let dl_dir = std::env::temp_dir().join("meet-update");
    fs::create_dir_all(&dl_dir).map_err(|e| e.to_string())?;
    let target_path = dl_dir.join(clean_name);
    let tmp_path = dl_dir.join(format!("{clean_name}.part"));

    // 1. Потоковое скачивание файла обновления
    on_progress(UpdateProgress {
        stage: "downloading".into(),
        downloaded_bytes: 0,
        total_bytes: 0,
    });
    let agent = build_update_http_agent(300);
    let mut resp = agent
        .get(asset_url)
        .header("User-Agent", "Meet/1.0")
        .call()
        .map_err(|e| format!("Не удалось скачать обновление: {e}"))?;
    let total_bytes = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);

    {
        use std::io::{Read, Write};
        let mut reader = resp.body_mut().as_reader();
        let mut out = fs::File::create(&tmp_path).map_err(|e| e.to_string())?;
        let mut buf = [0u8; 64 * 1024];
        let mut downloaded = 0u64;
        let mut last_emit = std::time::Instant::now();
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("Обрыв загрузки обновления: {e}"))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            downloaded += n as u64;
            if last_emit.elapsed() >= std::time::Duration::from_millis(180) {
                last_emit = std::time::Instant::now();
                on_progress(UpdateProgress {
                    stage: "downloading".into(),
                    downloaded_bytes: downloaded,
                    total_bytes,
                });
            }
        }
        out.flush().map_err(|e| e.to_string())?;
        on_progress(UpdateProgress {
            stage: "verifying".into(),
            downloaded_bytes: downloaded,
            total_bytes: total_bytes.max(downloaded),
        });
    }

    // 2. Проверка контрольной суммы по SHA256SUMS.txt
    let mut sha256_verified = false;
    if let Some(cu) = checksums_url {
        let mut sum_resp = agent
            .get(cu)
            .header("User-Agent", "Meet/1.0")
            .call()
            .map_err(|e| format!("Не удалось скачать SHA256SUMS.txt: {e}"))?;
        let sums_raw = sum_resp
            .body_mut()
            .read_to_string()
            .map_err(|e| e.to_string())?;
        if let Some(expected) = parse_sha256_sums(&sums_raw, clean_name) {
            let actual = compute_file_sha256(&tmp_path)?;
            if actual != expected {
                let _ = fs::remove_file(&tmp_path);
                return Err(format!(
                    "Файл обновления повреждён (SHA-256 не совпал: ожидалось {}, получено {})",
                    &expected[..12],
                    &actual[..12]
                ));
            }
            sha256_verified = true;
        }
    }

    let _ = fs::remove_file(&target_path);
    fs::rename(&tmp_path, &target_path).map_err(|e| e.to_string())?;

    on_progress(UpdateProgress {
        stage: "installing".into(),
        downloaded_bytes: total_bytes,
        total_bytes,
    });

    // 3. Платформенная установка и перезапуск
    #[cfg(target_os = "macos")]
    {
        install_macos_dmg(&target_path, sha256_verified)
    }
    #[cfg(target_os = "windows")]
    {
        let is_msi = target_path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("msi"));
        let spawn_res = if is_msi {
            Command::new("msiexec").arg("/i").arg(&target_path).spawn()
        } else {
            Command::new(&target_path).spawn()
        };
        spawn_res.map_err(|e| format!("Не удалось запустить установщик: {e}"))?;
        Ok(UpdateInstallResult {
            installed_path: target_path.to_string_lossy().into_owned(),
            sha256_verified,
            restarting: true,
            message: "Установщик запущен, Meet завершается для обновления".into(),
        })
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Ok(UpdateInstallResult {
            installed_path: target_path.to_string_lossy().into_owned(),
            sha256_verified,
            restarting: false,
            message: format!("Обновление скачано: {}", target_path.display()),
        })
    }
}

#[cfg(target_os = "macos")]
fn install_macos_dmg(dmg_path: &Path, sha256_verified: bool) -> Result<UpdateInstallResult, String> {
    let mount_point = std::env::temp_dir().join(format!("meet-dmg-{}", Uuid::new_v4().simple()));
    let _ = fs::create_dir_all(&mount_point);
    let attach = Command::new("hdiutil")
        .args([
            "attach",
            "-nobrowse",
            "-readonly",
            "-mountpoint",
            &mount_point.to_string_lossy(),
            &dmg_path.to_string_lossy(),
        ])
        .output()
        .map_err(|e| format!("Не удалось смонтировать образ DMG: {e}"))?;
    if !attach.status.success() {
        let _ = Command::new("open").arg(dmg_path).spawn();
        return Ok(UpdateInstallResult {
            installed_path: dmg_path.to_string_lossy().into_owned(),
            sha256_verified,
            restarting: false,
            message: "Образ обновления открыт в Finder — перетащите Meet.app в «Программы»".into(),
        });
    }

    let app_in_dmg = mount_point.join("Meet.app");
    let target_app = PathBuf::from("/Applications/Meet.app");
    let exe_in_applications = std::env::current_exe()
        .ok()
        .is_some_and(|p| p.starts_with("/Applications/Meet.app"));

    let mut installed_automatically = false;
    if app_in_dmg.is_dir() && exe_in_applications {
        let staging = PathBuf::from("/Applications/Meet.app.new");
        let _ = fs::remove_dir_all(&staging);
        let cp_ok = Command::new("ditto")
            .args([
                app_in_dmg.to_string_lossy().as_ref(),
                staging.to_string_lossy().as_ref(),
            ])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if cp_ok {
            let backup = PathBuf::from("/Applications/Meet.app.prev");
            let _ = fs::remove_dir_all(&backup);
            if fs::rename(&target_app, &backup).is_ok() {
                if fs::rename(&staging, &target_app).is_ok() {
                    let _ = fs::remove_dir_all(&backup);
                    installed_automatically = true;
                } else {
                    let _ = fs::rename(&backup, &target_app);
                    let _ = fs::remove_dir_all(&staging);
                }
            } else {
                let _ = fs::remove_dir_all(&staging);
            }
        }
    }

    let _ = Command::new("hdiutil")
        .args(["detach", &mount_point.to_string_lossy(), "-quiet"])
        .status();
    let _ = fs::remove_dir_all(&mount_point);

    if installed_automatically {
        // Ждём фактического завершения текущего PID, чтобы новый экземпляр не закрылся
        // о `tauri-plugin-single-instance`, и только потом запускаем обновлённый Meet.app.
        let pid = std::process::id().to_string();
        let app_path = target_app.to_string_lossy().into_owned();
        let relaunch_script = r#"pid="$1"; app="$2"; i=0; while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 100 ]; do sleep 0.1; i=$((i+1)); done; sleep 0.2; open -a "$app""#;
        let _ = Command::new("/bin/sh")
            .args(["-c", relaunch_script, "meet-relaunch", &pid, &app_path])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        Ok(UpdateInstallResult {
            installed_path: target_app.to_string_lossy().into_owned(),
            sha256_verified,
            restarting: true,
            message: "Обновление установлено в /Applications/Meet.app, перезапускаю Meet".into(),
        })
    } else {
        let _ = Command::new("open").arg(dmg_path).spawn();
        Ok(UpdateInstallResult {
            installed_path: dmg_path.to_string_lossy().into_owned(),
            sha256_verified,
            restarting: false,
            message: "Образ обновления проверен и открыт в Finder — перетащите Meet в «Программы»"
                .into(),
        })
    }
}

fn pick_best_release(list: &serde_json::Value, current: &str) -> UpdateInfo {
    let Some(items) = list.as_array() else {
        return empty_update_info(current, Some("Неожиданный формат ответа GitHub Releases".into()));
    };

    struct ReleaseCandidate {
        parsed: Semver,
        version: String,
        is_prerelease: bool,
        html_url: Option<String>,
        asset_name: Option<String>,
        asset_url: Option<String>,
        checksums_url: Option<String>,
        asset_size: Option<u64>,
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
        let (asset_name, asset_url, asset_size, checksums_url) = item
            .get("assets")
            .and_then(|a| a.as_array())
            .map(|arr| select_platform_assets(arr))
            .unwrap_or((None, None, None, None));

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
                asset_name,
                asset_url,
                checksums_url,
                asset_size,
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
                asset_name: c.asset_name,
                asset_url: c.asset_url,
                checksums_url: c.checksums_url,
                asset_size: c.asset_size,
                notes: c.notes,
                error: None,
            }
        }
        None => empty_update_info(current, None),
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

    let mut push_path =
        |id: &str, label: &str, p: PathBuf, default_selected: bool, warning: Option<&str>| {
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
                default_selected,
                warning: warning.map(String::from),
            });
        };

    // 1. Старый Python-движок 0.6.x (`engine/` в data_dir или во внешней папке из storage.json)
    // По умолчанию НЕ отмечаем галочкой, если включены хуки или внутри лежит CLI, чтобы не сломать
    // внешние агентские скиллы, запускающие `engine/.../meet` или Python.
    let engine_warning = Some(
        "Если внешние скрипты или агентские скиллы запускают старый CLI/Python из engine/, снимите галочку или переведите их на встроенный `meet` из 1.0.",
    );
    let engine_default_sel = !settings.hooks.post_record && !settings.hooks.post_transcribe;
    push_path(
        "legacy-engine",
        "Python-движок 0.6.x (venv, PyTorch, pyannote, старый CLI)",
        paths.data_dir.join("engine"),
        engine_default_sel,
        engine_warning,
    );
    if let Some(ext_root) = read_legacy_pointer(&paths.data_dir, "storage.json") {
        push_path(
            "legacy-engine-ext",
            "Python-движок 0.6.x (внешняя папка)",
            ext_root.join("engine"),
            engine_default_sel,
            engine_warning,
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
            push_path(
                &format!("legacy-model-{sub}"),
                label,
                root.join(sub),
                true,
                None,
            );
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
            true,
            None,
        );
    }

    // 4. Компоненты старого установщика Windows 0.6.x в data_dir
    #[cfg(target_os = "windows")]
    {
        push_path(
            "legacy-win-desktop",
            "Старый исполняемый файл meet-desktop.exe",
            paths.data_dir.join("meet-desktop.exe"),
            true,
            None,
        );
        let res_dir = paths.data_dir.join("resources");
        for bin in ["uv.exe", "ffmpeg.exe"] {
            push_path(
                &format!("legacy-win-{bin}"),
                &format!("Старый компонент 0.6.x ({bin})"),
                res_dir.join(bin),
                true,
                None,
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
                        true,
                        None,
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
#[cfg(test)]
pub fn clean_legacy_artifacts(paths: &AppPaths, settings: &Settings) -> LegacyCleanupResult {
    clean_legacy_artifacts_selected(paths, settings, None)
}

/// Удалить только выбранные пользователем артефакты 0.6.x (`selected_ids = None` — удалить все).
pub fn clean_legacy_artifacts_selected(
    paths: &AppPaths,
    settings: &Settings,
    selected_ids: Option<&[String]>,
) -> LegacyCleanupResult {
    let report = scan_legacy_artifacts(paths, settings);
    let mut freed_bytes = 0u64;
    let mut removed_count = 0usize;
    let mut errors = Vec::new();

    for item in report.items {
        if let Some(ids) = selected_ids {
            if !ids.iter().any(|s| s == &item.id) {
                continue;
            }
        }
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

pub fn read_glossary(paths: &AppPaths) -> String {
    fs::read_to_string(paths.glossary_path()).unwrap_or_default()
}

pub fn write_glossary(paths: &AppPaths, text: &str) -> Result<(), String> {
    meet_core::paths::write_atomic(&paths.glossary_path(), text.as_bytes())
        .map_err(|e| e.to_string())
}

/// Найти встроенный бинарь CLI `meet` / `meet.exe` внутри бандла или рядом с исполняемым файлом.
pub fn find_bundled_cli() -> Option<PathBuf> {
    let bin_name = if cfg!(windows) { "meet.exe" } else { "meet" };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // 1. Рядом с исполняемым файлом (Windows NSIS или `target/release/meet`)
            let beside = dir.join(bin_name);
            if beside.is_file() {
                return Some(beside);
            }
            // 2. macOS `.app`: `Contents/MacOS/meet-app` -> `Contents/Resources/meet`
            if let Some(contents) = dir.parent() {
                let res = contents.join("Resources").join(bin_name);
                if res.is_file() {
                    return Some(res);
                }
            }
        }
    }
    None
}

pub fn cli_install_status() -> CliInstallStatus {
    let bundled = find_bundled_cli();
    let in_path_bin = meet_llm::provider::find_binary("meet");
    let installed_path = in_path_bin
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned());
    let in_path = installed_path.is_some();
    let hint = if in_path {
        "Команда meet доступна в терминале и скриптах".into()
    } else if bundled.is_some() {
        "Утилита meet встроена в приложение — можно добавить в PATH одной кнопкой".into()
    } else {
        "В dev-сборке соберите meet-cli или установите релизный пакет".into()
    };
    CliInstallStatus {
        bundled_path: bundled.map(|p| p.to_string_lossy().into_owned()),
        in_path,
        installed_path,
        hint,
    }
}

pub fn install_cli_in_path() -> Result<CliInstallStatus, String> {
    let bundled = find_bundled_cli().ok_or_else(|| {
        "Встроенный бинарь `meet` не найден рядом с приложением".to_string()
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| "Не удалось определить HOME".to_string())?;
        let bin_dir = home.join(".local").join("bin");
        fs::create_dir_all(&bin_dir).map_err(|e| e.to_string())?;
        let link_path = bin_dir.join("meet");
        if link_path.exists() || fs::symlink_metadata(&link_path).is_ok() {
            let _ = fs::remove_file(&link_path);
        }
        symlink(&bundled, &link_path)
            .map_err(|e| format!("Не удалось создать ссылку {}: {e}", link_path.display()))?;

        // Также пробуем `/usr/local/bin/meet`, если каталог доступен без sudo
        let usr_local = PathBuf::from("/usr/local/bin/meet");
        if Path::new("/usr/local/bin").is_dir() {
            let _ = fs::remove_file(&usr_local);
            let _ = symlink(&bundled, &usr_local);
        }

        // Убеждаемся, что `~/.local/bin` есть в `~/.zshrc`
        let zshrc = home.join(".zshrc");
        let existing = fs::read_to_string(&zshrc).unwrap_or_default();
        if !existing.contains(".local/bin") {
            let mut next = existing;
            if !next.is_empty() && !next.ends_with('\n') {
                next.push('\n');
            }
            next.push_str("\n# Meet CLI\nexport PATH=\"$HOME/.local/bin:$PATH\"\n");
            let _ = fs::write(&zshrc, next);
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let dir = bundled
            .parent()
            .ok_or_else(|| "Некорректный путь к meet.exe".to_string())?;
        let dir_str = dir.to_string_lossy().into_owned();
        let query = Command::new("reg")
            .args(["query", r"HKCU\Environment", "/v", "Path"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Не удалось прочитать HKCU\\Environment\\Path: {e}"))?;
        let out = String::from_utf8_lossy(&query.stdout);
        let cur_path = parse_windows_reg_path(&out).unwrap_or_default();
        let already = cur_path
            .split(';')
            .any(|p| p.trim().eq_ignore_ascii_case(dir_str.trim()));
        if !already {
            let next = if cur_path.trim().is_empty() {
                dir_str.clone()
            } else {
                format!("{};{dir_str}", cur_path.trim_end_matches(';'))
            };
            let st = Command::new("reg")
                .args([
                    "add",
                    r"HKCU\Environment",
                    "/v",
                    "Path",
                    "/t",
                    "REG_EXPAND_SZ",
                    "/d",
                    &next,
                    "/f",
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .status()
                .map_err(|e| format!("Не удалось обновить Path: {e}"))?;
            if !st.success() {
                return Err("Не удалось обновить переменную Path в реестре".into());
            }
        }
    }

    Ok(cli_install_status())
}

/// Извлечь значение `Path` из вывода `reg query HKCU\Environment /v Path` без захвата типа `REG_EXPAND_SZ`/`REG_SZ`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn parse_windows_reg_path(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let t = line.trim();
        let lower = t.to_ascii_lowercase();
        if !lower.starts_with("path") {
            return None;
        }
        let rest = t[4..].trim_start();
        for reg_type in ["REG_EXPAND_SZ", "REG_SZ"] {
            if rest.len() >= reg_type.len()
                && rest[..reg_type.len()].eq_ignore_ascii_case(reg_type)
            {
                return Some(rest[reg_type.len()..].trim().to_string());
            }
        }
        None
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupResult {
    pub path: String,
    pub size_bytes: u64,
    pub files_count: usize,
}

fn sanitize_config_for_backup(raw: &str) -> Vec<u8> {
    if let Ok(mut val) = serde_json::from_str::<serde_json::Value>(raw) {
        if let Some(obj) = val.as_object_mut() {
            if let Some(llm) = obj.get_mut("llm").and_then(|v| v.as_object_mut()) {
                llm.remove("openai_api_key");
                llm.remove("api_key");
            }
            if let Some(api) = obj.get_mut("api").and_then(|v| v.as_object_mut()) {
                api.remove("token");
            }
        }
        if let Ok(bytes) = serde_json::to_vec_pretty(&val) {
            return bytes;
        }
    }
    raw.as_bytes().to_vec()
}

fn append_bytes_to_tar<W: std::io::Write>(
    builder: &mut tar::Builder<W>,
    archive_name: &str,
    bytes: &[u8],
) -> Result<(), String> {
    let mut header = tar::Header::new_gnu();
    header.set_size(bytes.len() as u64);
    header.set_mode(0o644);
    header.set_cksum();
    builder
        .append_data(&mut header, archive_name, bytes)
        .map_err(|e| format!("Ошибка записи {archive_name} в архив: {e}"))
}

fn append_dir_recursive_to_tar<W: std::io::Write>(
    builder: &mut tar::Builder<W>,
    root: &Path,
    prefix: &str,
    count: &mut usize,
) -> Result<(), String> {
    let Ok(entries) = fs::read_dir(root) else {
        return Ok(());
    };
    for ent in entries.flatten() {
        let path = ent.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || name.ends_with(".tmp") {
            continue;
        }
        let rel = format!("{prefix}/{name}");
        if path.is_dir() {
            append_dir_recursive_to_tar(builder, &path, &rel, count)?;
        } else if path.is_file() {
            if let Ok(bytes) = fs::read(&path) {
                append_bytes_to_tar(builder, &rel, &bytes)?;
                *count += 1;
            }
        }
    }
    Ok(())
}

/// Создать резервную копию `config.json` (без секретов), словарей и базы голосов в `.tar.bz2`.
pub fn create_backup(
    paths: &AppPaths,
    settings: &Settings,
    target_dir: Option<&Path>,
) -> Result<BackupResult, String> {
    let out_dir = target_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| paths.data_dir.join("backups"));
    fs::create_dir_all(&out_dir).map_err(|e| format!("Не удалось создать папку бэкапов: {e}"))?;

    let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
    let archive_path = out_dir.join(format!("meet-backup-{stamp}.tar.bz2"));

    let file = fs::File::create(&archive_path)
        .map_err(|e| format!("Не удалось создать файл архива: {e}"))?;
    let encoder = bzip2::write::BzEncoder::new(file, bzip2::Compression::default());
    let mut builder = tar::Builder::new(encoder);
    let mut files_count = 0usize;

    // 1. config.json (без секретов)
    if let Ok(raw) = fs::read_to_string(paths.config_path()) {
        let clean = sanitize_config_for_backup(&raw);
        append_bytes_to_tar(&mut builder, "config.json", &clean)?;
        files_count += 1;
    }

    // 2. Словари и пользовательские метаданные
    for fname in [
        "hotwords.txt",
        "glossary.txt",
        "replacements.json",
        "categories.json",
        "groups.json",
    ] {
        let p = paths.data_dir.join(fname);
        if p.is_file() {
            if let Ok(bytes) = fs::read(&p) {
                append_bytes_to_tar(&mut builder, fname, &bytes)?;
                files_count += 1;
            }
        }
    }
    let rec_groups = settings.recordings_dir(paths).join(".meet-groups.json");
    if rec_groups.is_file() {
        if let Ok(bytes) = fs::read(&rec_groups) {
            append_bytes_to_tar(&mut builder, "recordings-groups.json", &bytes)?;
            files_count += 1;
        }
    }

    // 3. База голосов (включая `_owner/owner.json` и аватары `.png`)
    let voices_dir = settings.voices_dir(paths);
    if voices_dir.is_dir() {
        append_dir_recursive_to_tar(&mut builder, &voices_dir, "voices", &mut files_count)?;
    }

    let encoder = builder
        .into_inner()
        .map_err(|e| format!("Ошибка завершения tar: {e}"))?;
    encoder
        .finish()
        .map_err(|e| format!("Ошибка сжатия архива: {e}"))?;

    let size_bytes = fs::metadata(&archive_path).map(|m| m.len()).unwrap_or(0);
    Ok(BackupResult {
        path: archive_path.to_string_lossy().into_owned(),
        size_bytes,
        files_count,
    })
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
    opus_bitrate_kbps: u32,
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
    let bitrate = opus_bitrate_kbps.clamp(16, 256);
    let mut opus_writer = meet_audio::encoder::OpusTrackWriter::create(&opus_path, bitrate)
        .map_err(|e| e.to_string())?;
    let mut resampler =
        meet_audio::encoder::StreamResampler::new(16_000, meet_audio::encoder::OPUS_SAMPLE_RATE);
    let mut pcm48_buf = Vec::new();
    let mut any_audio = false;

    let mut merged_segments: Vec<meet_core::Segment> = Vec::new();
    let mut merged_word_items: Vec<serde_json::Value> = Vec::new();
    let mut any_words = false;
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

        // 2. Смещаем сегменты транскрипта и синхронно 1:1 собираем words.json
        if let Some(ref tr) = det.transcript {
            let words_groups = det.words.as_deref().unwrap_or(&[]);
            for (seg_idx, seg) in tr.segments.iter().enumerate() {
                if seg.end > part_dur_s {
                    part_dur_s = seg.end;
                }
                let mut shifted = seg.clone();
                shifted.start += offset_s;
                shifted.end += offset_s;

                let wg = words_groups.get(seg_idx).map(Vec::as_slice).unwrap_or(&[]);
                if !wg.is_empty() {
                    any_words = true;
                }
                let s0 = wg.first().map(|w| w.start + offset_s).unwrap_or(shifted.start);
                let e0 = wg.last().map(|w| w.end + offset_s).unwrap_or(shifted.end);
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

                merged_segments.push(shifted);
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

    if any_words && !merged_word_items.is_empty() {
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
    fn creates_sanitized_backup_archive_with_config_and_voices() {
        let data_dir =
            std::env::temp_dir().join(format!("meet-backup-test-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(data_dir.join("voices/_owner")).unwrap();
        fs::write(
            data_dir.join("config.json"),
            r#"{"version":3,"llm":{"provider":"agy","openai_api_key":"secret-123"}}"#,
        )
        .unwrap();
        fs::write(data_dir.join("glossary.txt"), "SM — Smart Monitor\n").unwrap();
        fs::write(data_dir.join("voices/alice.json"), r#"{"name":"Alice"}"#).unwrap();
        fs::write(data_dir.join("voices/_owner/owner.json"), r#"{"embedding":[0.1]}"#).unwrap();

        let paths = AppPaths {
            data_dir: data_dir.clone(),
        };
        let settings = Settings::default();
        let res = create_backup(&paths, &settings, None).unwrap();
        assert!(Path::new(&res.path).is_file());
        assert!(res.size_bytes > 0);
        assert_eq!(res.files_count, 4);

        // Проверяем содержимое архива и отсутствие секретов
        let file = fs::File::open(&res.path).unwrap();
        let mut archive = tar::Archive::new(bzip2::read::BzDecoder::new(file));
        let mut names = Vec::new();
        let mut cfg_content = String::new();
        for ent in archive.entries().unwrap().flatten() {
            let p = ent.path().unwrap().to_string_lossy().into_owned();
            if p == "config.json" {
                use std::io::Read;
                let mut e = ent;
                e.read_to_string(&mut cfg_content).unwrap();
            }
            names.push(p);
        }
        assert!(names.contains(&"config.json".to_string()));
        assert!(names.contains(&"glossary.txt".to_string()));
        assert!(names.contains(&"voices/alice.json".to_string()));
        assert!(names.contains(&"voices/_owner/owner.json".to_string()));
        assert!(!cfg_content.contains("secret-123"));

        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn parse_sha256_sums_and_compute_file_sha256_work() {
        let dir = std::env::temp_dir().join(format!("meet-sha-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Meet_1.0.0_aarch64.dmg");
        fs::write(&file, b"meet-release-payload").unwrap();

        let digest = compute_file_sha256(&file).unwrap();
        assert_eq!(digest.len(), 64);

        let sums = format!(
            "{}  *Meet_1.0.0_aarch64.dmg\n0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  Meet_1.0.0-setup.exe\n",
            digest.to_uppercase()
        );
        assert_eq!(
            parse_sha256_sums(&sums, "Meet_1.0.0_aarch64.dmg").as_deref(),
            Some(digest.as_str())
        );
        assert!(parse_sha256_sums(&sums, "other.dmg").is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_windows_reg_path_strips_reg_type_prefix() {
        let sample = "\r\nHKEY_CURRENT_USER\\Environment\r\n    Path    REG_EXPAND_SZ    C:\\Users\\user\\bin;C:\\Program Files\\Meet\r\n\r\n";
        assert_eq!(
            parse_windows_reg_path(sample).as_deref(),
            Some(r"C:\Users\user\bin;C:\Program Files\Meet")
        );
        let sample_sz = "    Path    REG_SZ    C:\\Tools\n";
        assert_eq!(parse_windows_reg_path(sample_sz).as_deref(), Some(r"C:\Tools"));
        let empty = "    Path    REG_EXPAND_SZ    \n";
        assert_eq!(parse_windows_reg_path(empty).as_deref(), Some(""));
    }

    #[test]
    fn allowed_update_url_accepts_current_and_legacy_repo_only() {
        assert!(is_allowed_update_url(
            "https://github.com/o-gunja-labs/meet-transcriber/releases/download/v1.0.1/Meet_1.0.1_aarch64.dmg"
        ));
        assert!(is_allowed_update_url(
            "https://github.com/rnv812/meet-transcriber/releases/download/v1.0.0/Meet_1.0.0_aarch64.dmg"
        ));
        assert!(!is_allowed_update_url(
            "https://github.com/evil/meet-transcriber/releases/download/v1.0.1/Meet.dmg"
        ));
        assert!(!is_allowed_update_url(
            "https://example.com/o-gunja-labs/meet-transcriber/releases/download/v1.0.1/Meet.dmg"
        ));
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
            "get_hud_mode",
            "get_hud_screen_info",
            "set_hud_protected",
            "hide_protected_toast",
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
