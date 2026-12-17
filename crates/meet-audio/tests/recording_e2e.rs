//! E2E-тесты аудио-подсистемы (`meet-audio`):
//! - Кодирование/декодирование потока 48 кГц в Ogg Opus (`OpusTrackWriter`) и децимация в `PcmRing` (16 кГц);
//! - Автозапись звонков (`CallWatcher`): Дион по render-only (Windows 11 26H2), браузер с 15 с порогом и грейс-периодом.

use meet_audio::{
    encoder::OPUS_SAMPLE_RATE, CallSignal, CallWatcher, OpusTrackWriter, PcmRing, WatcherAction,
    WatcherConfig, LIVE_SAMPLE_RATE,
};
use std::f32::consts::PI;

#[test]
fn audio_pipeline_encodes_opus_and_feeds_16k_pcm_ring() {
    let tmp = tempfile::tempdir().unwrap();
    let opus_path = tmp.path().join("sys.opus");

    // Генерируем 2.0 с синусоиды 440 Гц @ 48 кГц
    let sr = OPUS_SAMPLE_RATE as usize;
    let total = sr * 2;
    let pcm_48k: Vec<f32> = (0..total)
        .map(|i| 0.35 * (2.0 * PI * 440.0 * (i as f32) / (sr as f32)).sin())
        .collect();

    let ring = PcmRing::new(OPUS_SAMPLE_RATE);
    let mut writer = OpusTrackWriter::create(&opus_path, 64).unwrap();
    for chunk in pcm_48k.chunks(960) {
        writer.push_48k_mono(chunk).unwrap();
        ring.push_48k(chunk);
    }
    writer.finish().unwrap();

    // 1. Ogg Opus файл создан, непустой и имеет OggS заголовок
    let bytes = std::fs::read(&opus_path).unwrap();
    assert!(bytes.len() > 1500, "Opus file too small: {}", bytes.len());
    assert_eq!(&bytes[0..4], b"OggS");

    // 2. Кольцевой буфер 16 кГц получил ~32000 сэмплов с ненулевой энергией синуса 440 Гц
    let (live_16k, cursor) = ring.read_since(0);
    assert!(
        (live_16k.len() as isize - (LIVE_SAMPLE_RATE as isize * 2)).abs() < 400,
        "Expected ~32000 16k samples, got {}",
        live_16k.len()
    );
    assert_eq!(cursor as usize, live_16k.len());
    let rms = (live_16k.iter().map(|x| x * x).sum::<f32>() / live_16k.len() as f32).sqrt();
    assert!(rms > 0.15, "440 Hz tone should pass 48->16k FIR decimator, rms={rms}");
}

#[test]
fn call_watcher_e2e_handles_dion_render_only_browser_threshold_and_grace_stop() {
    let cfg = WatcherConfig {
        enabled: true,
        grace_s: 10.0,
        browser_require_site: true,
        ..WatcherConfig::default()
    };
    let mut w = CallWatcher::new(cfg);

    // 1. Браузер с YouTube не должен запускать запись даже при долгом микрофоне
    let yt = CallSignal {
        app: "chrome.exe".into(),
        is_browser: true,
        mic_active: true,
        render_active: true,
        window_title: Some("YouTube — Музыка".into()),
    };
    assert_eq!(w.step(1.0, std::slice::from_ref(&yt)), WatcherAction::None);
    assert_eq!(w.step(20.0, std::slice::from_ref(&yt)), WatcherAction::None);

    // 2. Браузер с Google Meet запускает запись только после 15 с непрерывного микрофона
    let gmeet = CallSignal {
        app: "chrome.exe".into(),
        is_browser: true,
        mic_active: true,
        render_active: true,
        window_title: Some("Google Meet — Архитектура".into()),
    };
    assert_eq!(w.step(25.0, std::slice::from_ref(&gmeet)), WatcherAction::None);
    assert_eq!(w.step(35.0, std::slice::from_ref(&gmeet)), WatcherAction::None);
    assert_eq!(
        w.step(41.0, std::slice::from_ref(&gmeet)),
        WatcherAction::Start {
            app: "chrome.exe".into(),
            title: Some("Google Meet — Архитектура".into()),
        }
    );

    // 3. Во время грейс-периода (8 с < 10 с) запись НЕ останавливается
    assert_eq!(w.step(45.0, &[]), WatcherAction::None);
    assert_eq!(w.step(53.0, &[]), WatcherAction::None);

    // 4. После истечения грейс-периода (>= 10 с) приходит Stop
    match w.step(56.0, &[]) {
        WatcherAction::Stop { reason } => assert!(reason.contains("chrome.exe")),
        other => panic!("Expected Stop, got {other:?}"),
    }

    // 5. Дион на Windows 11 26H2 (только render_active, без микрофона) стартует мгновенно
    let dion = CallSignal {
        app: "Dion.exe".into(),
        is_browser: false,
        mic_active: false,
        render_active: true,
        window_title: None,
    };
    assert_eq!(
        w.step(60.0, std::slice::from_ref(&dion)),
        WatcherAction::Start {
            app: "Dion.exe".into(),
            title: None,
        }
    );
}
