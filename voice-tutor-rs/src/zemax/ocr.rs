use anyhow::{anyhow, Result};
use image::DynamicImage;
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct OcrLine {
    pub text: String,
    pub x: i32,
    pub y: i32,
}

/// Pure-Rust native Windows WinRT OCR (`Windows.Media.Ocr.OcrEngine`, zh-Hans-CN preferred).
/// Zero external models, ~50–100 ms per full screen, returns reading-order lines with coordinates.
#[cfg(windows)]
pub fn ocr_image(img: &DynamicImage) -> Result<Vec<OcrLine>> {
    use windows::core::HSTRING;
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;

    let rgba = img.to_rgba8();
    let width = rgba.width() as i32;
    let height = rgba.height() as i32;

    // WinRT SoftwareBitmap expects BGRA8
    let mut bgra = rgba.into_raw();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }

    let writer = DataWriter::new()?;
    writer.WriteBytes(&bgra)?;
    let ibuf = writer.DetachBuffer()?;

    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &ibuf,
        BitmapPixelFormat::Bgra8,
        width,
        height,
    )?;

    let engine = Language::CreateLanguage(&HSTRING::from("zh-Hans-CN"))
        .ok()
        .and_then(|lang| OcrEngine::TryCreateFromLanguage(&lang).ok())
        .or_else(|| OcrEngine::TryCreateFromUserProfileLanguages().ok())
        .ok_or_else(|| anyhow!("无法初始化 Windows WinRT OCR 引擎"))?;

    let result = engine.RecognizeAsync(&bitmap)?.get()?;
    let lines_iv = result.Lines()?;
    let count = lines_iv.Size()?;

    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let line = lines_iv.GetAt(i)?;
        let text = line.Text()?.to_string();
        let trimmed = text.trim().to_string();
        if trimmed.is_empty() {
            continue;
        }
        let words = line.Words()?;
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        for j in 0..words.Size().unwrap_or(0) {
            if let Ok(w) = words.GetAt(j) {
                if let Ok(rect) = w.BoundingRect() {
                    min_x = min_x.min(rect.X);
                    min_y = min_y.min(rect.Y);
                }
            }
        }
        out.push(OcrLine {
            text: trimmed,
            x: if min_x.is_finite() { min_x as i32 } else { 0 },
            y: if min_y.is_finite() { min_y as i32 } else { 0 },
        });
    }

    out.sort_by_key(|l| (l.y / 24, l.x));
    Ok(out)
}

#[cfg(not(windows))]
pub fn ocr_image(_img: &DynamicImage) -> Result<Vec<OcrLine>> {
    Err(anyhow!("OCR 仅支持 Windows"))
}
