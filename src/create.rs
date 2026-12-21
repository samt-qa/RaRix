//! Creating archives: ZIP and 7z. (Never RAR: its licence forbids it.)
//!
//! What goes in is listed first, on one thread; then the files are read and compressed in
//! parallel, and written in order. The archive grows under a temporary name next to its place and
//! gets its own name only once it is complete.
//!
//! ```no_run
//! use rarchive::create::{Creator, Format, Level};
//!
//! # fn main() -> rarchive::Result<()> {
//! let report = Creator::new(Format::Zip).input("photos").input("notes.txt").level(Level::Best).run("backup.zip")?;
//! for (item, why) in report.failures() {
//!     eprintln!("left out: {}: {why}", item.path.display());
//! }
//! # Ok(())
//! # }
//! ```

mod pipeline;
mod sevenz;
mod zip;

use std::collections::HashSet;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::SystemTime;

use crate::cpu::Priority;
use crate::error::{Error, Result};
use crate::extract::{Progress, Temp};
use pipeline::Job;

/// The kind of archive to write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Format {
    /// Deflate, which everything opens; with a password, WinZip AES-256.
    Zip,
    /// LZMA2: smaller and slower; with a password, AES-256.
    SevenZ,
}

impl Format {
    /// The format that `path`'s extension stands for.
    pub fn of(path: impl AsRef<Path>) -> Option<Format> {
        let x = path.as_ref().extension()?.to_str()?;
        [("zip", Format::Zip), ("7z", Format::SevenZ)].into_iter().find(|(n, _)| x.eq_ignore_ascii_case(n)).map(|(_, f)| f)
    }
}

/// How hard to compress.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Level {
    /// Not at all.
    Store,
    Fast,
    #[default]
    Normal,
    Best,
}

/// What became of a file or folder.
#[derive(Debug)]
#[non_exhaustive]
pub enum Outcome {
    Added,
    /// A symbolic link or junction: neither followed nor stored.
    Link,
    /// The work was cancelled, and there is no archive.
    Cancelled,
    /// It couldn't be read (of a folder: nor could what is in it).
    Failed(Error),
}

/// One file or folder found.
#[derive(Debug)]
#[non_exhaustive]
pub struct Item {
    pub path: PathBuf,
    /// Its name in the archive, with `/` between folders.
    pub name: String,
    pub is_dir: bool,
    pub outcome: Outcome,
}

/// The result: one item per file and folder found.
#[derive(Debug)]
#[non_exhaustive]
pub struct Report {
    pub items: Vec<Item>,
    pub cancelled: bool,
    /// Size of the archive. `None` when there is none: cancelled, or nothing could be added.
    pub size: Option<u64>,
}

impl Report {
    /// Files added.
    pub fn added(&self) -> usize {
        self.items.iter().filter(|i| !i.is_dir && matches!(i.outcome, Outcome::Added)).count()
    }

    pub fn failures(&self) -> impl Iterator<Item = (&Item, &Error)> {
        self.items.iter().filter_map(|i| match &i.outcome {
            Outcome::Failed(e) => Some((i, e)),
            _ => None,
        })
    }
}

type Notify<'a> = Box<dyn Fn(Progress<'_>) + Sync + 'a>;

/// Creates an archive: see the [module](self).
pub struct Creator<'a> {
    format: Format,
    inputs: Vec<PathBuf>,
    level: Level,
    password: Option<String>,
    encrypt_names: bool,
    replace: bool,
    threads: usize,
    priority: Priority,
    memory_budget: Option<u64>,
    progress: Option<Notify<'a>>,
    cancel: Option<&'a AtomicBool>,
}

impl<'a> Creator<'a> {
    pub fn new(format: Format) -> Self {
        Creator {
            format,
            inputs: Vec::new(),
            level: Level::Normal,
            password: None,
            encrypt_names: false,
            replace: false,
            threads: crate::cpu::threads(),
            priority: Priority::Low,
            memory_budget: None,
            progress: None,
            cancel: None,
        }
    }

    /// Adds a file, or a folder with all that is in it, under its own name.
    pub fn input(mut self, path: impl Into<PathBuf>) -> Self {
        self.inputs.push(path.into());
        self
    }

    pub fn level(mut self, l: Level) -> Self {
        self.level = l;
        self
    }

    /// Encrypts the files' content.
    pub fn password(mut self, p: impl Into<String>) -> Self {
        self.password = Some(p.into());
        self
    }

    /// Encrypts the names too, which only 7z can.
    pub fn encrypt_names(mut self, yes: bool) -> Self {
        self.encrypt_names = yes;
        self
    }

    /// Allows an existing file to be replaced, once the archive is complete. Without it,
    /// [`run`](Self::run) fails when the file is there.
    pub fn replace(mut self, yes: bool) -> Self {
        self.replace = yes;
        self
    }

    /// Worker threads (every hardware thread unless set). Fewer run when the memory budget
    /// doesn't allow for them.
    pub fn threads(mut self, n: usize) -> Self {
        self.threads = n;
        self
    }

    /// How the worker threads compete for the processor ([`Priority::Low`] unless set).
    pub fn priority(mut self, p: Priority) -> Self {
        self.priority = p;
        self
    }

    /// Roughly the memory to use at most ([`memory_budget`](crate::memory_budget) unless set). One
    /// thread always runs: 7z at [`Level::Best`] takes about 900 MB for it, and [`Level::Normal`] 150.
    pub fn memory_budget(mut self, bytes: u64) -> Self {
        self.memory_budget = Some(bytes);
        self
    }

    /// Called from the worker threads as data is compressed, often: keep it short.
    pub fn progress(mut self, f: impl Fn(Progress<'_>) + Sync + 'a) -> Self {
        self.progress = Some(Box::new(f));
        self
    }

    /// Setting `flag` stops the work and leaves nothing behind.
    pub fn cancel(mut self, flag: &'a AtomicBool) -> Self {
        self.cancel = Some(flag);
        self
    }

    /// Writes the archive to `target`. What can't be read is left out and in the report; an `Err`
    /// means that there is no archive: a full disk, an existing file. A `target` inside one of the
    /// folders added isn't added to itself.
    pub fn run(self, target: impl AsRef<Path>) -> Result<Report> {
        let target = std::path::absolute(target)?;
        self.check(&target)?;
        let cancelled = || self.cancel.is_some_and(|c| c.load(Relaxed));
        let mut list = List { target: own_name(&target)?, cancelled: &cancelled, sources: Vec::new(), items: Vec::new(), dirs: HashSet::new(), files: HashSet::new() };
        let mut seen = HashSet::new();
        for p in &self.inputs {
            let p = std::path::absolute(p)?;
            if seen.insert(p.clone()) {
                list.add(p);
            }
        }
        let List { sources, mut items, .. } = list;
        let job = Job::new(&sources, self.progress.as_deref(), self.cancel);
        let mut temp = Temp::new(&target)?;
        let file = temp.file.take().expect("a new file");
        let budget = self.memory_budget.unwrap_or_else(crate::cpu::memory_budget);
        let run = pipeline::Run { job: &job, threads: self.threads.max(1), budget, priority: self.priority };
        let written = match self.format {
            Format::Zip => zip::write(&run, file, self.level, self.password.as_deref()),
            Format::SevenZ => sevenz::write(&run, file, self.level, self.password.as_deref(), self.encrypt_names),
        };
        let mut size = None;
        if !cancelled() {
            if let Some(file) = written? {
                size = Some(file.metadata()?.len());
                if self.replace {
                    // the old file must not be gone before the new one is really there
                    file.sync_all()?;
                }
                drop(file);
                if !self.replace && target.symlink_metadata().is_ok() {
                    return Err(exists());
                }
                std::fs::rename(&temp.path, &target)?;
                temp.path = PathBuf::new(); // keep it
            }
        }
        let cancelled = size.is_none() && cancelled();
        let mut outcomes = job.into_outcomes();
        for (s, o) in sources.iter().zip(&mut outcomes) {
            items[s.item].outcome = match o.take() {
                Some(Outcome::Failed(e)) => Outcome::Failed(e),
                _ if cancelled => Outcome::Cancelled,
                Some(o) => o,
                None => Outcome::Failed(Error::Corrupt("not written")),
            };
        }
        Ok(Report { items, cancelled, size })
    }

    /// What can be refused before any work.
    fn check(&self, target: &Path) -> Result<()> {
        let bad = |why| Err(Error::Io(io::Error::new(ErrorKind::InvalidInput, why)));
        if self.inputs.is_empty() {
            return bad("nothing to add");
        }
        if self.password.as_deref() == Some("") {
            return bad("the password is empty");
        }
        if self.encrypt_names && self.password.is_none() {
            return Err(Error::NeedPassword);
        }
        if self.encrypt_names && self.format == Format::Zip {
            return Err(Error::Unsupported("encrypted names in a ZIP archive"));
        }
        match target.symlink_metadata() {
            Ok(m) if !self.replace || m.is_dir() => Err(exists()),
            _ => Ok(()),
        }
    }
}

fn exists() -> Error {
    Error::Io(ErrorKind::AlreadyExists.into())
}

/// The folder `target` is in, by its one true path, and its name to compare by.
fn own_name(target: &Path) -> Result<(PathBuf, String)> {
    let (Some(dir), Some(name)) = (target.parent(), target.file_name()) else {
        return Err(Error::Io(ErrorKind::InvalidInput.into()));
    };
    Ok((dir.canonicalize()?, crate::extract::key(Path::new(name))))
}

/// A file or folder to add.
struct Source {
    path: PathBuf,
    name: String,
    is_dir: bool,
    /// As listed: it may have changed by the time the file is read.
    size: u64,
    mtime: Option<SystemTime>,
    /// Windows attributes, or the Unix mode in the upper half.
    attributes: u32,
    /// Its place in the report.
    item: usize,
}

/// Collects what goes into the archive.
struct List<'a> {
    target: (PathBuf, String),
    cancelled: &'a dyn Fn() -> bool,
    sources: Vec<Source>,
    items: Vec<Item>,
    dirs: HashSet<String>,
    files: HashSet<String>,
}

impl List<'_> {
    /// Adds `root` (absolute) and what is in it. A drive's root has no name: its content goes to
    /// the top.
    fn add(&mut self, root: PathBuf) {
        let (name, meta) = (root.file_name().map(|n| n.to_os_string()), root.symlink_metadata());
        let mut todo = vec![(root, String::new(), name, meta)];
        while let Some((path, parent, os_name, meta)) = todo.pop() {
            if (self.cancelled)() {
                return;
            }
            let mut name = parent;
            if let Some(n) = &os_name {
                if !name.is_empty() {
                    name.push('/');
                }
                name.push_str(&n.to_string_lossy());
            }
            let is_dir = meta.as_ref().is_ok_and(|m| m.is_dir());
            let outcome = match meta {
                // the archive itself, when it is being replaced
                Ok(m) if m.is_file() && self.is_target(&path) => continue,
                Ok(m) if m.is_symlink() => Outcome::Link,
                Ok(m) => match self.check(&name, os_name.as_deref(), &m).and_then(|()| if is_dir { children(&path) } else { Ok(Vec::new()) }) {
                    Ok(inside) => {
                        // last first: the stack turns it around
                        todo.extend(inside.into_iter().rev().map(|(n, m)| (path.join(&n), name.clone(), Some(n), m)));
                        let new = if is_dir { os_name.is_some() && self.dirs.insert(name.clone()) } else { self.files.insert(name.clone()) };
                        if !new {
                            continue; // two folders of one name become one
                        }
                        let size = if is_dir { 0 } else { m.len() };
                        self.sources.push(Source { path: path.clone(), name: name.clone(), is_dir, size, mtime: m.modified().ok(), attributes: attributes(&m), item: self.items.len() });
                        Outcome::Added
                    }
                    Err(e) => Outcome::Failed(e),
                },
                Err(e) => Outcome::Failed(Error::Io(e)),
            };
            self.items.push(Item { path, name, is_dir, outcome });
        }
    }

    fn is_target(&self, path: &Path) -> bool {
        path.file_name().is_some_and(|n| crate::extract::key(Path::new(n)) == self.target.1)
            && path.parent().and_then(|p| p.canonicalize().ok()).is_some_and(|p| p == self.target.0)
    }

    /// Whether something of this name and kind can go in.
    fn check(&self, name: &str, os_name: Option<&std::ffi::OsStr>, m: &std::fs::Metadata) -> Result<()> {
        if !m.is_file() && !m.is_dir() {
            // reading a pipe or a device could wait for ever
            return Err(Error::Io(io::Error::new(ErrorKind::InvalidInput, "neither a file nor a folder")));
        }
        // on Unix a backslash can be part of a name, but readers take it for a separator
        if os_name.is_some_and(|n| n.to_str().is_none_or(|n| n.contains('\\'))) {
            return Err(Error::Io(io::Error::new(ErrorKind::InvalidInput, "the name can't be stored in an archive")));
        }
        // ZIP counts a name's bytes in 16 bits, the final slash of a folder included
        if name.len() >= 0xFFFF {
            return Err(Error::Io(io::Error::new(ErrorKind::InvalidInput, "the name is too long")));
        }
        if self.files.contains(name) || m.is_file() && self.dirs.contains(name) {
            return Err(Error::Io(io::Error::new(ErrorKind::AlreadyExists, "something else of this name is already in the archive")));
        }
        Ok(())
    }
}

type Child = (std::ffi::OsString, io::Result<std::fs::Metadata>);

/// What is in a folder, by name, so that the same folder always gives the same archive.
fn children(dir: &Path) -> Result<Vec<Child>> {
    let list = || std::fs::read_dir(dir)?.map(|e| e.map(|e| (e.file_name(), e.metadata()))).collect::<io::Result<Vec<Child>>>();
    let mut v = list().map_err(Error::Io)?;
    v.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok(v)
}

#[cfg(windows)]
fn attributes(m: &std::fs::Metadata) -> u32 {
    use std::os::windows::fs::MetadataExt;
    // read-only, hidden, system, folder, archive: the rest is the file system's own business
    m.file_attributes() & 0x37
}

#[cfg(unix)]
fn attributes(m: &std::fs::Metadata) -> u32 {
    use std::os::unix::fs::MetadataExt;
    m.mode() << 16 | if m.is_dir() { 0x10 } else { 0 }
}

#[cfg(not(any(windows, unix)))]
fn attributes(m: &std::fs::Metadata) -> u32 {
    if m.is_dir() { 0x10 } else { 0 }
}

/// Random bytes from the operating system, for salts and initialization vectors.
#[cfg(windows)]
fn random<const N: usize>() -> io::Result<[u8; N]> {
    #[link(name = "bcrypt")]
    unsafe extern "system" {
        fn BCryptGenRandom(algorithm: *mut u8, buffer: *mut u8, len: u32, flags: u32) -> i32;
    }
    const USE_SYSTEM_PREFERRED_RNG: u32 = 2;
    let mut b = [0u8; N];
    // SAFETY: a buffer of the length given; no algorithm handle is needed with this flag
    let status = unsafe { BCryptGenRandom(std::ptr::null_mut(), b.as_mut_ptr(), N as u32, USE_SYSTEM_PREFERRED_RNG) };
    if status < 0 { Err(io::Error::other("the system gives no random numbers")) } else { Ok(b) }
}

#[cfg(not(windows))]
fn random<const N: usize>() -> io::Result<[u8; N]> {
    let mut b = [0u8; N];
    io::Read::read_exact(&mut std::fs::File::open("/dev/urandom")?, &mut b)?;
    Ok(b)
}

/// Windows FILETIME: 100 ns ticks since 1601.
fn to_filetime(t: SystemTime) -> u64 {
    const UNIX_OFFSET: u64 = 116_444_736_000_000_000;
    let ticks = |d: std::time::Duration| u64::try_from(d.as_nanos() / 100).unwrap_or(u64::MAX);
    match t.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(d) => UNIX_OFFSET.saturating_add(ticks(d)),
        Err(e) => UNIX_OFFSET.saturating_sub(ticks(e.duration())),
    }
}
