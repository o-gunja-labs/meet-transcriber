//! Обёртка над нативным помощником `meet-audiotap` (macOS 13+ ScreenCaptureKit / 14.4+ CoreAudio Process Tap).
//! На Windows/Linux возвращает аккуратные заглушки без условной компиляции у вызывающего кода.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MacAudioProcess {
    pub pid: u32,
    pub name: String,
    #[serde(default, alias = "input")]
    pub running_input: bool,
    #[serde(default, alias = "output")]
    pub running_output: bool,
    #[serde(default)]
    pub input_devices: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MacMicUsersSnapshot {
    #[serde(default)]
    pub supported: bool,
    #[serde(default)]
    pub processes: Vec<MacAudioProcess>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessTapCheck {
    pub ok: bool,
    pub frames: u64,
    pub peak: f32,
    pub message: String,
}

/// Найти бинарник `meet-audiotap`: рядом с текущим исполняемым файлом, в `Resources/` бандла или собранный `build.rs`.
pub fn find_audiotap_bin() -> Option<PathBuf> {
    if let Ok(env_path) = std::env::var("MEET_AUDIOTAP_BIN") {
        let p = PathBuf::from(env_path);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("meet-audiotap");
            if sibling.is_file() {
                return Some(sibling);
            }
            // macOS .app/Contents/MacOS/Meet -> ../Resources/meet-audiotap
            if let Some(contents) = dir.parent() {
                let res = contents.join("Resources").join("meet-audiotap");
                if res.is_file() {
                    return Some(res);
                }
            }
        }
    }
    if let Some(built) = option_env!("MEET_AUDIOTAP_BUILT_PATH") {
        let p = PathBuf::from(built);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

#[cfg(any(target_os = "macos", test))]
const HANDSHAKE_MAX_BYTES: usize = 4096;

/// Прочитать строку JSON-рукопожатия побайтно до `\n`, не буферизуя лишние PCM-байты после перевода строки.
#[cfg(any(target_os = "macos", test))]
fn read_handshake_line<R: std::io::Read>(reader: &mut R, max_bytes: usize) -> Result<String, String> {
    let mut buf = Vec::with_capacity(128);
    let mut byte = [0u8; 1];
    loop {
        match reader.read(&mut byte) {
            Ok(0) => break,
            Ok(_) => {
                if byte[0] == b'\n' {
                    break;
                }
                if buf.len() >= max_bytes {
                    return Err(format!(
                        "Рукопожатие meet-audiotap превысило лимит {max_bytes} байт"
                    ));
                }
                buf.push(byte[0]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Ошибка рукопожатия meet-audiotap: {e}")),
        }
    }
    String::from_utf8(buf)
        .map_err(|e| format!("Некорректный UTF-8 в рукопожатии meet-audiotap: {e}"))
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use std::process::{Child, Command, Stdio};

    pub fn mic_status() -> String {
        let Some(bin) = find_audiotap_bin() else {
            return "unknown".into();
        };
        let Ok(out) = Command::new(bin).arg("--mic-status").output() else {
            return "unknown".into();
        };
        serde_json::from_slice::<serde_json::Value>(&out.stdout)
            .ok()
            .and_then(|v| v.get("microphone").and_then(|s| s.as_str()).map(String::from))
            .unwrap_or_else(|| "unknown".into())
    }

    pub fn request_mic() -> String {
        let Some(bin) = find_audiotap_bin() else {
            return "unknown".into();
        };
        let Ok(out) = Command::new(bin).arg("--request-mic").output() else {
            return "unknown".into();
        };
        serde_json::from_slice::<serde_json::Value>(&out.stdout)
            .ok()
            .and_then(|v| v.get("microphone").and_then(|s| s.as_str()).map(String::from))
            .unwrap_or_else(|| "unknown".into())
    }

    pub fn screen_preflight() -> bool {
        let Some(bin) = find_audiotap_bin() else {
            return false;
        };
        Command::new(bin)
            .arg("--preflight")
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    pub fn request_screen() -> bool {
        let Some(bin) = find_audiotap_bin() else {
            return false;
        };
        let Ok(out) = Command::new(bin).arg("--request-screen").output() else {
            return false;
        };
        serde_json::from_slice::<serde_json::Value>(&out.stdout)
            .ok()
            .and_then(|v| v.get("screen").and_then(|s| s.as_str()).map(|s| s == "granted"))
            .unwrap_or(false)
    }

    /// Запустить потоковый захват системного звука `meet-audiotap --stream`.
    /// Возвращает дочерний процесс (у которого `stdout` уже после JSON-рукопожатия отдаёт сырой `s16le` 48 кГц моно).
    pub fn spawn_stream(source: &str, exclude_pid: u32) -> Result<(Child, u32), String> {
        let bin = find_audiotap_bin()
            .ok_or_else(|| "Помощник meet-audiotap не найден".to_string())?;
        let src_arg = if source == "screencapturekit" || source == "screen" {
            "screencapturekit"
        } else {
            "process_tap"
        };
        let mut child = Command::new(bin)
            .args([
                "--stream",
                "--rate",
                "48000",
                "--channels",
                "1",
                "--source",
                src_arg,
                "--exclude-pid",
                &exclude_pid.to_string(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Не удалось запустить meet-audiotap: {e}"))?;

        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Нет stdout у meet-audiotap".to_string())?;
        let line = read_handshake_line(&mut stdout, HANDSHAKE_MAX_BYTES)?;
        if line.trim().is_empty() {
            let status = child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
            return Err(match status {
                77 => "Нет разрешения на запись системного звука или экрана".into(),
                69 => "Текущая версия macOS не поддерживает выбранный режим захвата".into(),
                _ => format!("meet-audiotap завершился с кодом {status}"),
            });
        }
        let handshake: serde_json::Value = serde_json::from_str(line.trim())
            .map_err(|e| format!("Некорректное рукопожатие meet-audiotap: {e}"))?;
        let rate = handshake
            .get("rate")
            .and_then(|v| v.as_u64())
            .unwrap_or(48_000) as u32;

        // Строка рукопожатия прочитана строго побайтно до '\n', поэтому следующий байт stdout —
        // гарантированно нулевой байт первого s16le-сэмпла без потери выравнивания.
        child.stdout = Some(stdout);
        Ok((child, rate))
    }

    pub fn spawn_watch_mic_users() -> Result<Child, String> {
        let bin = find_audiotap_bin()
            .ok_or_else(|| "Помощник meet-audiotap не найден".to_string())?;
        Command::new(bin)
            .arg("--watch-mic-users")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Не удалось запустить meet-audiotap --watch-mic-users: {e}"))
    }

    pub fn check_process_tap(seconds: u32) -> ProcessTapCheck {
        let Some(bin) = find_audiotap_bin() else {
            return ProcessTapCheck {
                ok: false,
                frames: 0,
                peak: 0.0,
                message: "Помощник meet-audiotap не найден".into(),
            };
        };
        let secs = seconds.clamp(1, 6);
        let Ok(out) = Command::new(bin)
            .args([
                "--check-tap",
                "--seconds",
                &secs.to_string(),
                "--exclude-pid",
                &std::process::id().to_string(),
            ])
            .output()
        else {
            return ProcessTapCheck {
                ok: false,
                frames: 0,
                peak: 0.0,
                message: "Не удалось запустить проверку Process Tap".into(),
            };
        };
        if out.status.code() == Some(77) {
            return ProcessTapCheck {
                ok: false,
                frames: 0,
                peak: 0.0,
                message: "Нет разрешения «Запись системного звука» в Системных настройках macOS"
                    .into(),
            };
        }
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&out.stdout) {
            let frames = v.get("frames").and_then(|x| x.as_u64()).unwrap_or(0);
            let peak_i16 = v.get("peak").and_then(|x| x.as_f64()).unwrap_or(0.0);
            let peak = (peak_i16 / 32768.0).clamp(0.0, 1.0) as f32;
            let ok = frames > 0 && peak > 0.001;
            let message = if ok {
                format!("Захват работает (пик {:.0}%)", peak * 100.0)
            } else if frames > 0 {
                "Поток открылся, но системного звука не было — включите аудио и проверьте снова"
                    .into()
            } else {
                "Буферы не поступили — проверьте разрешение системного звука".into()
            };
            return ProcessTapCheck {
                ok,
                frames,
                peak,
                message,
            };
        }
        ProcessTapCheck {
            ok: false,
            frames: 0,
            peak: 0.0,
            message: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::ProcessTapCheck;
    use std::process::Child;

    pub fn mic_status() -> String {
        "granted".into()
    }
    pub fn request_mic() -> String {
        "granted".into()
    }
    pub fn screen_preflight() -> bool {
        true
    }
    pub fn request_screen() -> bool {
        true
    }
    pub fn spawn_stream(_source: &str, _exclude_pid: u32) -> Result<(Child, u32), String> {
        Err("meet-audiotap доступен только на macOS".into())
    }
    pub fn spawn_watch_mic_users() -> Result<Child, String> {
        Err("meet-audiotap доступен только на macOS".into())
    }
    pub fn check_process_tap(_seconds: u32) -> ProcessTapCheck {
        ProcessTapCheck {
            ok: true,
            frames: 1,
            peak: 0.5,
            message: "На Windows используется нативный WASAPI Loopback".into(),
        }
    }
}

pub use imp::{
    check_process_tap, mic_status, request_mic, request_screen, screen_preflight, spawn_stream,
    spawn_watch_mic_users,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Read};

    #[test]
    fn read_handshake_preserves_subsequent_pcm_bytes_exactly() {
        let mut payload = b"{\"rate\":48000,\"channels\":1}\n".to_vec();
        // Сырые s16le-сэмплы, включая байт 0x0A ('\n') внутри PCM
        let pcm_samples: [i16; 4] = [0x0A01, -12345, 32767, -32768];
        let mut expected_pcm = Vec::new();
        for s in pcm_samples {
            expected_pcm.extend_from_slice(&s.to_le_bytes());
        }
        payload.extend_from_slice(&expected_pcm);

        let mut cursor = Cursor::new(payload);
        let line = read_handshake_line(&mut cursor, HANDSHAKE_MAX_BYTES).unwrap();
        let v: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(v["rate"], 48_000);

        let mut rest = Vec::new();
        cursor.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, expected_pcm);
    }

    #[test]
    fn read_handshake_rejects_oversized_line() {
        let payload = vec![b'a'; 64];
        let mut cursor = Cursor::new(payload);
        let err = read_handshake_line(&mut cursor, 32).unwrap_err();
        assert!(err.contains("превысило лимит"));
    }

    #[test]
    fn mac_mic_users_snapshot_parses_audiotap_input_output_aliases() {
        let raw = r#"{"meet_audiotap":1,"supported":true,"processes":[{"pid":42,"name":"Dion","bundle":"ru.dion","input":true,"output":true,"input_devices":[]}]}"#;
        let snap: MacMicUsersSnapshot = serde_json::from_str(raw).unwrap();
        assert!(snap.supported);
        assert_eq!(snap.processes.len(), 1);
        assert_eq!(snap.processes[0].name, "Dion");
        assert!(snap.processes[0].running_input);
        assert!(snap.processes[0].running_output);
    }
}
