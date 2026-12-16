//! Нативный аудиозахват (48 кГц / 64 кбит/с Opus), кольцевой PCM-буфер, устройства, разрешения
//! и детектор звонков для Meet 1.0.

pub mod audiotap;
pub mod devices;
pub mod encoder;
pub mod keepawake;
pub mod ring;
pub mod session;
pub mod watcher;

pub use audiotap::{check_process_tap, ProcessTapCheck};
pub use devices::{
    capture_mic_sample_16k, check_permissions, list_devices, request_permission, AudioDeviceInfo,
    AudioDevices, AudioPermissions,
};
pub use encoder::{OpusTrackWriter, StreamResampler, OPUS_FRAME_SAMPLES, OPUS_SAMPLE_RATE};
pub use ring::{LevelMeter, PcmRing, PcmTap, LIVE_SAMPLE_RATE};
pub use session::{
    FinishedRecording, RecordingConfig, RecordingSession, RecordingSnapshot, SessionError,
};
pub use watcher::{
    CallSignal, CallWatcher, CallWatcherRunner, WatcherAction, WatcherConfig, WatcherSnapshot,
};
