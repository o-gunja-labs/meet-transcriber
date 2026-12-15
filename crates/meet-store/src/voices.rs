//! Чтение и безопасное редактирование базы голосов `voices/*.json` (совместима с 0.6.x).

use meet_core::paths::write_atomic;
use meet_core::{VoiceFile, VoiceProfile};
use std::fs;
use std::io;
use std::path::Path;
use unicode_normalization::UnicodeNormalization;

/// Проверить имя человека на безопасность имени файла (NFC, без path traversal, без завершающей точки).
pub fn validate_voice_name(raw: &str) -> Result<String, String> {
    let name: String = raw.trim().nfc().collect();
    let name = name.trim_end_matches('.');
    if name.is_empty() {
        return Err("Имя не может быть пустым".into());
    }
    if name.len() > 120 {
        return Err("Имя слишком длинное".into());
    }
    if name == "." || name == ".." || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
    {
        return Err("Имя содержит недопустимые символы".into());
    }
    Ok(name.to_string())
}

/// Найти фактический файл голоса на диске с учётом NFD/NFC (актуально для macOS + Syncthing).
fn find_voice_file(dir: &Path, nfc_name: &str, ext: &str) -> std::path::PathBuf {
    let direct = dir.join(format!("{nfc_name}.{ext}"));
    if direct.exists() {
        return direct;
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some(ext) {
                if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                    let stem_nfc: String = stem.nfc().collect();
                    if stem_nfc == nfc_name {
                        return p;
                    }
                }
            }
        }
    }
    direct
}

pub fn list_voices(dir: &Path) -> Vec<VoiceProfile> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(name) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| s.nfc().collect::<String>())
        else {
            continue;
        };
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(vf) = serde_json::from_str::<VoiceFile>(&raw) else {
            continue;
        };
        let embedding_dim = vf
            .samples
            .first()
            .map(|s| s.embedding.len())
            .unwrap_or(0);
        let last_date = vf
            .samples
            .iter()
            .filter_map(|s| s.date.as_deref())
            .max()
            .map(String::from);
        out.push(VoiceProfile {
            name,
            role: vf.role,
            sample_count: vf.samples.len(),
            embedding_dim,
            last_date,
        });
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

pub fn set_voice_role(dir: &Path, name: &str, role: Option<String>) -> io::Result<()> {
    let valid = validate_voice_name(name)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let path = find_voice_file(dir, &valid, "json");
    let raw = fs::read_to_string(&path)?;
    let mut vf: VoiceFile = serde_json::from_str(&raw)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    vf.role = role.map(|r| r.trim().to_string()).filter(|r| !r.is_empty());
    let bytes = serde_json::to_vec_pretty(&vf)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_atomic(&path, &bytes)
}

pub fn rename_voice(dir: &Path, old_name: &str, new_name: &str) -> io::Result<()> {
    let old_v = validate_voice_name(old_name)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let new_v = validate_voice_name(new_name)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    if old_v == new_v {
        return Ok(());
    }
    let src = find_voice_file(dir, &old_v, "json");
    let dst = find_voice_file(dir, &new_v, "json");
    if dst.exists() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Человек с таким именем уже есть в базе голосов",
        ));
    }
    fs::rename(&src, dir.join(format!("{new_v}.json")))?;
    // Переносим и аватар <name>.png из 0.6.x, если есть
    let old_png = find_voice_file(dir, &old_v, "png");
    if old_png.is_file() {
        let _ = fs::rename(&old_png, dir.join(format!("{new_v}.png")));
    }
    Ok(())
}

pub fn delete_voice(dir: &Path, name: &str) -> io::Result<()> {
    let valid = validate_voice_name(name)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let path = find_voice_file(dir, &valid, "json");
    if path.exists() {
        fs::remove_file(path)?;
    }
    let png = find_voice_file(dir, &valid, "png");
    if png.is_file() {
        let _ = fs::remove_file(png);
    }
    Ok(())
}

/// Объединить голосовой профиль `from_name` в `to_name`:
/// переносит образцы-эмбеддинги, сохраняет роль и аватар (если у цели их нет) и удаляет исходный файл.
pub fn merge_voices(dir: &Path, from_name: &str, to_name: &str) -> io::Result<()> {
    let from_v = validate_voice_name(from_name)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let to_v = validate_voice_name(to_name)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    if from_v == to_v {
        return Ok(());
    }
    let src_path = find_voice_file(dir, &from_v, "json");
    let dst_path = find_voice_file(dir, &to_v, "json");
    let src_raw = fs::read_to_string(&src_path)?;
    let dst_raw = fs::read_to_string(&dst_path)?;
    let src_vf: VoiceFile = serde_json::from_str(&src_raw)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let mut dst_vf: VoiceFile = serde_json::from_str(&dst_raw)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    dst_vf.samples.extend(src_vf.samples);
    if dst_vf.role.is_none() && src_vf.role.is_some() {
        dst_vf.role = src_vf.role;
    }
    let bytes = serde_json::to_vec_pretty(&dst_vf)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    write_atomic(&dst_path, &bytes)?;
    fs::remove_file(&src_path)?;
    let src_png = find_voice_file(dir, &from_v, "png");
    if src_png.is_file() {
        let dst_png = find_voice_file(dir, &to_v, "png");
        if !dst_png.is_file() {
            let _ = fs::rename(&src_png, dir.join(format!("{to_v}.png")));
        } else {
            let _ = fs::remove_file(&src_png);
        }
    }
    Ok(())
}
