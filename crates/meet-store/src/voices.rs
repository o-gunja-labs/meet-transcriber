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

const AVATAR_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp"];

/// Найти файл аватара голоса (`<name>.png` / `.jpg` / `.jpeg` / `.webp`) с учётом NFD/NFC.
pub fn find_voice_avatar(dir: &Path, name: &str) -> Option<std::path::PathBuf> {
    let valid = validate_voice_name(name).ok()?;
    for ext in AVATAR_EXTS {
        let p = find_voice_file(dir, &valid, ext);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Установить фото-аватар для голоса (копирует изображение в `voices/<name>.<ext>`, удаляя старые форматы).
pub fn set_voice_avatar(dir: &Path, name: &str, src_path: &Path) -> io::Result<()> {
    let valid = validate_voice_name(name)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    if !src_path.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Файл изображения не найден",
        ));
    }
    let ext = src_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .filter(|e| AVATAR_EXTS.contains(&e.as_str()))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Поддерживаются только изображения PNG, JPG и WebP",
            )
        })?;
    let meta = fs::metadata(src_path)?;
    if meta.len() == 0 || meta.len() > 15 * 1024 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Размер изображения должен быть до 15 МБ",
        ));
    }
    fs::create_dir_all(dir)?;
    for old_ext in AVATAR_EXTS {
        let p = find_voice_file(dir, &valid, old_ext);
        if p.is_file() {
            let _ = fs::remove_file(p);
        }
    }
    let dst = dir.join(format!("{valid}.{ext}"));
    fs::copy(src_path, dst)?;
    Ok(())
}

/// Удалить аватар голоса (все поддерживаемые расширения).
pub fn delete_voice_avatar(dir: &Path, name: &str) -> io::Result<()> {
    let valid = validate_voice_name(name)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    for ext in AVATAR_EXTS {
        let p = find_voice_file(dir, &valid, ext);
        if p.is_file() {
            let _ = fs::remove_file(p);
        }
    }
    Ok(())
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
        let has_avatar = find_voice_avatar(dir, &name).is_some();
        out.push(VoiceProfile {
            name,
            role: vf.role,
            sample_count: vf.samples.len(),
            embedding_dim,
            last_date,
            has_avatar,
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
    let case_only = old_v.to_lowercase() == new_v.to_lowercase();
    if dst.exists() && !case_only {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "Человек с таким именем уже есть в базе голосов",
        ));
    }
    let target_json = dir.join(format!("{new_v}.json"));
    if case_only {
        let tmp = dir.join(format!(".tmp-rename-{}.json", uuid::Uuid::new_v4().simple()));
        fs::rename(&src, &tmp)?;
        fs::rename(&tmp, &target_json)?;
    } else {
        fs::rename(&src, &target_json)?;
    }
    // Переносим и аватар <name>.<ext> (совместимость с 0.6.x .png + новые форматы)
    if let Some(old_avatar) = find_voice_avatar(dir, &old_v) {
        let ext = old_avatar
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("png");
        let target_avatar = dir.join(format!("{new_v}.{ext}"));
        if case_only {
            let tmp_av = dir.join(format!(".tmp-av-{}.{ext}", uuid::Uuid::new_v4().simple()));
            if fs::rename(&old_avatar, &tmp_av).is_ok() {
                let _ = fs::rename(&tmp_av, &target_avatar);
            }
        } else {
            let _ = fs::rename(&old_avatar, &target_avatar);
        }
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
    let _ = delete_voice_avatar(dir, &valid);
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
    if let Some(src_avatar) = find_voice_avatar(dir, &from_v) {
        if find_voice_avatar(dir, &to_v).is_none() {
            let ext = src_avatar
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("png");
            let _ = fs::rename(&src_avatar, dir.join(format!("{to_v}.{ext}")));
        } else {
            let _ = fs::remove_file(&src_avatar);
        }
    }
    Ok(())
}
