//! Making an archive, for the window and for Explorer's menu.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use rarchive::Priority;
use rarchive::create::{Creator, Format, Level, Outcome};
use serde::Serialize;

use crate::error::Failure;
use crate::{Failed, Group, Result, Step, paced, private};

/// How to make it. Whatever is not asked for keeps its default: a normal ZIP without a password.
#[derive(Default)]
pub struct Options {
    pub level: Level,
    pub password: Option<String>,
    /// Only 7z can.
    pub hide_names: bool,
    pub replace: bool,
}

#[derive(Default, Serialize)]
pub struct Made {
    pub cancelled: bool,
    pub added: usize,
    /// Files that were to be added.
    pub files: usize,
    /// Size of the archive; `None` when there is none.
    pub size: Option<u64>,
    /// Size of the files before.
    pub before: u64,
    pub failed: Group<Failed>,
    pub links: Group<String>,
}

/// Makes the archive `target`, of the format its extension stands for.
pub fn run(inputs: &[PathBuf], target: &Path, o: Options, cancel: &AtomicBool, step: impl Fn(Step) + Sync) -> Result<Made> {
    let format = Format::of(target).ok_or_else(|| Failure::code("unsupported"))?;
    private::refuse(target.parent().unwrap_or(target))?;
    let before = AtomicU64::new(0);
    let paced = paced(step);
    let mut c = Creator::new(format).level(o.level).encrypt_names(o.hide_names).replace(o.replace);
    c = c.priority(Priority::Normal).cancel(cancel).progress(|p| {
        before.store(p.total_bytes, Relaxed);
        paced(p);
    });
    if let Some(p) = o.password {
        c = c.password(p);
    }
    let report = inputs.iter().fold(c, |c, p| c.input(p)).run(target)?;
    let files = report.items.iter().filter(|i| !i.is_dir && !matches!(i.outcome, Outcome::Link)).count();
    let mut m = Made { cancelled: report.cancelled, added: report.added(), files, size: report.size, before: before.into_inner(), ..Made::default() };
    for i in report.items {
        match i.outcome {
            Outcome::Link => m.links.push(|| i.name),
            Outcome::Failed(e) => m.failed.push(|| Failed { name: i.name, why: e.into() }),
            _ => {}
        }
    }
    Ok(m)
}

/// Where an archive of `inputs` goes and its name, without an extension: next to them, named
/// after the only one or after the folder they are in, and not the name of an archive there.
pub fn suggest(inputs: &[PathBuf]) -> (PathBuf, String) {
    let first = inputs.first().map(PathBuf::as_path).unwrap_or(Path::new(""));
    let dir = first.parent().unwrap_or(first);
    let named = match inputs {
        [one] if one.is_dir() => one.file_name(),
        [one] => one.file_stem(),
        _ => dir.file_name(),
    };
    let name = named.map(|n| n.to_string_lossy().trim_end_matches(['.', ' ']).to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Archive".into());
    let taken = |n: &str| ["zip", "7z"].iter().any(|x| dir.join(format!("{n}.{x}")).symlink_metadata().is_ok());
    let free = std::iter::once(name.clone()).chain((2..).map(|i| format!("{name} ({i})"))).find(|n| !taken(n)).unwrap_or(name);
    (dir.to_path_buf(), free)
}

/// Whether Windows takes `name` for a file.
pub fn valid(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let numbered = |p: &str| stem.strip_prefix(p).is_some_and(|n| n.chars().count() == 1 && n.contains(|c: char| c.is_ascii_digit() || "¹²³".contains(c)));
    let device = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || numbered("COM") || numbered("LPT");
    !name.trim().is_empty() && !device && name.encode_utf16().count() <= 240 && !name.contains(|c: char| c < ' ' || "\\/:*?\"<>|".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for ok in ["a", "تقرير 2026", "a.b", "console", "COM10", ".x"] {
            assert!(valid(ok), "{ok}");
        }
        for bad in ["", "  ", "a/b", "a\\b", "c:x", "a?", "nul", "Con.x", "COM1", "a\u{1}"] {
            assert!(!valid(bad), "{bad}");
        }
    }

    #[test]
    fn made_next_to_what_goes_in() {
        let d = std::env::temp_dir().join(format!("rarix-create-{}", std::process::id()));
        let sub = d.join("صور 1.2");
        std::fs::create_dir_all(&sub).unwrap();
        let (a, b) = (d.join("a.txt"), d.join("b.txt"));
        std::fs::write(&a, vec![b'x'; 5000]).unwrap();
        std::fs::write(&b, "b").unwrap();
        assert_eq!(suggest(std::slice::from_ref(&sub)), (d.clone(), "صور 1.2".into()));
        assert_eq!(suggest(&[a.clone(), b.clone()]).1, d.file_name().unwrap().to_string_lossy());
        assert_eq!(suggest(&[PathBuf::from("C:\\")]).1, "Archive");
        let one = [a.clone()];
        assert_eq!(suggest(&one), (d.clone(), "a".into()));

        let made = run(&[a, b, d.join("gone")], &d.join("a.zip"), Options::default(), &AtomicBool::new(false), |_| {}).unwrap();
        assert_eq!((made.added, made.files, made.before, made.failed.count), (2, 3, 5001, 1));
        assert_eq!(made.failed.items[0].why.code, "notFound");
        assert_eq!(suggest(&one).1, "a (2)");
        let again = run(&one, &d.join("a.zip"), Options::default(), &AtomicBool::new(false), |_| {});
        assert_eq!(again.err().unwrap().code, "exists");
        std::fs::remove_dir_all(d).unwrap();
    }
}
