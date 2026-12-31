//! Folders where the Store's RaRix can't put files for anyone else.
//!
//! What a Store app writes under AppData, Windows keeps in a private copy: no other program sees
//! it, and it goes with the app. Turning that off takes a capability the Store did not grant, so
//! such a folder is refused instead of losing files in it.

use std::path::{Path, PathBuf};

use crate::Result;
use crate::error::Failure;

/// `privateFolder` where other programs would not see what is written in `dir`.
pub fn refuse(dir: &Path) -> Result<()> {
    if from_store() && within(dir, &roots()) { Err(Failure::code("privateFolder")) } else { Ok(()) }
}

/// AppData's folders.
fn roots() -> Vec<PathBuf> {
    let var = |n| std::env::var_os(n).map(PathBuf::from).filter(|p| p.is_absolute());
    let local = var("LOCALAPPDATA");
    let low = local.as_deref().and_then(Path::parent).map(|p| p.join("LocalLow"));
    [local, low, var("APPDATA")].into_iter().flatten().collect()
}

fn within(dir: &Path, roots: &[PathBuf]) -> bool {
    let parts = |p: &Path| real(p).components().map(|c| c.as_os_str().to_string_lossy().to_lowercase()).collect::<Vec<_>>();
    let dir = parts(dir);
    roots.iter().any(|r| dir.starts_with(&parts(r)))
}

/// Where a path leads, past links and short names; its end may not be there yet.
fn real(p: &Path) -> PathBuf {
    let p = std::path::absolute(p).unwrap_or_else(|_| p.into());
    for there in p.ancestors() {
        if let (Ok(full), Ok(rest)) = (there.canonicalize(), p.strip_prefix(there)) {
            return full.join(rest);
        }
    }
    p
}

/// Whether this is the Store's package. The installer's has another name, and writes everywhere.
#[cfg(windows)]
fn from_store() -> bool {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFamilyName;
    use windows::core::PWSTR;
    let mut name = [0u16; 128]; // a family name has 64 at most
    let mut len = name.len() as u32;
    // SAFETY: `len` is the room in `name`
    let got = unsafe { GetCurrentPackageFamilyName(&mut len, Some(PWSTR(name.as_mut_ptr()))) };
    got == ERROR_SUCCESS && String::from_utf16_lossy(&name).starts_with("SamtSoftware.RaRix_")
}

#[cfg(not(windows))]
fn from_store() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inside_a_folder() {
        let d = std::env::temp_dir().join(format!("rarix-private-{}", std::process::id()));
        let (data, other) = (d.join("AppData"), d.join("AppData 2"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let roots = [data.clone()];
        for inside in [data.clone(), data.join("not there/yet"), other.join("../AppData/x")] {
            assert!(within(&inside, &roots), "{inside:?}");
        }
        for outside in [d.clone(), other.join("x"), data.join("../x")] {
            assert!(!within(&outside, &roots), "{outside:?}");
        }
        #[cfg(windows)]
        assert!(within(&d.join("APPDATA/x"), &roots));
        // not in a package here: nothing is refused
        assert!(refuse(&data).is_ok());
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn app_data() {
        let roots = roots();
        assert_eq!(roots.len(), 3);
        assert!(within(&std::env::temp_dir(), &roots) || std::env::var_os("LOCALAPPDATA").is_none_or(|l| !std::env::temp_dir().starts_with(l)));
    }

    /// The name looked for is the one in the package.
    #[test]
    fn same_name_as_the_package() {
        assert!(include_str!("../windows/store/AppxManifest.xml").contains("<Identity Name=\"SamtSoftware.RaRix\""));
    }
}
