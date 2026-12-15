//! Перечисление аудиоустройств (`cpal`: CoreAudio / WASAPI) и проверка системных разрешений.

use crate::audiotap;
use cpal::traits::{DeviceTrait, HostTrait};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub name: String,
    pub is_default: bool,
    pub is_bluetooth: bool,
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDevices {
    pub inputs: Vec<AudioDeviceInfo>,
    pub outputs: Vec<AudioDeviceInfo>,
    pub platform: String,
    pub audiotap_available: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioPermissions {
    /// "granted" | "denied" | "notDetermined" | "restricted" | "unknown"
    pub microphone: String,
    pub screen_recording: bool,
    pub process_tap_supported: bool,
    pub audiotap_available: bool,
}

/// Эвристика распознавания Bluetooth-гарнитуры по имени устройства (чтобы не переводить AirPods в HFP 8 кГц).
pub fn looks_like_bluetooth(name: &str) -> bool {
    let lower = name.to_lowercase();
    [
        "airpods",
        "bluetooth",
        "buds",
        "hands-free",
        "headset",
        "wh-1000",
        "wf-1000",
        "bose",
        "jabra",
        "beats",
        "freebuds",
        "marshall",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

/// Получить список доступных микрофонов и устройств вывода текущей ОС.
pub fn list_devices() -> AudioDevices {
    let host = cpal::default_host();
    let default_in = host
        .default_input_device()
        .and_then(|d| d.name().ok())
        .unwrap_or_default();
    let default_out = host
        .default_output_device()
        .and_then(|d| d.name().ok())
        .unwrap_or_default();

    let mut inputs = Vec::new();
    if let Ok(devs) = host.input_devices() {
        for dev in devs {
            let Ok(name) = dev.name() else {
                continue;
            };
            let cfg = dev.default_input_config().ok();
            inputs.push(AudioDeviceInfo {
                is_default: !default_in.is_empty() && name == default_in,
                is_bluetooth: looks_like_bluetooth(&name),
                sample_rate: cfg.as_ref().map(|c| c.sample_rate().0),
                channels: cfg.as_ref().map(|c| c.channels()),
                name,
            });
        }
    }

    let mut outputs = Vec::new();
    if let Ok(devs) = host.output_devices() {
        for dev in devs {
            let Ok(name) = dev.name() else {
                continue;
            };
            let cfg = dev.default_output_config().ok();
            outputs.push(AudioDeviceInfo {
                is_default: !default_out.is_empty() && name == default_out,
                is_bluetooth: looks_like_bluetooth(&name),
                sample_rate: cfg.as_ref().map(|c| c.sample_rate().0),
                channels: cfg.as_ref().map(|c| c.channels()),
                name,
            });
        }
    }

    AudioDevices {
        inputs,
        outputs,
        platform: std::env::consts::OS.to_string(),
        audiotap_available: audiotap::find_audiotap_bin().is_some(),
    }
}

/// Подобрать микрофон по имени из настроек, при необходимости избегая Bluetooth-гарнитуры.
pub fn resolve_input_device(preferred: Option<&str>, skip_bluetooth: bool) -> Option<cpal::Device> {
    let host = cpal::default_host();
    if let Some(pref) = preferred.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(devs) = host.input_devices() {
            for d in devs {
                if d.name().ok().as_deref() == Some(pref) {
                    return Some(d);
                }
            }
        }
    }
    let default_dev = host.default_input_device();
    if skip_bluetooth {
        if let Some(ref d) = default_dev {
            if let Ok(name) = d.name() {
                if looks_like_bluetooth(&name) {
                    if let Ok(devs) = host.input_devices() {
                        for cand in devs {
                            if let Ok(cname) = cand.name() {
                                if !looks_like_bluetooth(&cname) {
                                    return Some(cand);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    default_dev
}

pub fn check_permissions() -> AudioPermissions {
    AudioPermissions {
        microphone: audiotap::mic_status(),
        screen_recording: audiotap::screen_preflight(),
        process_tap_supported: cfg!(target_os = "macos"),
        audiotap_available: audiotap::find_audiotap_bin().is_some(),
    }
}

pub fn request_permission(kind: &str) -> AudioPermissions {
    match kind {
        "microphone" | "mic" => {
            let _ = audiotap::request_mic();
        }
        "screen" | "screen_recording" => {
            let _ = audiotap::request_screen();
        }
        _ => {}
    }
    check_permissions()
}
