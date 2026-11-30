//! Screen-text mode: capture a region the user selected and read it with the OCR
//! engine built into Windows (`Windows.Media.Ocr`).
//!
//! EDR notes (⚠ screen capture, moderate risk):
//! - Runs only after the user presses the screen-text hotkey and drags a box.
//! - Captures only that box, once, with standard GDI `BitBlt` (as screenshot tools do).
//! - Pixels stay in memory: never written to disk, never sent over the network.
//!   OCR runs locally; only the recognised text is translated.

use windows::core::HSTRING;
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits, GetMonitorInfoW,
    MonitorFromPoint, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

/// A rectangle in physical screen pixels.
#[derive(Debug, Clone, Copy)]
pub struct Region {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// The full rectangle of the monitor under the cursor, in physical pixels.
pub fn cursor_monitor() -> Region {
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let r = mi.rcMonitor;
        Region { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top }
    }
}

/// Copies the pixels of `r` from the screen as top-down BGRA.
pub fn capture(r: Region) -> Result<Vec<u8>, String> {
    if r.w <= 0 || r.h <= 0 {
        return Err("The selected area is empty.".into());
    }
    unsafe {
        let screen = GetDC(HWND::default());
        if screen.is_invalid() {
            return Err("Could not access the screen.".into());
        }
        let mem = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, r.w, r.h);
        let old = SelectObject(mem, bmp);
        let blt = BitBlt(mem, 0, 0, r.w, r.h, screen, r.x, r.y, SRCCOPY);
        SelectObject(mem, old);

        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: r.w,
                biHeight: -r.h, // negative height = top-down rows
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; (r.w as usize) * (r.h as usize) * 4];
        let lines = GetDIBits(mem, bmp, 0, r.h as u32, Some(pixels.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);

        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem);
        ReleaseDC(HWND::default(), screen);

        blt.map_err(|e| format!("Screen capture failed: {e}"))?;
        if lines == 0 {
            return Err("Screen capture failed.".into());
        }
        // GDI leaves alpha at 0; make the image opaque.
        for px in pixels.chunks_exact_mut(4) {
            px[3] = 255;
        }
        Ok(pixels)
    }
}

/// Enlarges the image `n` times (nearest neighbour). Small UI text is recognised
/// much more reliably when it is larger.
fn upscale(src: &[u8], w: i32, h: i32, n: i32) -> Vec<u8> {
    let (w2, h2) = (w * n, h * n);
    let mut out = vec![0u8; (w2 as usize) * (h2 as usize) * 4];
    for y in 0..h2 {
        for x in 0..w2 {
            let s = (((y / n) * w + x / n) * 4) as usize;
            let d = ((y * w2 + x) * 4) as usize;
            out[d..d + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
    out
}

fn luma(px: &[u8]) -> u32 {
    // BGRA; integer Rec. 601 weights.
    (px[2] as u32 * 299 + px[1] as u32 * 587 + px[0] as u32 * 114) / 1000
}

/// Windows OCR reads dark text on a light background far better than the
/// reverse. If most of the image is dark (a dark theme), invert it.
fn normalize_polarity(pixels: &mut [u8]) {
    let total = pixels.len() / 4;
    if total == 0 {
        return;
    }
    let dark = pixels.chunks_exact(4).filter(|px| luma(px) < 128).count();
    if dark * 2 > total {
        for px in pixels.chunks_exact_mut(4) {
            px[0] = 255 - px[0];
            px[1] = 255 - px[1];
            px[2] = 255 - px[2];
        }
    }
}

/// Google language codes that differ from the BCP-47 tags Windows uses.
fn windows_language_tag(code: &str) -> &str {
    match code {
        "zh-CN" => "zh-Hans",
        "zh-TW" => "zh-Hant",
        "iw" => "he",
        "jw" => "jv",
        other => other,
    }
}

fn engine_for_tag(tag: &str) -> Option<OcrEngine> {
    let lang = Language::CreateLanguage(&HSTRING::from(tag)).ok()?;
    if !OcrEngine::IsLanguageSupported(&lang).unwrap_or(false) {
        return None;
    }
    OcrEngine::TryCreateFromLanguage(&lang).ok()
}

fn default_engine() -> Result<OcrEngine, String> {
    OcrEngine::TryCreateFromUserProfileLanguages().map_err(|_| {
        "No Windows OCR language is installed. Open Settings → Screen-text languages to add one.".to_string()
    })
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xAC00..=0xD7AF | 0xFF00..=0xFFEF | 0x3000..=0x303F)
}

fn is_cyrillic(c: char) -> bool {
    matches!(c as u32, 0x0400..=0x04FF)
}

fn is_greek(c: char) -> bool {
    matches!(c as u32, 0x0370..=0x03FF)
}

fn is_arabic(c: char) -> bool {
    matches!(c as u32, 0x0600..=0x06FF | 0x0750..=0x077F | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF)
}

fn is_kana(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9F)
}

fn is_hangul(c: char) -> bool {
    matches!(c as u32, 0xAC00..=0xD7AF | 0x1100..=0x11FF | 0x3130..=0x318F)
}

fn is_han(c: char) -> bool {
    matches!(c as u32, 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF)
}

fn is_japanese(c: char) -> bool {
    is_kana(c) || is_han(c)
}

/// The non-Latin script a language is written in, or None for Latin-script languages
/// (which any OCR language can read reasonably well).
fn script_of(tag: &str) -> Option<fn(char) -> bool> {
    let tag = tag.to_lowercase();
    let primary = tag.split('-').next().unwrap_or("");
    match primary {
        "ja" => Some(is_japanese),
        "zh" => Some(is_han),
        "ko" => Some(is_hangul),
        "ru" | "uk" | "bg" | "be" | "mk" => Some(is_cyrillic),
        "sr" if tag.contains("cyrl") => Some(is_cyrillic),
        "el" => Some(is_greek),
        "ar" | "fa" | "ur" => Some(is_arabic),
        _ => None,
    }
}

/// How many letters of `text` are in `script`, and what share of all letters that is.
fn script_score(text: &str, script: fn(char) -> bool) -> (usize, f32) {
    let letters = text.chars().filter(|c| c.is_alphabetic()).count();
    let native = text.chars().filter(|&c| script(c)).count();
    (native, if letters == 0 { 0.0 } else { native as f32 / letters as f32 })
}

fn run(engine: &OcrEngine, bitmap: &SoftwareBitmap) -> Result<String, String> {
    let err = |e: windows::core::Error| format!("OCR failed: {}", e.message());
    let result = engine.RecognizeAsync(bitmap).map_err(err)?.get().map_err(err)?;
    let lines = result.Lines().map_err(err)?;
    let mut out = Vec::new();
    for i in 0..lines.Size().map_err(err)? {
        let text = lines.GetAt(i).and_then(|l| l.Text()).map_err(err)?;
        out.push(tidy_cjk_spacing(&text.to_string()));
    }
    Ok(out.join("\n"))
}

/// Ranks a non-Latin OCR result; higher wins. None when it isn't mostly in the
/// language's own script. Chinese, Japanese and Korean share Han characters, so
/// they are told apart by what only one of them uses: kana for Japanese, hangul
/// for Korean. Japanese read with no kana is more likely Chinese.
fn rank(tag: &str, text: &str) -> Option<(u8, usize)> {
    let script = script_of(tag)?;
    let (native, share) = script_score(text, script);
    if share < 0.5 || native == 0 {
        return None;
    }
    let primary = tag.split('-').next().unwrap_or("").to_lowercase();
    let level = match primary.as_str() {
        "ja" => {
            let kana = text.chars().filter(|&c| is_kana(c)).count();
            if kana * 10 >= native { 2 } else { 0 }
        }
        // Only Korean text gives a mostly-hangul reading.
        "ko" => 3,
        _ => 1,
    };
    Some((level, native))
}

/// "auto": read with the user's own language first, then with each installed
/// non-Latin OCR language (e.g. Japanese, Russian), and keep the best-ranked
/// non-Latin result if there is one. Without its own pack, such text comes out
/// missing or as Latin look-alikes ("He 3Hato" for "Не знаю"). Latin-script packs
/// aren't tried: any OCR language reads those alphabets about equally well.
fn recognize_auto(bitmap: &SoftwareBitmap) -> Result<String, String> {
    let default = default_engine()?;
    let default_tag = default.RecognizerLanguage().and_then(|l| l.LanguageTag()).map(|t| t.to_string()).unwrap_or_default();
    let mut best = run(&default, bitmap)?;
    let mut best_rank = rank(&default_tag, &best);
    for tag in crate::ocrlang::installed_tags() {
        if tag.eq_ignore_ascii_case(&default_tag) || script_of(&tag).is_none() {
            continue;
        }
        let Some(engine) = engine_for_tag(&tag) else { continue };
        let Ok(text) = run(&engine, bitmap) else { continue };
        let r = rank(&tag, &text);
        if r.is_some() && r > best_rank {
            best = text;
            best_rank = r;
        }
    }
    Ok(best)
}

/// Chinese and Japanese have no spaces between words, but Windows OCR separates
/// their characters with spaces; remove those. Korean does use spaces, so spaces
/// next to hangul stay.
fn tidy_cjk_spacing(line: &str) -> String {
    let unspaced = |c: char| is_cjk(c) && !is_hangul(c);
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    for (i, &c) in chars.iter().enumerate() {
        if c == ' ' && i > 0 && i + 1 < chars.len() && unspaced(chars[i - 1]) && unspaced(chars[i + 1]) {
            continue;
        }
        out.push(c);
    }
    out
}

fn to_bitmap(pixels: &[u8], w: i32, h: i32) -> Result<SoftwareBitmap, String> {
    let err = |e: windows::core::Error| format!("OCR failed: {}", e.message());
    let writer = DataWriter::new().map_err(err)?;
    writer.WriteBytes(pixels).map_err(err)?;
    let buffer = writer.DetachBuffer().map_err(err)?;
    SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, w, h).map_err(err)
}

/// Text smaller than this (word height in pixels) is enlarged 2× before OCR.
/// Small UI text is read much better enlarged, but large text is read worse:
/// Korean at ~21 px turns to garbage when doubled.
const SMALL_TEXT_PX: f32 = 20.0;

/// Median word height found by `engine`, or None if it found no words.
fn text_height(engine: &OcrEngine, bitmap: &SoftwareBitmap) -> Option<f32> {
    let result = engine.RecognizeAsync(bitmap).ok()?.get().ok()?;
    let mut heights: Vec<f32> = Vec::new();
    for line in result.Lines().ok()? {
        for word in line.Words().ok()? {
            if let Ok(r) = word.BoundingRect() {
                heights.push(r.Height);
            }
        }
    }
    if heights.is_empty() {
        return None;
    }
    heights.sort_by(|a, b| a.total_cmp(b));
    Some(heights[heights.len() / 2])
}

/// Recognises the text in a top-down BGRA image. Lines are joined with newlines.
pub fn recognize(mut pixels: Vec<u8>, w: i32, h: i32, source_lang: &str) -> Result<String, String> {
    let max = OcrEngine::MaxImageDimension().map(|m| m as i32).unwrap_or(4000);
    if w > max || h > max {
        return Err(format!("The selected area is too large for OCR (max {max} pixels per side)."));
    }
    normalize_polarity(&mut pixels);
    let mut bitmap = to_bitmap(&pixels, w, h)?;
    // A quick pass to measure the text; no words at all usually means it's tiny.
    let small = text_height(&default_engine()?, &bitmap).map_or(true, |px| px < SMALL_TEXT_PX);
    if small && w * 2 <= max && h * 2 <= max {
        bitmap = to_bitmap(&upscale(&pixels, w, h, 2), w * 2, h * 2)?;
    }

    if source_lang == "auto" {
        return recognize_auto(&bitmap);
    }
    let tag = windows_language_tag(source_lang);
    if let Some(engine) = engine_for_tag(tag) {
        return run(&engine, &bitmap);
    }
    if script_of(tag).is_some() {
        // Another language's OCR can't read this script at all.
        return Err("The Windows OCR pack for this language isn't installed. Open Settings → Screen-text \
                    languages to add it."
            .into());
    }
    run(&default_engine()?, &bitmap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_spaces_between_cjk_only() {
        assert_eq!(tidy_cjk_spacing("日 本 語 の テ キ ス ト"), "日本語のテキスト");
        assert_eq!(tidy_cjk_spacing("Hello world"), "Hello world");
        assert_eq!(tidy_cjk_spacing("Rust で 書く"), "Rust で書く");
        assert_eq!(tidy_cjk_spacing("이 노래 정말 좋아요"), "이 노래 정말 좋아요");
    }

    /// Prints what every installed OCR language reads from OCR_SAMPLE.
    #[test]
    #[ignore = "needs a sample image and Windows OCR"]
    fn compare_engines() {
        let path = std::env::var("OCR_SAMPLE").expect("set OCR_SAMPLE");
        let dims = path.rsplit('_').next().unwrap().trim_end_matches(".bgra");
        let (w, h) = dims.split_once('x').unwrap();
        let (w, h): (i32, i32) = (w.parse().unwrap(), h.parse().unwrap());
        let _com = crate::selection::ComGuard::init();
        let mut px = std::fs::read(&path).unwrap();
        normalize_polarity(&mut px);
        let n: i32 = std::env::var("OCR_SCALE").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
        let (px, w, h) = (upscale(&px, w, h, n), w * n, h * n);
        let writer = DataWriter::new().unwrap();
        writer.WriteBytes(&px).unwrap();
        let bitmap =
            SoftwareBitmap::CreateCopyFromBuffer(&writer.DetachBuffer().unwrap(), BitmapPixelFormat::Bgra8, w, h).unwrap();
        for tag in crate::ocrlang::installed_tags() {
            let text = run(&engine_for_tag(&tag).unwrap(), &bitmap).unwrap();
            println!("{tag:12} {:?} {text:?}", rank(&tag, &text));
        }
    }

    /// Set OCR_SAMPLE to a raw top-down BGRA file named like `name_520x60.bgra`, and
    /// optionally OCR_EXPECT to text it must contain. Reads with source language "auto".
    #[test]
    #[ignore = "needs a sample image and Windows OCR"]
    fn recognizes_sample_image() {
        let path = std::env::var("OCR_SAMPLE").expect("set OCR_SAMPLE");
        let dims = path.rsplit('_').next().unwrap().trim_end_matches(".bgra");
        let (w, h) = dims.split_once('x').unwrap();
        let (w, h): (i32, i32) = (w.parse().unwrap(), h.parse().unwrap());
        let _com = crate::selection::ComGuard::init();
        let text = recognize(std::fs::read(&path).unwrap(), w, h, "auto").unwrap();
        println!("OCR: {text:?}");
        let expect = std::env::var("OCR_EXPECT").unwrap_or_else(|_| "quick brown fox".into());
        assert!(text.to_lowercase().contains(&expect.to_lowercase()));
    }

    #[test]
    fn scores_scripts() {
        assert!(script_of("en-US").is_none());
        assert!(script_of("sr-Latn-RS").is_none());
        assert!(script_of("sr-Cyrl-RS").is_some());
        let (native, share) = script_score("Не знаю, ok", script_of("ru-RU").unwrap());
        assert_eq!(native, 6);
        assert!(share > 0.7);
        assert_eq!(script_score("He 3Hato", is_cyrillic).0, 0);
        assert!(script_score("なんだこの謎の又三郎", script_of("ja").unwrap()).1 > 0.99);
    }

    #[test]
    fn ranks_cjk_by_distinctive_script() {
        let ja_text = "なんだこの謎の又三郎";
        // Japanese with kana beats a Chinese reading of the same Han characters.
        assert!(rank("ja", ja_text) > rank("zh-Hans", "谜又三郎"));
        // Han only: Chinese beats a Japanese reading.
        let zh_text = "这是一个测试";
        assert!(rank("zh-Hans", zh_text) > rank("ja", zh_text));
        assert!(rank("ko", "안녕하세요") > rank("zh-Hans", "安宁"));
        // Mostly Latin: no non-Latin result wins.
        assert_eq!(rank("ja", "Reply 3 days ago 谜"), None);
        assert_eq!(rank("en-US", "hello"), None);
    }

    #[test]
    fn inverts_dark_images_only() {
        let mut dark = vec![20, 20, 20, 255, 20, 20, 20, 255, 230, 230, 230, 255];
        normalize_polarity(&mut dark);
        assert_eq!(&dark[0..4], &[235, 235, 235, 255]);
        assert_eq!(&dark[8..12], &[25, 25, 25, 255]);

        let mut light = vec![240, 240, 240, 255, 240, 240, 240, 255, 10, 10, 10, 255];
        let before = light.clone();
        normalize_polarity(&mut light);
        assert_eq!(light, before);
    }

    #[test]
    fn upscale_doubles_pixels() {
        let src = vec![1, 2, 3, 255, 4, 5, 6, 255]; // 2x1
        let out = upscale(&src, 2, 1, 2);
        assert_eq!(out.len(), 4 * 2 * 4);
        assert_eq!(&out[0..8], &[1, 2, 3, 255, 1, 2, 3, 255]);
        assert_eq!(&out[16..24], &[1, 2, 3, 255, 1, 2, 3, 255]);
    }
}
