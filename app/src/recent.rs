//! The archives opened last, kept in the app's own data folder (`data` here).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::error::Failure;

const KEEP: usize = 6;

#[derive(Clone, Serialize, Deserialize)]
pub struct Recent {
    path: PathBuf,
    size: u64,
}

fn file(data: &Path) -> PathBuf {
    data.join("recent.json")
}

fn load(data: &Path) -> Vec<Recent> {
    let read = || serde_json::from_slice(&std::fs::read(file(data)).ok()?).ok();
    read().unwrap_or_default()
}

/// Those that are still there.
pub fn list(data: &Path) -> Vec<Recent> {
    load(data).into_iter().filter(|r| r.path.is_file()).collect()
}

/// Puts `path` first. The list is a convenience: failing to keep it is no reason to bother anyone.
pub fn add(data: &Path, path: &Path, size: u64) {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock();
    let mut l = load(data);
    l.retain(|r| r.path != path);
    l.insert(0, Recent { path: path.to_path_buf(), size });
    l.truncate(KEEP);
    let write = || {
        let f = file(data);
        std::fs::create_dir_all(f.parent()?).ok()?;
        // whole or not at all: another window may be reading it
        let tmp = f.with_extension(format!("{}.tmp", std::process::id()));
        std::fs::write(&tmp, serde_json::to_vec(&l).ok()?).ok()?;
        std::fs::rename(&tmp, f).ok()
    };
    let _: Option<()> = write();
}

pub fn clear(data: &Path) -> Result<(), Failure> {
    match std::fs::remove_file(file(data)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(rarchive::Error::from(e).into()),
        _ => Ok(()),
    }
}
