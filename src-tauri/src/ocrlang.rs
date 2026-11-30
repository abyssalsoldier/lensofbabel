//! Windows OCR language packs: which are installed, and adding or removing them.
//!
//! EDR notes (⚠ elevation, moderate risk):
//! - Runs only when the user clicks Apply in the screen-text languages window.
//! - Starts Microsoft's own `%SystemRoot%\System32\dism.exe` through the normal UAC
//!   prompt ("runas") to add or remove capabilities. No PowerShell, no scripts, nothing written to disk by us.
//! - The arguments are only `Language.OCR~~~<tag>~0.0.1.0` capabilities, and the
//!   tags must come from the fixed list below.

use serde::Serialize;
use windows::core::{HSTRING, PCWSTR};
use windows::Globalization::Language;
use windows::Media::Ocr::OcrEngine;
use windows::Win32::Foundation::{CloseHandle, HWND, WAIT_TIMEOUT};
use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;

/// Languages Windows offers OCR packs for (`Language.OCR~~~<tag>~0.0.1.0`).
const LANGUAGES: &[(&str, &str)] = &[
    ("ar-SA", "Arabic"),
    ("bs-Latn-BA", "Bosnian"),
    ("zh-CN", "Chinese (Simplified)"),
    ("zh-HK", "Chinese (Hong Kong)"),
    ("zh-TW", "Chinese (Traditional)"),
    ("hr-HR", "Croatian"),
    ("cs-CZ", "Czech"),
    ("da-DK", "Danish"),
    ("nl-NL", "Dutch"),
    ("en-GB", "English (United Kingdom)"),
    ("en-US", "English (United States)"),
    ("fi-FI", "Finnish"),
    ("fr-CA", "French (Canada)"),
    ("fr-FR", "French (France)"),
    ("de-DE", "German"),
    ("el-GR", "Greek"),
    ("hu-HU", "Hungarian"),
    ("it-IT", "Italian"),
    ("ja-JP", "Japanese"),
    ("ko-KR", "Korean"),
    ("nb-NO", "Norwegian"),
    ("pl-PL", "Polish"),
    ("pt-BR", "Portuguese (Brazil)"),
    ("pt-PT", "Portuguese (Portugal)"),
    ("ro-RO", "Romanian"),
    ("ru-RU", "Russian"),
    ("sr-Cyrl-RS", "Serbian (Cyrillic)"),
    ("sr-Latn-RS", "Serbian (Latin)"),
    ("sk-SK", "Slovak"),
    ("es-ES", "Spanish (Spain)"),
    ("es-MX", "Spanish (Mexico)"),
    ("sv-SE", "Swedish"),
    ("tr-TR", "Turkish"),
];

#[derive(Serialize)]
pub struct OcrLanguage {
    pub tag: &'static str,
    pub name: &'static str,
    pub installed: bool,
    /// False for the pack Windows falls back to (your display language).
    pub removable: bool,
}

/// Tags of the OCR languages installed on this PC, lowercased.
pub fn installed_tags() -> Vec<String> {
    OcrEngine::AvailableRecognizerLanguages()
        .map(|langs| langs.into_iter().filter_map(|l| l.LanguageTag().ok()).map(|t| t.to_string().to_lowercase()).collect())
        .unwrap_or_default()
}

/// The language Windows uses when no other pack fits (from your display
/// languages). Removing it would leave screen text without a fallback.
fn protected_tags() -> Vec<String> {
    OcrEngine::TryCreateFromUserProfileLanguages()
        .and_then(|e| e.RecognizerLanguage())
        .and_then(|l| l.LanguageTag())
        .map(|t| vec![t.to_string().to_lowercase()])
        .unwrap_or_default()
}

/// Windows reports installed packs under different tags than the capability
/// names: "en-US" stays "en-US", but ja-JP shows up as "ja" and ru-RU as "ru",
/// and Chinese may be reported by script ("zh-Hans").
fn is_installed(tag: &str, installed: &[String]) -> bool {
    let tag = tag.to_lowercase();
    let primary = tag.split('-').next().unwrap_or("");
    let script = Language::CreateLanguage(&HSTRING::from(tag.as_str()))
        .and_then(|l| l.Script())
        .map(|s| s.to_string().to_lowercase())
        .unwrap_or_default();
    let mut candidates = vec![tag.clone(), primary.to_string()];
    if !script.is_empty() {
        candidates.push(format!("{primary}-{script}"));
        candidates.push(format!("{primary}-{script}-{}", tag.split_once('-').map_or("", |x| x.1)));
    }
    candidates.iter().any(|c| installed.contains(c))
}

pub fn list() -> Vec<OcrLanguage> {
    let installed = installed_tags();
    let protected = protected_tags();
    LANGUAGES
        .iter()
        .map(|&(tag, name)| {
            let installed = is_installed(tag, &installed);
            OcrLanguage { tag, name, installed, removable: installed && !is_installed(tag, &protected) }
        })
        .collect()
}

/// Whether the pack for `tag` is on disk right now. Packs live in
/// %SystemRoot%\OCR\<tag>\MsOcrRes.orp; Windows' own list is the fallback.
fn present(tag: &str) -> bool {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let file = std::path::Path::new(&root).join("OCR").join(tag.to_lowercase()).join("MsOcrRes.orp");
    file.exists() || is_installed(tag, &installed_tags())
}

#[derive(Clone, Copy, PartialEq)]
pub enum Change {
    Add,
    Remove,
}

/// Adds or removes the OCR packs for `tags` with one elevated dism.exe run and
/// waits for it. `parent` is the window the UAC prompt belongs to. While DISM
/// runs, `on_progress` gets how many of `tags` are done so far.
/// Returns whether Windows wants a restart.
pub fn change(op: Change, tags: &[String], parent: isize, on_progress: &dyn Fn(usize)) -> Result<bool, String> {
    if tags.is_empty() {
        return Ok(false);
    }
    let protected = protected_tags();
    let mut known = Vec::new();
    for tag in tags {
        let Some(&(t, name)) = LANGUAGES.iter().find(|(t, _)| t.eq_ignore_ascii_case(tag)) else {
            return Err(format!("Unknown OCR language: {tag}"));
        };
        if op == Change::Remove && is_installed(t, &protected) {
            return Err(format!("{name} is Windows' fallback OCR language and can't be removed."));
        }
        known.push(t);
    }
    let verb_arg = if op == Change::Add { "/Add-Capability" } else { "/Remove-Capability" };
    let mut args = format!("/Online {verb_arg} /NoRestart /Quiet");
    for t in &known {
        args.push_str(&format!(" /CapabilityName:Language.OCR~~~{t}~0.0.1.0"));
    }
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let file = HSTRING::from(format!(r"{root}\System32\dism.exe"));
    let params = HSTRING::from(args);
    let verb = HSTRING::from("runas");

    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        hwnd: HWND(parent as *mut _),
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(params.as_ptr()),
        nShow: SW_HIDE.0,
        ..Default::default()
    };
    let what = if op == Change::Add { "install" } else { "remove" };
    unsafe {
        if let Err(e) = ShellExecuteExW(&mut info) {
            // ERROR_CANCELLED: the user said No to the UAC prompt.
            return Err(if e.code().0 as u32 == 0x8007_04C7 {
                "Cancelled.".into()
            } else {
                format!("Could not start DISM: {}", e.message())
            });
        }
        if info.hProcess.is_invalid() {
            return Err("Could not start DISM.".into());
        }
        let want = op == Change::Add;
        let mut reported = usize::MAX;
        while WaitForSingleObject(info.hProcess, 700) == WAIT_TIMEOUT {
            let done = known.iter().filter(|t| present(t) == want).count();
            if done != reported {
                on_progress(done);
                reported = done;
            }
        }
        let mut code = 1u32;
        let _ = GetExitCodeProcess(info.hProcess, &mut code);
        let _ = CloseHandle(info.hProcess);
        on_progress(known.len());
        match code {
            0 => Ok(false),
            3010 => Ok(true),
            _ if op == Change::Add => Err(format!(
                "Windows could not install the language packs (DISM error {code:#x}). They download from \
                 Windows Update, so check your internet connection. On work PCs, Windows Update may be \
                 managed by your organisation; you can also add the language in Windows Settings → \
                 Time & Language → Language & region."
            )),
            _ => Err(format!("Windows could not {what} the language packs (DISM error {code:#x}).")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_reported_tags() {
        let installed = vec!["en-us".to_string(), "ja".to_string(), "ru".to_string()];
        assert!(is_installed("en-US", &installed));
        assert!(is_installed("ja-JP", &installed));
        assert!(is_installed("ru-RU", &installed));
        assert!(!is_installed("en-GB", &installed));
        assert!(!is_installed("ko-KR", &installed));
        assert!(!is_installed("sr-Cyrl-RS", &installed));
    }

    #[test]
    #[ignore = "needs Windows OCR"]
    fn lists_languages() {
        println!("available: {:?}", installed_tags());
        for l in list().iter().filter(|l| l.installed) {
            println!("installed: {} {}", l.tag, l.name);
        }
    }
}
