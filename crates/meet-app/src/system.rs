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
    pub url: Option<String>,
    pub notes: Option<String>,
    pub error: Option<String>,
}

/// Установить или удалить автозапуск Meet при входе в ОС.
pub fn apply_autostart(enabled: bool) -> Result<bool, String> {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var("HOME").map_err(|e| e.to_string())?;
        let agents_dir = PathBuf::from(home).join("Library").join("LaunchAgents");
        let plist = agents_dir.join("com.meet.desktop.plist");
        if !enabled {
            if plist.is_file() {
                let _ = fs::remove_file(&plist);
            }
            return Ok(false);
        }
        fs::create_dir_all(&agents_dir).map_err(|e| e.to_string())?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>com.meet.desktop</string>
  <key>ProgramArguments</key>
  <array>
    <string>{}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
</dict>
</plist>
"#,
            exe.display()
        );
        write_atomic(&plist, xml.as_bytes()).map_err(|e| e.to_string())?;
        Ok(true)
    }

    #[cfg(target_os = "windows")]
    {
        use std::process::Command;
        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        if !enabled {
            let _ = Command::new("reg")
                .args(["delete", key, "/v", "Meet", "/f"])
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
                &format!("\"{}\"", exe.display()),
                "/f",
            ])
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
    #[cfg(not(target_os = "macos"))]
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
    fs::read_to_string(replacements_path(paths))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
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
    let needle = find.to_lowercase();
    if needle.is_empty() {
        return text.to_string();
    }
    let mut result = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let needle_chars: Vec<char> = needle.chars().collect();
    let nlen = needle_chars.len();
    let mut i = 0usize;
    while i < chars.len() {
        if i + nlen <= chars.len() {
            let slice_matches = chars[i..i + nlen]
                .iter()
                .zip(&needle_chars)
                .all(|(c, nc)| c.to_lowercase().next() == Some(*nc));
            if slice_matches {
                result.push_str(replace);
                i += nlen;
                continue;
            }
        }
        result.push(chars[i]);
        i += 1;
    }
    result
}

/// Профиль «Мой голос» (`owner_voice.json` + синхронизация с `voices/<owner_name>.json`).
pub fn owner_voice_path(paths: &AppPaths) -> PathBuf {
    paths.data_dir.join("owner_voice.json")
}

pub fn get_owner_voice(paths: &AppPaths, settings: &Settings) -> OwnerVoiceStatus {
    let owner_name = settings.asr.owner_name.clone();
    let path = owner_voice_path(paths);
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

    let path = owner_voice_path(paths);
    let mut vf: VoiceFile = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    vf.samples.push(VoiceSample {
        embedding: emb,
        source: Some("owner-mic".into()),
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
    let path = owner_voice_path(paths);
    if path.is_file() {
        fs::remove_file(&path).map_err(|e| e.to_string())?;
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
        version: env!("CARGO_PKG_VERSION").to_string(),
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
    let current = env!("CARGO_PKG_VERSION").to_string();
    let url = "https://api.github.com/repos/rnv812/meet-transcriber/releases/latest";
    let res = ureq::get(url)
        .header("User-Agent", "Meet/1.0")
        .header("Accept", "application/vnd.github+json")
        .call();

    match res {
        Ok(mut resp) => match resp.body_mut().read_to_string() {
            Ok(body) => match serde_json::from_str::<serde_json::Value>(&body) {
                Ok(v) => {
                    let tag = v
                        .get("tag_name")
                        .and_then(|s| s.as_str())
                        .map(|s| s.trim_start_matches('v').to_string());
                    let html_url = v
                        .get("html_url")
                        .and_then(|s| s.as_str())
                        .map(String::from);
                    let notes = v.get("body").and_then(|s| s.as_str()).map(String::from);
                    let has_update = tag.as_deref().is_some_and(|l| is_newer_version(l, &current));
                    UpdateInfo {
                        current,
                        latest: tag,
                        has_update,
                        url: html_url,
                        notes,
                        error: None,
                    }
                }
                Err(e) => UpdateInfo {
                    current,
                    latest: None,
                    has_update: false,
                    url: None,
                    notes: None,
                    error: Some(e.to_string()),
                },
            },
            Err(e) => UpdateInfo {
                current,
                latest: None,
                has_update: false,
                url: None,
                notes: None,
                error: Some(e.to_string()),
            },
        },
        Err(e) => UpdateInfo {
            current,
            latest: None,
            has_update: false,
            url: None,
            notes: None,
            error: Some(format!("Не удалось проверить обновления: {e}")),
        },
    }
}

fn is_newer_version(candidate: &str, current: &str) -> bool {
    let parse = |s: &str| -> Vec<u32> {
        s.split(['.', '-'])
            .filter_map(|p| p.parse::<u32>().ok())
            .collect()
    };
    parse(candidate) > parse(current)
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
