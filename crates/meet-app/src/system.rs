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
    let p = paths.data_dir.join("categories.json");
    let Ok(raw) = fs::read_to_string(&p) else {
        return default_categories();
    };
    if let Ok(list) = serde_json::from_str::<Vec<CategoryDef>>(&raw) {
        if !list.is_empty() {
            return list;
        }
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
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
                return parsed;
            }
        }
    }
    default_categories()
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

pub fn list_groups(paths: &AppPaths) -> Vec<GroupDef> {
    let p = paths.data_dir.join("groups.json");
    let Ok(raw) = fs::read_to_string(&p) else {
        return Vec::new();
    };
    if let Ok(list) = serde_json::from_str::<Vec<GroupDef>>(&raw) {
        return list;
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
        if let Some(arr) = v.get("groups").and_then(|x| x.as_array()) {
            return arr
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
        }
    }
    Vec::new()
}

pub fn save_groups(paths: &AppPaths, groups: &[GroupDef]) -> Result<(), String> {
    let clean: Vec<GroupDef> = groups
        .iter()
        .filter(|g| !g.id.trim().is_empty() && !g.name.trim().is_empty())
        .map(|g| GroupDef {
            id: g.id.trim().to_string(),
            name: g.name.trim().to_string(),
            color: g.color.clone(),
        })
        .collect();
    let bytes = serde_json::to_vec_pretty(&clean).map_err(|e| e.to_string())?;
    write_atomic(&paths.data_dir.join("groups.json"), &bytes).map_err(|e| e.to_string())
}

// ── Объединение нескольких записей в одну (аудио + транскрипт + слова) ───────

pub fn merge_recordings(
    store: &meet_store::Store,
    ids: &[String],
    title: Option<String>,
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
    fs::create_dir_all(rec_root).map_err(|e| e.to_string())?;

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

    store.reindex_id(&new_id).map_err(|e| e.to_string())
}
