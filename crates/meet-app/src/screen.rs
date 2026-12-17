//! Локальный снимок экрана (macOS + Windows) и 64-битный dHash для автозахвата слайдов.

use meet_core::paths::write_atomic;
use meet_core::SlideCapture;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::Path;
use std::process::Command;

/// Порог расстояния Хэмминга (из 64 бит) для автосохранения нового слайда (~22% изменений).
pub const SLIDE_DHASH_THRESHOLD: u32 = 14;

/// Сделать локальный снимок основного экрана в PNG-файл `out_path`.
pub fn capture_screen_to_file(out_path: &Path) -> Result<(), String> {
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Не удалось создать папку слайдов: {e}"))?;
    }

    #[cfg(target_os = "macos")]
    {
        let output = Command::new("/usr/sbin/screencapture")
            .args(["-x", "-t", "png"])
            .arg(out_path)
            .output()
            .map_err(|e| format!("Не удалось запустить screencapture: {e}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!(
                "Снимок экрана не удался (проверьте разрешение «Запись экрана» в Системных настройках): {}",
                stderr.trim()
            ));
        }
        if !out_path.is_file() || fs::metadata(out_path).map(|m| m.len()).unwrap_or(0) == 0 {
            return Err(
                "Снимок экрана пустой — проверьте разрешение «Запись экрана» для Meet в Системных настройках"
                    .to_string(),
            );
        }
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let script = r#"
Add-Type -TypeDefinition @"
using System.Runtime.InteropServices;
public static class MeetDpi {
    [DllImport("user32.dll")]
    public static extern bool SetProcessDPIAware();
}
"@
[MeetDpi]::SetProcessDPIAware() | Out-Null
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bmp = New-Object System.Drawing.Bitmap($bounds.Width, $bounds.Height)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
$bmp.Save($env:MEET_SHOT_PATH, [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose()
$bmp.Dispose()
"#;
        let output = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", script])
            .env("MEET_SHOT_PATH", out_path)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Не удалось запустить снимок экрана Windows: {e}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("Снимок экрана Windows не удался: {}", stderr.trim()));
        }
        if !out_path.is_file() || fs::metadata(out_path).map(|m| m.len()).unwrap_or(0) == 0 {
            return Err("Снимок экрана Windows оказался пустым".to_string());
        }
        Ok(())
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = out_path;
        Err("Снимок экрана не поддерживается на этой платформе".to_string())
    }
}

/// Вычислить 64-битный difference hash (`9×8` grayscale) для PNG-файла.
pub fn compute_dhash_64(png_path: &Path) -> Option<u64> {
    let file = File::open(png_path).ok()?;
    let mut decoder = png::Decoder::new(BufReader::new(file));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let buf_size = reader.output_buffer_size()?;
    let mut buf = vec![0u8; buf_size];
    let info = reader.next_frame(&mut buf).ok()?;
    let bytes = &buf[..info.buffer_size()];
    let w = info.width as usize;
    let h = info.height as usize;
    if w < 9 || h < 8 {
        return None;
    }

    let bpp = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => return None,
    };

    let mut grid = [[0u32; 9]; 8];
    for (gy, row) in grid.iter_mut().enumerate() {
        let y0 = gy * h / 8;
        let y1 = ((gy + 1) * h / 8).max(y0 + 1).min(h);
        // Берём равномерную выборку внутри ячейки (до 8x8 точек), чтобы 4K-экран хешировался за < 3 мс
        let step_y = ((y1 - y0) / 8).max(1);
        for (gx, cell) in row.iter_mut().enumerate() {
            let x0 = gx * w / 9;
            let x1 = ((gx + 1) * w / 9).max(x0 + 1).min(w);
            let step_x = ((x1 - x0) / 8).max(1);

            let mut sum: u64 = 0;
            let mut cnt: u64 = 0;
            let mut y = y0;
            while y < y1 {
                let row_off = y * w * bpp;
                let mut x = x0;
                while x < x1 {
                    let off = row_off + x * bpp;
                    if off + bpp <= bytes.len() {
                        let luma = match bpp {
                            1 | 2 => u64::from(bytes[off]),
                            _ => {
                                let r = u64::from(bytes[off]);
                                let g = u64::from(bytes[off + 1]);
                                let b = u64::from(bytes[off + 2]);
                                (r * 299 + g * 587 + b * 114) / 1000
                            }
                        };
                        sum += luma;
                        cnt += 1;
                    }
                    x += step_x;
                }
                y += step_y;
            }
            *cell = sum.checked_div(cnt).unwrap_or(0) as u32;
        }
    }

    let mut hash: u64 = 0;
    let mut bit: u32 = 0;
    for row in &grid {
        for x in 0..8 {
            if row[x] > row[x + 1] {
                hash |= 1u64 << bit;
            }
            bit += 1;
        }
    }
    Some(hash)
}

pub fn hamming_distance(a: u64, b: u64) -> u32 {
    (a ^ b).count_ones()
}

pub fn save_slides_manifest(slides_dir: &Path, slides: &[SlideCapture]) -> Result<(), String> {
    fs::create_dir_all(slides_dir).map_err(|e| format!("Не удалось создать папку слайдов: {e}"))?;
    let bytes = serde_json::to_vec_pretty(slides)
        .map_err(|e| format!("Не удалось сериализовать slides.json: {e}"))?;
    write_atomic(&slides_dir.join("slides.json"), &bytes)
        .map_err(|e| format!("Не удалось сохранить slides.json: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufWriter;

    fn write_test_png(path: &Path, w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) {
        let file = File::create(path).unwrap();
        let mut encoder = png::Encoder::new(BufWriter::new(file), w, h);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                data.extend_from_slice(&f(x, y));
            }
        }
        writer.write_image_data(&data).unwrap();
    }

    #[test]
    fn dhash_distinguishes_different_slides_and_tolerates_tiny_noise() {
        let dir = std::env::temp_dir().join(format!("meet-dhash-test-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        let p1 = dir.join("s1.png");
        let p2 = dir.join("s2.png");
        let p3 = dir.join("s3.png");

        // Слайд 1: градиент слева направо + светлая верхняя половина
        write_test_png(&p1, 90, 80, |x, y| {
            let v = if y < 40 { 220u8.saturating_sub((x * 2) as u8) } else { (x * 2) as u8 };
            [v, v, v]
        });
        // Слайд 2: почти такой же, мелкое изменение +2 в одном угле
        write_test_png(&p2, 90, 80, |x, y| {
            let mut v = if y < 40 { 220u8.saturating_sub((x * 2) as u8) } else { (x * 2) as u8 };
            if x < 5 && y < 5 {
                v = v.saturating_add(5);
            }
            [v, v, v]
        });
        // Слайд 3: противоположный градиент (новый слайд)
        write_test_png(&p3, 90, 80, |x, y| {
            let v = if y < 40 { (x * 2) as u8 } else { 220u8.saturating_sub((x * 2) as u8) };
            [v, v, v]
        });

        let h1 = compute_dhash_64(&p1).unwrap();
        let h2 = compute_dhash_64(&p2).unwrap();
        let h3 = compute_dhash_64(&p3).unwrap();

        assert_eq!(hamming_distance(h1, h1), 0);
        assert!(hamming_distance(h1, h2) < SLIDE_DHASH_THRESHOLD);
        assert!(hamming_distance(h1, h3) >= SLIDE_DHASH_THRESHOLD);

        let _ = fs::remove_dir_all(&dir);
    }
}
