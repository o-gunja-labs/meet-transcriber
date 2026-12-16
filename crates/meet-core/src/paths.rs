//! Пути данных приложения (совместимы с Meet 0.6.x на macOS и Windows)
//! и атомарная запись файлов.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Корневые пути Meet на текущей машине.
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub data_dir: PathBuf,
}

impl AppPaths {
    /// Определить папку данных: `MEET_DATA_DIR`, иначе системная папка
    /// (`~/Library/Application Support/meet` на macOS, `%LOCALAPPDATA%\meet` на Windows).
    pub fn discover() -> Self {
        if let Ok(raw) = std::env::var("MEET_DATA_DIR") {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return Self {
                    data_dir: PathBuf::from(trimmed),
                };
            }
        }
        let base = dirs::data_local_dir()
            .or_else(dirs::data_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            data_dir: base.join("meet"),
        }
    }

    pub fn from_data_dir(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
        }
    }

    pub fn config_path(&self) -> PathBuf {
        self.data_dir.join("config.json")
    }

    pub fn index_db_path(&self) -> PathBuf {
        self.data_dir.join("index-v1.db")
    }

    pub fn default_recordings_dir(&self) -> PathBuf {
        self.data_dir.join("recordings")
    }

    pub fn default_voices_dir(&self) -> PathBuf {
        self.data_dir.join("voices")
    }

    pub fn default_models_dir(&self) -> PathBuf {
        self.data_dir.join("models")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }

    pub fn hotwords_path(&self) -> PathBuf {
        self.data_dir.join("hotwords.txt")
    }

    pub fn glossary_path(&self) -> PathBuf {
        self.data_dir.join("glossary.txt")
    }

    pub fn api_token_path(&self) -> PathBuf {
        self.data_dir.join("api.token")
    }

    pub fn daemon_json_path(&self) -> PathBuf {
        self.data_dir.join("daemon.json")
    }

    pub fn ensure_base_dirs(&self) -> io::Result<()> {
        fs::create_dir_all(&self.data_dir)?;
        fs::create_dir_all(self.logs_dir())?;
        Ok(())
    }
}

/// Атомарная запись файла: сначала во временный файл рядом, затем `rename`.
/// Защищает `config.json`, `meta.json` и `voices/*.json` от обрыва записи и гонок Syncthing.
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp = path.with_file_name(format!(".{name}.{}.tmp", Uuid::new_v4().simple()));
    let res = (|| -> io::Result<()> {
        fs::write(&tmp, data)?;
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// Развернуть ведущий `~` в домашнюю папку.
pub fn expand_tilde(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    } else if trimmed == "~" {
        if let Some(home) = dirs::home_dir() {
            return home;
        }
    }
    PathBuf::from(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn atomic_write_replaces_file_cleanly() {
        let dir = tempdir().unwrap();
        let target = dir.path().join("nested").join("config.json");
        write_atomic(&target, b"{\"v\":1}").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "{\"v\":1}");
        write_atomic(&target, b"{\"v\":2}").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "{\"v\":2}");
        // Временных файлов не осталось
        let leftovers: Vec<_> = fs::read_dir(target.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }
}
