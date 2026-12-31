//! The launcher's language: German on a German Windows, English otherwise. Only the window
//! follows it: without the window (scripts, tests) everything stays English, and so does the
//! log, which is for bug reports.

use std::sync::atomic::{AtomicBool, Ordering};

static GERMAN: AtomicBool = AtomicBool::new(false);

pub fn follow_system() {
    #[cfg(windows)]
    let german = {
        // SAFETY: takes nothing and only returns a number
        let language = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
        language & 0x3ff == 0x07 // LANG_GERMAN, of any country
    };
    #[cfg(not(windows))]
    let german = std::env::var("LANG").is_ok_and(|l| l.starts_with("de"));
    GERMAN.store(german, Ordering::Relaxed);
}

pub fn german() -> bool {
    GERMAN.load(Ordering::Relaxed)
}

/// The text in the launcher's language.
pub fn tr(en: &'static str, de: &'static str) -> &'static str {
    if german() { de } else { en }
}
