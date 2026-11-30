//! Ordered system language preferences shared by the shell and native catalogs.

/// Honor an explicit POSIX locale, then the macOS preference list, then English.
/// Finder launches normally have no POSIX locale. `C` and `POSIX` describe the
/// invariant locale rather than a user's language, so they do not mask macOS.
pub fn system_languages() -> Vec<String> {
    preferences_with(|key| std::env::var(key).ok(), native_languages())
}

fn preferences_with(env: impl Fn(&str) -> Option<String>, native: Vec<String>) -> Vec<String> {
    let explicit = ["LC_ALL", "LC_MESSAGES", "LANG"].into_iter()
        .filter_map(env).find(|value| !value.trim().is_empty());
    let mut languages = Vec::new();
    for locale in explicit.into_iter().chain(native).chain(["en".into()]) {
        let locale = locale.trim().split(['.', '@']).next().unwrap_or("");
        if locale.is_empty() || matches!(locale, "C" | "POSIX") { continue; }
        if !languages.iter().any(|value| value == locale) {
            languages.push(locale.to_owned());
        }
    }
    languages
}

#[cfg(not(target_os = "macos"))]
fn native_languages() -> Vec<String> { Vec::new() }

#[cfg(target_os = "macos")]
fn native_languages() -> Vec<String> {
    use std::ffi::{c_char, c_void, CStr};
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFLocaleCopyPreferredLanguages() -> *const c_void;
        fn CFArrayGetCount(array: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *const c_void;
        fn CFStringGetCString(value: *const c_void, buffer: *mut c_char, len: isize, encoding: u32) -> u8;
        fn CFRelease(value: *const c_void);
    }
    // The copied array owns its CFString elements until it is released.
    unsafe {
        let array = CFLocaleCopyPreferredLanguages();
        if array.is_null() { return Vec::new(); }
        let mut languages = Vec::new();
        for index in 0..CFArrayGetCount(array) {
            let mut bytes = [0; 128];
            let value = CFArrayGetValueAtIndex(array, index);
            const UTF8: u32 = 0x0800_0100;
            if CFStringGetCString(value, bytes.as_mut_ptr(), bytes.len() as isize, UTF8) != 0 {
                languages.push(CStr::from_ptr(bytes.as_ptr()).to_string_lossy().into_owned());
            }
        }
        CFRelease(array);
        languages
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finder_launch_uses_native_order_and_english_fallback() {
        assert_eq!(preferences_with(|_| None, vec!["ar-EG".into(), "fr".into()]), ["ar-EG", "fr", "en"]);
    }

    #[test]
    fn posix_precedence_and_invariant_locales() {
        let env = |key: &str| match key {
            "LC_ALL" => Some("de_DE.UTF-8".into()),
            "LC_MESSAGES" => Some("es".into()),
            "LANG" => Some("fr".into()),
            _ => None,
        };
        assert_eq!(preferences_with(env, vec!["ar-EG".into()]), ["de_DE", "ar-EG", "en"]);
        for value in ["C.UTF-8", "POSIX", ""] {
            assert_eq!(preferences_with(|_| Some(value.into()), vec!["ar-EG".into()]), ["ar-EG", "en"]);
        }
        assert_eq!(preferences_with(|key| (key == "LANG").then(|| "pt_BR@latin".into()), Vec::new()), ["pt_BR", "en"]);
    }
}
