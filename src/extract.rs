//! Extraction to disk. Everything about where members go is decided up front, on one thread
//! (safe names, name clashes, existing files); then the members decode in parallel. A file shows
//! up under its final name only after its checksum was verified, and one bad member doesn't keep
//! the others from being extracted.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::SystemTime;

use crate::archive::{Archive, Entry, Sink};
use crate::error::{Error, Result};
use crate::limits::total;

/// Members up to this size are held in memory until they are verified, then written in one go.
const IN_MEMORY: u64 = 1 << 20;

/// What to do when a file to extract is already there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum OnConflict {
    /// Keep the existing file.
    #[default]
    Skip,
    /// Replace it, once the new one is complete and verified.
    Replace,
    /// Keep both: the new one becomes `name (2).ext`.
    Rename,
}

/// How far an extraction is. Failed members never count, so the end may stay below the totals.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct Progress<'a> {
    /// The member the news is about; others may be decoding at the same time.
    pub name: &'a str,
    pub bytes: u64,
    pub total_bytes: u64,
    pub files: usize,
    pub total_files: usize,
}

/// What became of a member.
#[derive(Debug)]
#[non_exhaustive]
pub enum Outcome {
    Extracted,
    /// The file was already there ([`OnConflict::Skip`]).
    Exists,
    /// A symbolic link, junction or hard link: never created, as links can lead later members
    /// out of the destination.
    Link,
    /// The extraction was cancelled first.
    Cancelled,
    Failed(Error),
}

/// One selected member's result.
#[derive(Debug)]
#[non_exhaustive]
pub struct Item {
    /// Index in [`Archive::entries`]. Their number for the archive itself, which comes last, as
    /// failed, when everything was wanted and there is [damage](Archive::damage) behind them.
    pub index: usize,
    pub name: String,
    pub is_dir: bool,
    /// Where it goes; `None` when its name leads out of the destination.
    pub path: Option<PathBuf>,
    /// The name on disk differs from the one in the archive (not allowed there, or taken).
    pub renamed: bool,
    pub outcome: Outcome,
}

/// The result of an extraction: one item per selected member, in archive order.
#[derive(Debug)]
#[non_exhaustive]
pub struct Report {
    pub items: Vec<Item>,
    pub cancelled: bool,
}

impl Report {
    /// Files extracted.
    pub fn extracted(&self) -> usize {
        self.items.iter().filter(|i| !i.is_dir && matches!(i.outcome, Outcome::Extracted)).count()
    }

    pub fn failures(&self) -> impl Iterator<Item = (&Item, &Error)> {
        self.items.iter().filter_map(|i| match &i.outcome {
            Outcome::Failed(e) => Some((i, e)),
            _ => None,
        })
    }
}

type Select<'a> = Box<dyn Fn(&Entry) -> bool + 'a>;
type Ask<'a> = Box<dyn FnMut(&Entry, &Path) -> OnConflict + 'a>;
type Notify<'a> = Box<dyn Fn(Progress<'_>) + Sync + 'a>;

/// Extracts an archive into a folder: see [`Archive::extractor`].
pub struct Extractor<'a> {
    archive: &'a Archive,
    threads: usize,
    select: Option<Select<'a>>,
    ask: Ask<'a>,
    progress: Option<Notify<'a>>,
    cancel: Option<&'a AtomicBool>,
}

impl Archive {
    /// Extraction to disk:
    ///
    /// ```no_run
    /// # fn main() -> rarchive::Result<()> {
    /// let archive = rarchive::Archive::open("photos.rar")?;
    /// let report = archive.extractor().on_conflict(rarchive::OnConflict::Rename).run("out")?;
    /// for (item, why) in report.failures() {
    ///     eprintln!("{}: {why}", item.name);
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn extractor(&self) -> Extractor<'_> {
        Extractor {
            archive: self,
            threads: crate::cpu::threads(),
            select: None,
            ask: Box::new(|_, _| OnConflict::Skip),
            progress: None,
            cancel: None,
        }
    }
}

impl<'a> Extractor<'a> {
    /// Worker threads (every hardware thread unless set).
    pub fn threads(mut self, n: usize) -> Self {
        self.threads = n;
        self
    }

    /// Extracts only the members `f` returns true for.
    pub fn select(mut self, f: impl Fn(&Entry) -> bool + 'a) -> Self {
        self.select = Some(Box::new(f));
        self
    }

    /// What to do about files that are already there ([`OnConflict::Skip`] unless set).
    pub fn on_conflict(self, c: OnConflict) -> Self {
        self.ask(move |_, _| c)
    }

    /// Decides file by file. Called with the member and the existing path, on the calling thread
    /// and before anything is written.
    pub fn ask(mut self, f: impl FnMut(&Entry, &Path) -> OnConflict + 'a) -> Self {
        self.ask = Box::new(f);
        self
    }

    /// Called from the worker threads as data is produced, often: keep it short.
    pub fn progress(mut self, f: impl Fn(Progress<'_>) + Sync + 'a) -> Self {
        self.progress = Some(Box::new(f));
        self
    }

    /// Setting `flag` stops the extraction. Files finished by then stay, others leave no trace.
    pub fn cancel(mut self, flag: &'a AtomicBool) -> Self {
        self.cancel = Some(flag);
        self
    }

    /// The files in `dest` that the selected members would meet, in archive order, for asking about
    /// them all at once before [`run`](Self::run). Nothing is written.
    pub fn existing(&self, dest: impl AsRef<Path>) -> Result<Vec<PathBuf>> {
        let dest = std::path::absolute(dest)?;
        let mut seen = HashSet::new();
        let wanted = self.archive.entries().iter().filter(|e| !e.is_dir && !e.is_link && self.select.as_ref().is_none_or(|f| f(e)));
        let paths = wanted.filter(|e| self.archive.unsupported_member(e).is_none()).filter_map(|e| safe_path(&e.name));
        // of two members with one name only the first takes it
        Ok(paths.filter(|s| seen.insert(key(&s.path))).map(|s| dest.join(s.path)).filter(|p| p.symlink_metadata().is_ok()).collect())
    }

    /// Extracts into `dest` (created when missing). Trouble with single members is in the report;
    /// an `Err` means that the whole extraction stopped: a missing or wrong password, an unusable
    /// destination, a full disk.
    pub fn run(mut self, dest: impl AsRef<Path>) -> Result<Report> {
        let ar = self.archive;
        let select = self.select.take();
        let wanted: Vec<bool> = ar.entries().iter().map(|e| select.as_ref().is_none_or(|f| f(e))).collect();
        if ar.entries().iter().zip(&wanted).any(|(e, w)| *w && e.encrypted) {
            ar.verify_password()?;
        }
        // absolute, so that the standard library can lift the Windows path length limit
        let dest = std::path::absolute(dest)?;
        std::fs::create_dir_all(&dest)?;
        let Plan { mut items, todo, dirs } = self.plan(&dest, &wanted);

        let files = || todo.iter().enumerate().filter(|(_, t)| t.is_some()).map(|(i, _)| i);
        let job = Job {
            entries: ar.entries(),
            outcomes: Mutex::new(todo.iter().map(|_| None).collect()),
            zone: zone_of(ar.files()),
            place: Mutex::new(()),
            bytes: AtomicU64::new(0),
            files: AtomicUsize::new(0),
            total_bytes: total(files().map(|i| ar.entries()[i].size)),
            total_files: files().count(),
            progress: self.progress.as_deref(),
            cancel: self.cancel,
            todo: &todo,
        };
        // better now than with the disk full
        let sure = total(files().map(|i| &ar.entries()[i]).filter(|e| !e.size_is_estimate).map(|e| e.size));
        if free_space(&dest).is_some_and(|free| sure > free) {
            return Err(io::Error::new(ErrorKind::StorageFull, "not enough free space in the destination").into());
        }
        let chains: Vec<_> = ar.chains().into_iter().filter(|c| todo[c.clone()].iter().any(Option::is_some)).collect();
        let res = ar.run_chains(self.threads, chains, || DiskSink { job: &job, current: None }, |c, e| job.group_failed(c, e), || job.cancelled());
        let cancelled = job.cancelled();
        if !cancelled {
            res?;
        }
        let mut outcomes = job.outcomes.into_inner().unwrap();
        for it in items.iter_mut().filter(|it| todo[it.index].is_some()) {
            it.outcome = match outcomes[it.index].take() {
                Some(o) => o,
                None if cancelled => Outcome::Cancelled,
                None => Outcome::Failed(Error::Corrupt("no data for this member")),
            };
        }
        let told = items.iter().any(|it| matches!(it.outcome, Outcome::Failed(Error::Corrupt(_))));
        if let Some(why) = ar.damage().filter(|_| !cancelled && !told && wanted.iter().all(|w| *w)) {
            let name = ar.files()[0].file_name().unwrap_or_default().to_string_lossy().into_owned();
            items.push(Item { index: wanted.len(), name, is_dir: false, path: None, renamed: false, outcome: Outcome::Failed(why) });
        }
        // last: files created inside change a folder's time
        for (dir, time) in &dirs {
            set_dir_time(dir, *time);
        }
        Ok(Report { items, cancelled })
    }

    /// Decides where every wanted member goes, and creates the folders.
    fn plan(&mut self, dest: &Path, wanted: &[bool]) -> Plan {
        let entries = self.archive.entries();
        let members = || entries.iter().enumerate().filter(|(i, _)| wanted[*i]);
        let rel: Vec<Option<Safe>> = entries.iter().zip(wanted).map(|(e, w)| if *w { safe_path(&e.name) } else { None }).collect();
        // folders first, named or implied: a file can't take the name of one
        let mut taken = HashSet::new();
        for (i, e) in members() {
            let Some(r) = &rel[i] else { continue };
            let skip = usize::from(!e.is_dir);
            taken.extend(r.path.ancestors().skip(skip).filter(|p| !p.as_os_str().is_empty()).map(key));
        }
        let mut plan = Plan { items: Vec::new(), todo: entries.iter().map(|_| None).collect(), dirs: Vec::new() };
        let mut made = HashSet::new();
        for (i, e) in members() {
            let mut item = Item { index: i, name: e.name.clone(), is_dir: e.is_dir, path: None, renamed: false, outcome: Outcome::Extracted };
            let Some(Safe { path: r, changed }) = &rel[i] else {
                // "./" is the destination itself
                if !(e.is_dir && e.name.split(['/', '\\']).all(|p| p.is_empty() || p == ".")) {
                    item.outcome = failed(ErrorKind::InvalidInput, "unsafe path: it leads out of the destination");
                    plan.items.push(item);
                }
                continue;
            };
            item.renamed = *changed;
            let mut path = dest.join(r);
            let dir = if e.is_dir { path.as_path() } else { path.parent().unwrap_or(dest) };
            if e.is_link {
                item.outcome = Outcome::Link;
            } else if let Some(why) = self.archive.unsupported_member(e) {
                item.outcome = Outcome::Failed(why);
            } else {
                let is_new = e.is_dir && !dir.exists();
                if !made.contains(dir) {
                    match std::fs::create_dir_all(dir) {
                        Ok(()) => drop(made.insert(dir.to_path_buf())),
                        Err(x) => item.outcome = Outcome::Failed(Error::Io(x)),
                    }
                }
                if let (true, Some(t)) = (is_new, time_of(e)) {
                    plan.dirs.push((path.clone(), t));
                }
            }
            if !e.is_dir && matches!(item.outcome, Outcome::Extracted) {
                let mut replace = false;
                // two members with one name: both are kept, whatever the choice for existing files
                let mut rename = !taken.insert(key(r));
                if !rename && path.symlink_metadata().is_ok() {
                    match (self.ask)(e, &path) {
                        OnConflict::Skip => item.outcome = Outcome::Exists,
                        OnConflict::Replace => replace = true,
                        OnConflict::Rename => rename = true,
                    }
                }
                if rename {
                    let free = (2..).map(|n| numbered(r, n)).find(|r| !taken.contains(&key(r)) && dest.join(r).symlink_metadata().is_err());
                    let r = free.expect("an unused number");
                    taken.insert(key(&r));
                    path = dest.join(r);
                    item.renamed = true;
                }
                if matches!(item.outcome, Outcome::Extracted) {
                    plan.todo[i] = Some(Target { path: path.clone(), replace });
                }
            }
            item.path = Some(path);
            plan.items.push(item);
        }
        plan
    }
}

struct Plan {
    items: Vec<Item>,
    /// By entry index: the files to extract.
    todo: Vec<Option<Target>>,
    /// New folders and their times.
    dirs: Vec<(PathBuf, SystemTime)>,
}

struct Target {
    path: PathBuf,
    replace: bool,
}

/// What the workers share.
struct Job<'a> {
    entries: &'a [Entry],
    todo: &'a [Option<Target>],
    outcomes: Mutex<Vec<Option<Outcome>>>,
    /// Mark of the web of the archive, passed on to what comes out of it.
    zone: Option<u8>,
    /// Held while a finished file moves to its name, so that two can't take the same one.
    place: Mutex<()>,
    bytes: AtomicU64,
    files: AtomicUsize,
    total_bytes: u64,
    total_files: usize,
    progress: Option<&'a (dyn Fn(Progress<'_>) + Sync + 'a)>,
    cancel: Option<&'a AtomicBool>,
}

impl Job<'_> {
    fn cancelled(&self) -> bool {
        self.cancel.is_some_and(|c| c.load(Relaxed))
    }

    /// The position of `e`, which decoding hands out from the archive's own list.
    fn index(&self, e: &Entry) -> Option<usize> {
        let at = (std::ptr::from_ref(e) as usize).checked_sub(self.entries.as_ptr() as usize)?;
        Some(at / size_of::<Entry>()).filter(|&i| self.entries.get(i).is_some_and(|x| std::ptr::eq(x, e)))
    }

    fn report(&self, i: usize, bytes: usize, files: usize) {
        let b = self.bytes.fetch_add(bytes as u64, Relaxed) + bytes as u64;
        let f = self.files.fetch_add(files, Relaxed) + files;
        if let Some(p) = self.progress {
            p(Progress { name: &self.entries[i].name, bytes: b, total_bytes: self.total_bytes.max(b), files: f, total_files: self.total_files });
        }
    }

    fn set(&self, i: usize, o: Outcome) {
        self.outcomes.lock().unwrap()[i] = Some(o);
    }

    /// A group stopped with `err`: its unfinished files are lost, the other groups go on.
    fn group_failed(&self, c: &std::ops::Range<usize>, err: Error) -> Result<()> {
        if self.cancelled() || matches!(&err, Error::Io(x) if x.kind() == ErrorKind::StorageFull) {
            return Err(err);
        }
        let mut err = Some(err);
        let mut out = self.outcomes.lock().unwrap();
        for i in c.clone().filter(|&i| self.todo[i].is_some()) {
            if out[i].is_none() {
                let e = err.take().unwrap_or(Error::Corrupt("the solid block is damaged before this member"));
                out[i] = Some(Outcome::Failed(e));
            }
        }
        Ok(())
    }
}

/// The member being written.
struct Current<'a> {
    index: usize,
    target: &'a Target,
    to: To,
}

enum To {
    /// Small and new: written once verified.
    Memory(Vec<u8>),
    Temp(Temp),
    /// Writing failed (the outcome is set): the rest of the data is dropped.
    Nowhere,
}

/// A file under a temporary name, next to where it goes. Removed unless kept.
pub(crate) struct Temp {
    pub(crate) file: Option<File>,
    pub(crate) path: PathBuf,
}

impl Temp {
    pub(crate) fn new(target: &Path) -> io::Result<Temp> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = target.with_file_name(format!("~ra{:x}-{:x}.tmp", std::process::id(), COUNT.fetch_add(1, Relaxed)));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(f) => return Ok(Temp { file: Some(f), path }),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    /// One that starts with `data`.
    fn with(target: &Path, data: &[u8]) -> io::Result<Temp> {
        let mut t = Temp::new(target)?;
        t.file.as_mut().unwrap().write_all(data)?;
        Ok(t)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        // closed first: Windows doesn't delete open files
        drop(self.file.take());
        if !self.path.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

struct DiskSink<'a> {
    job: &'a Job<'a>,
    current: Option<Current<'a>>,
}

impl DiskSink<'_> {
    /// Trouble with one file is that file's: only a full disk stops everything.
    fn file_failed(&self, i: usize, e: io::Error) -> io::Result<()> {
        if e.kind() == ErrorKind::StorageFull {
            return Err(e);
        }
        self.job.set(i, Outcome::Failed(Error::Io(e)));
        Ok(())
    }

    /// Gives the verified file its time and its name.
    fn finish(&self, c: Current, e: &Entry) -> io::Result<()> {
        let path = &c.target.path;
        let seal = |f: &File, at: &Path| {
            if let Some(z) = self.job.zone {
                write_zone(at, z);
            }
            if let Some(t) = time_of(e) {
                let _ = f.set_modified(t); // a time the file system can't hold
            }
        };
        match c.to {
            To::Nowhere => Ok(()),
            To::Memory(data) => {
                // never over a file that appeared in the meantime
                let f = OpenOptions::new().write(true).create_new(true).open(path)?;
                let mut t = Temp { file: Some(f), path: path.clone() };
                let f = t.file.as_mut().unwrap();
                f.write_all(&data)?;
                seal(f, path);
                t.path = PathBuf::new(); // keep it
                Ok(())
            }
            To::Temp(mut t) => {
                seal(t.file.as_ref().unwrap(), &t.path);
                drop(t.file.take());
                let _one = self.job.place.lock().unwrap();
                if !c.target.replace && path.symlink_metadata().is_ok() {
                    return Err(ErrorKind::AlreadyExists.into());
                }
                std::fs::rename(&t.path, path)?;
                t.path = PathBuf::new();
                Ok(())
            }
        }
    }
}

impl Sink for DiskSink<'_> {
    fn begin(&mut self, e: &Entry) -> io::Result<bool> {
        self.current = None; // what a failed group left behind
        if self.job.cancelled() {
            return Err(io::Error::other("cancelled"));
        }
        let Some(index) = self.job.index(e) else { return Ok(false) };
        let Some(target) = &self.job.todo[index] else { return Ok(false) };
        let to = if e.size <= IN_MEMORY && !target.replace {
            To::Memory(Vec::with_capacity(e.size as usize))
        } else {
            match Temp::new(&target.path) {
                Ok(t) => To::Temp(t),
                Err(x) => {
                    self.file_failed(index, x)?;
                    return Ok(false);
                }
            }
        };
        self.current = Some(Current { index, target, to });
        Ok(true)
    }

    fn data(&mut self, b: &[u8]) -> io::Result<()> {
        if self.job.cancelled() {
            return Err(io::Error::other("cancelled"));
        }
        let Some(c) = self.current.as_mut().filter(|_| !b.is_empty()) else { return Ok(()) };
        let i = c.index;
        let res = match &mut c.to {
            To::Memory(v) => {
                v.extend_from_slice(b);
                if v.len() as u64 > IN_MEMORY {
                    // bigger than it said
                    Temp::with(&c.target.path, v).map(|t| c.to = To::Temp(t))
                } else {
                    Ok(())
                }
            }
            To::Temp(t) => t.file.as_mut().unwrap().write_all(b),
            To::Nowhere => Ok(()),
        };
        if let Err(x) = res {
            c.to = To::Nowhere;
            self.file_failed(i, x)?;
        }
        self.job.report(i, b.len(), 0);
        Ok(())
    }

    fn end(&mut self, e: &Entry) -> io::Result<()> {
        let Some(c) = self.current.take().filter(|c| !matches!(c.to, To::Nowhere)) else { return Ok(()) };
        let i = c.index;
        match self.finish(c, e) {
            Ok(()) => {
                self.job.set(i, Outcome::Extracted);
                self.job.report(i, 0, 1);
                Ok(())
            }
            Err(x) => self.file_failed(i, x),
        }
    }
}

fn failed(kind: ErrorKind, why: &'static str) -> Outcome {
    Outcome::Failed(Error::Io(io::Error::new(kind, why)))
}

/// A path to compare names by: Windows and macOS ignore case.
pub(crate) fn key(p: &Path) -> String {
    let s = p.to_string_lossy();
    if cfg!(any(windows, target_os = "macos")) { s.to_lowercase() } else { s.into_owned() }
}

/// `dir/name.ext` as `dir/name (n).ext`.
fn numbered(p: &Path, n: u32) -> PathBuf {
    let mut name = p.file_stem().unwrap_or_default().to_os_string();
    name.push(format!(" ({n})"));
    if let Some(x) = p.extension() {
        name.push(".");
        name.push(x);
    }
    p.with_file_name(name)
}

#[derive(Debug, PartialEq)]
struct Safe {
    path: PathBuf,
    changed: bool,
}

/// A member's path inside the destination, with names the system can't store adjusted. `None`
/// when it leads out of it (`..`), or names nothing.
fn safe_path(name: &str) -> Option<Safe> {
    let mut path = PathBuf::new();
    let mut changed = false;
    for part in name.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".") {
        if part == ".." {
            return None;
        }
        let safe = safe_name(part);
        changed |= safe != part;
        path.push(safe);
    }
    (!path.as_os_str().is_empty()).then_some(Safe { path, changed })
}

/// One path component that Windows stores as written: none of its special characters (`:` would
/// open an alternate stream), no trailing dots or spaces, no device name. Nor characters that
/// reorder the text around them, which make `exe.txt` out of `txt.exe`. The same on every system.
fn safe_name(part: &str) -> String {
    let bad = |c: char| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let mut s: String = part.chars().map(|c| if bad(c) { '_' } else { c }).collect();
    s.truncate(s.trim_end_matches(['.', ' ']).len());
    let stem = s.split('.').next().unwrap_or("").trim_end().to_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || stem.strip_prefix("COM").or(stem.strip_prefix("LPT")).is_some_and(|n| matches!(n, "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"));
    if s.is_empty() || device {
        s.insert(0, '_');
    }
    s
}

/// Whether `name` names a file, and is stored as written.
pub(crate) fn is_plain_name(name: &str) -> bool {
    !name.contains(['/', '\\']) && safe_path(name).is_some_and(|s| !s.changed)
}

fn time_of(e: &Entry) -> Option<SystemTime> {
    e.mtime.or_else(|| e.dos_time.and_then(crate::rar4::dos_to_system))
}

/// Bytes the user may still write to the volume `dir` is on, when the platform tells.
#[cfg(windows)]
fn free_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(dir: *const u16, available: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    }
    let mut name: Vec<u16> = dir.as_os_str().encode_wide().collect();
    name.extend([b'\\'.into(), 0]);
    let mut free = 0;
    // SAFETY: a zero-terminated name and one out pointer; the others may be null
    let ok = unsafe { GetDiskFreeSpaceExW(name.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free)
}

#[cfg(not(windows))]
fn free_space(_: &Path) -> Option<u64> {
    None
}

#[cfg(windows)]
fn set_dir_time(dir: &Path, t: SystemTime) {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_WRITE_ATTRIBUTES: u32 = 0x100;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000; // needed to open a folder
    if let Ok(f) = OpenOptions::new().access_mode(FILE_WRITE_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(dir) {
        let _ = f.set_modified(t);
    }
}

#[cfg(not(windows))]
fn set_dir_time(dir: &Path, t: SystemTime) {
    if let Ok(f) = File::open(dir) {
        let _ = f.set_modified(t);
    }
}

/// `path`'s alternate stream where Windows notes that a file came from the internet.
#[cfg(windows)]
fn zone_stream(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(":Zone.Identifier");
    s.into()
}

/// The least trusted zone any of the archive's files is marked with, from "internet" up.
#[cfg(windows)]
fn zone_of(files: &[PathBuf]) -> Option<u8> {
    use std::io::Read;
    let zone = |p: &PathBuf| -> Option<u8> {
        let mut b = Vec::new();
        File::open(zone_stream(p)).ok()?.take(4096).read_to_end(&mut b).ok()?;
        let s = String::from_utf8_lossy(&b);
        s.lines().find_map(|l| l.trim().strip_prefix("ZoneId=")?.trim().parse().ok())
    };
    files.iter().filter_map(zone).max().filter(|z| *z >= 3)
}

#[cfg(windows)]
fn write_zone(path: &Path, zone: u8) {
    // a file system without streams (a FAT stick) has nowhere to put it
    let _ = std::fs::write(zone_stream(path), format!("[ZoneTransfer]\r\nZoneId={zone}\r\n"));
}

#[cfg(not(windows))]
fn zone_of(_: &[PathBuf]) -> Option<u8> {
    None
}

#[cfg(not(windows))]
fn write_zone(_: &Path, _: u8) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_made_safe() {
        for (from, to) in [
            ("a/b.txt", "a/b.txt"),
            ("/etc/x", "etc/x"),
            ("C:\\x\\y", "C_/x/y"),
            ("a?b.txt", "a_b.txt"),
            ("f.txt:evil", "f.txt_evil"),
            ("NUL", "_NUL"),
            ("nul .txt", "_nul .txt"),
            ("d/com1.log", "d/_com1.log"),
            ("common.txt", "common.txt"),
            ("trail. ", "trail"),
            (".../x", "_/x"),
            (".. /x", "_/x"),
            ("a\u{202e}txt.exe", "a_txt.exe"),
            ("مجلد/ملف.txt", "مجلد/ملف.txt"),
        ] {
            assert_eq!(safe_path(from).unwrap().path, PathBuf::from(to), "{from}");
        }
        for bad in ["../x", "a/../../x", "a\\..\\x", "", "/", "."] {
            assert_eq!(safe_path(bad), None, "{bad}");
        }
    }
}
