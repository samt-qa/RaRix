//! What the user chose about the app itself, kept in its own data folder (`data` here). The menu DLL
//! (`shell/src/lib.rs`) and the installer (`windows/hooks.nsh`) look at the start of the file for
//! the language, so that field stays first.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::Failure;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    #[serde(rename = "en")]
    English,
    #[serde(rename = "ar")]
    Arabic,
}

impl Language {
    pub fn pick<T>(self, english: T, arabic: T) -> T {
        match self {
            Language::English => english,
            Language::Arabic => arabic,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub language: Language,
    /// As Windows is, until one is chosen.
    pub theme: Option<Theme>,
}

fn file(data: &Path) -> PathBuf {
    data.join("settings.json")
}

pub fn load(data: &Path) -> Settings {
    let read = || serde_json::from_slice(&std::fs::read(file(data)).ok()?).ok();
    read().unwrap_or_default()
}

pub fn save(data: &Path, s: Settings) -> Result<(), Failure> {
    // the temporary file is this process' own, so one at a time
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let write = || {
        std::fs::create_dir_all(data)?;
        // whole or not at all: another window may be reading it
        let tmp = file(data).with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&tmp, serde_json::to_vec(&s)?)?;
        std::fs::rename(&tmp, file(data))
    };
    write().map_err(rarchive::Error::from)?;
    #[cfg(windows)]
    name_commands(s.language);
    Ok(())
}

/// Explorer's classic menu, used where Windows refused the short one, takes its words from the
/// registry. Only commands the installer put there are renamed. "Compress to ZIP" is not among
/// them: the menu DLL gives its words, there too.
#[cfg(windows)]
fn name_commands(l: Language) {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegGetValueW, RegSetKeyValueW};
    use windows::core::{HSTRING, w};
    for ext in ["rar", "zip", "7z", "tar", "gz", "tgz", "bz2", "tbz", "tbz2", "xz", "txz", "zst", "tzst"] {
        for (verb, words) in [("Extract", l.pick("Extract to its own folder", "استخراج إلى مجلد باسمه")), ("ExtractHere", l.pick("Extract here", "استخراج هنا"))] {
            let key = HSTRING::from(format!("Software\\Classes\\SystemFileAssociations\\.{ext}\\shell\\RaRix.{verb}"));
            let words = HSTRING::from(words);
            // SAFETY: NUL-terminated strings, alive for the calls; the size counts the NUL
            unsafe {
                if RegGetValueW(HKEY_CURRENT_USER, &key, w!("MUIVerb"), RRF_RT_REG_SZ, None, None, None).is_ok() {
                    let _ = RegSetKeyValueW(HKEY_CURRENT_USER, &key, w!("MUIVerb"), REG_SZ.0, Some(words.as_ptr().cast()), (words.len() as u32 + 1) * 2);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_from_many_threads() {
        let d = std::env::temp_dir().join(format!("rarix-settings-{}", std::process::id()));
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| (0..20).for_each(|_| save(&d, Settings::default()).unwrap()));
            }
        });
        assert_eq!(load(&d), Settings::default());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn others_can_read_the_language() {
        let text = |s: &Settings| serde_json::to_string(s).unwrap();
        assert_eq!(text(&Settings::default()), r#"{"language":"en","theme":null}"#);
        let s = Settings { language: Language::Arabic, theme: Some(Theme::Dark) };
        assert_eq!(text(&s), r#"{"language":"ar","theme":"dark"}"#);
        assert_eq!(serde_json::from_str::<Settings>(&text(&s)).unwrap(), s);
    }
}
