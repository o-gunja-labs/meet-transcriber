//! Динамическая перекраска фирменной 3D-иконки Meet (трей, окно, macOS Dock)
//! под выбранный пользователем акцент `settings.ui.aurora`.
//!
//! Сдвиг оттенка применяется по HSV-кругу с плавным `smoothstep` по насыщенности,
//! поэтому белые стеклянные блики, тёмный фон скверкла и прозрачность остаются
//! нетронутыми, а призматический перелив кольца сохраняется для всех 5 акцентов.

use tauri::image::Image;
#[cfg(not(target_os = "macos"))]
use tauri::Manager;

const TRAY_IDLE_PNG: &[u8] = include_bytes!("../icons/tray-idle-64.png");
const APP_ICON_PNG: &[u8] = include_bytes!("../icons/128x128@2x.png");

/// Угол сдвига оттенка (в градусах) относительно базового фиолетово-призматического рендера.
/// Точно совпадает с CSS `hue-rotate(...)` в `app/src/theme/index.css`.
pub fn aurora_hue_shift_deg(aurora: &str) -> f32 {
    match aurora.trim().to_ascii_lowercase().as_str() {
        "violet" => 0.0,
        "blue" => -45.0,
        "green" => -118.0,
        "red" => 92.0,
        "amber" => 132.0,
        _ => -45.0,
    }
}

/// Попиксельный HSV-сдвиг RGBA-буфера с сохранением белых бликов, тёмного фона и альфы.
pub fn tint_rgba_in_place(rgba: &mut [u8], hue_shift_deg: f32) {
    if hue_shift_deg.abs() < 0.5 {
        return;
    }
    let (pixels, _) = rgba.as_chunks_mut::<4>();
    for px in pixels {
        if px[3] == 0 {
            continue;
        }
        let r = px[0] as f32 / 255.0;
        let g = px[1] as f32 / 255.0;
        let b = px[2] as f32 / 255.0;

        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let delta = max - min;
        if delta < 1e-4 || max < 1e-4 {
            continue;
        }
        let s = delta / max;
        // Плавный переход по насыщенности (0.08..0.22): тёмный скверкл и белые блики не трогаем
        let t = ((s - 0.08) / 0.14).clamp(0.0, 1.0);
        if t <= 0.0 {
            continue;
        }
        let blend = t * t * (3.0 - 2.0 * t);

        let mut h = if (max - r).abs() < 1e-6 {
            60.0 * (((g - b) / delta).rem_euclid(6.0))
        } else if (max - g).abs() < 1e-6 {
            60.0 * (((b - r) / delta) + 2.0)
        } else {
            60.0 * (((r - g) / delta) + 4.0)
        };
        h = (h + hue_shift_deg).rem_euclid(360.0);

        let c = max * s;
        let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
        let m = max - c;
        let (r1, g1, b1) = if h < 60.0 {
            (c, x, 0.0)
        } else if h < 120.0 {
            (x, c, 0.0)
        } else if h < 180.0 {
            (0.0, c, x)
        } else if h < 240.0 {
            (0.0, x, c)
        } else if h < 300.0 {
            (x, 0.0, c)
        } else {
            (c, 0.0, x)
        };

        let nr = r + ((r1 + m) - r) * blend;
        let ng = g + ((g1 + m) - g) * blend;
        let nb = b + ((b1 + m) - b) * blend;

        px[0] = (nr.clamp(0.0, 1.0) * 255.0).round() as u8;
        px[1] = (ng.clamp(0.0, 1.0) * 255.0).round() as u8;
        px[2] = (nb.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
}

fn tinted_image_from_png(png_bytes: &[u8], aurora: &str) -> Option<Image<'static>> {
    let base = Image::from_bytes(png_bytes).ok()?;
    let shift = aurora_hue_shift_deg(aurora);
    if shift.abs() < 0.5 {
        return Some(base.to_owned());
    }
    let w = base.width();
    let h = base.height();
    let mut rgba = base.rgba().to_vec();
    tint_rgba_in_place(&mut rgba, shift);
    Some(Image::new_owned(rgba, w, h))
}

/// Иконка трея в состоянии покоя (без записи), перекрашенная под акцент `aurora`.
pub fn tinted_tray_idle_icon(aurora: &str) -> Option<Image<'static>> {
    tinted_image_from_png(TRAY_IDLE_PNG, aurora)
}

/// Иконка приложения (256×256 HiDPI), перекрашенная под акцент `aurora`.
pub fn tinted_app_icon(aurora: &str) -> Option<Image<'static>> {
    tinted_image_from_png(APP_ICON_PNG, aurora)
}

/// Применить акцентную иконку приложения к главному окну (Windows/Linux панель задач)
/// и к иконке приложения в macOS Dock. Все обращения к UI-объектам ОС идут строго
/// через `run_on_main_thread`, чтобы на macOS 26+ никогда не возникал `SIGTRAP`.
pub fn apply_app_accent_icon(app: &tauri::AppHandle, aurora: &str) {
    let Some(img) = tinted_app_icon(aurora) else {
        return;
    };
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        #[cfg(not(target_os = "macos"))]
        if let Some(win) = handle.get_webview_window(crate::windows::MAIN_LABEL) {
            let _ = win.set_icon(img.clone());
        }

        #[cfg(target_os = "macos")]
        {
            let _ = &handle;
            set_macos_dock_icon(img.width(), img.height(), img.rgba());
        }
    });
}

#[cfg(target_os = "macos")]
fn set_macos_dock_icon(width: u32, height: u32, rgba: &[u8]) {
    use objc2::AnyThread;
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::{MainThreadMarker, NSData};

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let mut png_buf = Vec::with_capacity((width * height) as usize);
    {
        let mut encoder = png::Encoder::new(&mut png_buf, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let Ok(mut writer) = encoder.write_header() else {
            return;
        };
        if writer.write_image_data(rgba).is_err() {
            return;
        }
    }
    let data = NSData::with_bytes(&png_buf);
    if let Some(ns_image) = NSImage::initWithData(NSImage::alloc(), &data) {
        let ns_app = NSApplication::sharedApplication(mtm);
        unsafe {
            ns_app.setApplicationIconImage(Some(&ns_image));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tint_rgba_preserves_white_highlights_dark_bg_and_alpha() {
        let mut buf = vec![
            // Белый блик (s = 0)
            255, 255, 255, 255,
            // Тёмный скверкл (s ~ 0.05)
            14, 14, 15, 255,
            // Полностью прозрачный пиксель
            180, 90, 240, 0,
            // Насыщенный фиолетовый пиксель кольца
            165, 105, 245, 230,
        ];
        tint_rgba_in_place(&mut buf, aurora_hue_shift_deg("green"));

        // Белый блик и тёмный фон не изменились
        assert_eq!(&buf[0..4], &[255, 255, 255, 255]);
        assert_eq!(&buf[4..8], &[14, 14, 15, 255]);
        // Прозрачный пиксель остался нетронутым
        assert_eq!(&buf[8..12], &[180, 90, 240, 0]);
        // Фиолетовый пиксель сместился в зелёный спектр (G > R и G > B), альфа сохранилась
        assert!(
            buf[13] > buf[12] && buf[13] > buf[14],
            "ожидали зелёный оттенок, получили RGB=({}, {}, {})",
            buf[12],
            buf[13],
            buf[14]
        );
        assert_eq!(buf[15], 230);
    }

    #[test]
    fn violet_accent_is_identity() {
        let orig = vec![165, 105, 245, 255, 80, 140, 240, 200];
        let mut buf = orig.clone();
        tint_rgba_in_place(&mut buf, aurora_hue_shift_deg("violet"));
        assert_eq!(buf, orig);
    }

    #[test]
    fn tinted_icons_render_for_all_five_accents() {
        for accent in ["blue", "violet", "green", "red", "amber"] {
            let tray = tinted_tray_idle_icon(accent).expect("tray icon");
            assert_eq!(tray.width(), 64);
            assert_eq!(tray.height(), 64);
            let app = tinted_app_icon(accent).expect("app icon");
            assert_eq!(app.width(), 256);
            assert_eq!(app.height(), 256);
        }
    }
}
