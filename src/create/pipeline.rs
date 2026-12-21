//! Reading and compressing in parallel, writing in order.
//!
//! The data moves in pieces: some whole small files, which a worker reads by itself, or a part of
//! a big file, which the workers read in turn. Each piece has a number; the thread that called
//! writes them in that order. No worker gets too far ahead of it, which bounds the memory.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, mpsc};
use std::time::Duration;

use super::{Outcome, Source};
use crate::cpu::Priority;
use crate::error::{Error, Result};
use crate::extract::Progress;

/// What the threads share: the files, what became of them, and how far the work is.
pub(super) struct Job<'a> {
    pub sources: &'a [Source],
    outcomes: Mutex<Vec<Option<Outcome>>>,
    progress: Option<&'a (dyn Fn(Progress<'_>) + Sync + 'a)>,
    cancel: Option<&'a AtomicBool>,
    /// Something failed for good: everyone stops.
    stop: AtomicBool,
    bytes: AtomicU64,
    files: AtomicUsize,
    total_bytes: u64,
    total_files: usize,
}

impl<'a> Job<'a> {
    pub fn new(sources: &'a [Source], progress: Option<&'a (dyn Fn(Progress<'_>) + Sync + 'a)>, cancel: Option<&'a AtomicBool>) -> Job<'a> {
        Job {
            sources,
            outcomes: Mutex::new(sources.iter().map(|_| None).collect()),
            progress,
            cancel,
            stop: AtomicBool::new(false),
            bytes: AtomicU64::new(0),
            files: AtomicUsize::new(0),
            total_bytes: sources.iter().fold(0, |n, s| n.saturating_add(s.size)),
            total_files: sources.iter().filter(|s| !s.is_dir).count(),
        }
    }

    pub fn into_outcomes(self) -> Vec<Option<Outcome>> {
        self.outcomes.into_inner().unwrap()
    }

    fn stopped(&self) -> bool {
        self.stop.load(Relaxed) || self.cancel.is_some_and(|c| c.load(Relaxed))
    }

    pub fn set(&self, i: usize, o: Outcome) {
        self.outcomes.lock().unwrap()[i] = Some(o);
    }

    fn report(&self, i: usize, bytes: usize, files: usize) {
        let b = self.bytes.fetch_add(bytes as u64, Relaxed) + bytes as u64;
        let f = self.files.fetch_add(files, Relaxed) + files;
        if let Some(p) = self.progress {
            // files can grow while they are read
            let bytes = b.min(self.total_bytes);
            p(Progress { name: &self.sources[i].name, bytes, total_bytes: self.total_bytes, files: f, total_files: self.total_files });
        }
    }
}

/// What a worker takes on: positions in [`Job::sources`].
pub(super) enum Task {
    /// Small files, together one piece.
    Whole(Vec<usize>),
    /// A file read in parts.
    Parts(usize),
}

/// A file with data in a piece.
pub(super) struct Member {
    pub index: usize,
    /// Its bytes in this piece, and their checksum.
    pub len: u64,
    pub crc: crc32fast::Hasher,
}

pub(super) struct Piece {
    /// Whole files one after another, or the one that this is a part of.
    pub members: Vec<Member>,
    pub data: Vec<u8>,
    /// Data of the file right before this part, as much as the codec asked for.
    pub before: Vec<u8>,
    pub first: bool,
    pub last: bool,
    /// The file's size when it was opened (of a file in parts).
    pub size: u64,
}

impl Piece {
    /// Reports `n` bytes from `at` on as done; fails when the work was stopped.
    pub fn done(&self, job: &Job, at: usize, n: usize) -> io::Result<()> {
        if job.stopped() {
            return Err(cancelled());
        }
        let mut end = 0;
        let here = self.members.iter().find(|m| {
            end += m.len;
            (at as u64) < end
        });
        if let Some(m) = here {
            job.report(m.index, n, 0);
        }
        Ok(())
    }
}

fn cancelled() -> io::Error {
    io::Error::other("cancelled")
}

/// Compresses pieces; shared by the workers.
pub(super) trait Codec: Sync {
    type Packed: Send;
    /// Bytes in a part of a big file, and the most a file read whole can have.
    fn part(&self) -> usize;
    /// How much of the data before it a part gets to see.
    const BEFORE: usize;
    /// May take the data, but not the members.
    fn pack(&self, p: &mut Piece, job: &Job) -> Result<Self::Packed>;
}

/// Writes packed pieces to the archive, in order.
pub(super) trait Assemble<P> {
    /// False when the format can't hold the file after all: it was taken back.
    fn write(&mut self, p: &Piece, packed: P) -> Result<bool>;
    /// The rest of the current file can't be read: takes back what was written of it.
    fn abandon(&mut self) -> Result<()>;
}

/// A big file being read.
struct Open {
    index: usize,
    file: File,
    before: Vec<u8>,
    first: bool,
    size: u64,
}

struct Feed {
    tasks: std::vec::IntoIter<Task>,
    open: Option<Open>,
    /// Files that turned out too big to be read whole.
    grown: Vec<usize>,
    /// Pieces handed out, and written.
    given: u64,
    written: u64,
}

enum Work {
    Read(Vec<usize>),
    Part(Piece),
    /// The open file failed.
    Lost,
}

enum Done<P> {
    Piece(Piece, P),
    Lost,
    Nothing,
}

/// The means for a job.
pub(super) struct Run<'a> {
    pub job: &'a Job<'a>,
    pub threads: usize,
    pub budget: u64,
    pub priority: Priority,
}

impl Run<'_> {
    /// Takes `tasks` through `codec` to `out`. `memory` is what a worker takes in all, with
    /// `ahead` pieces per worker under way.
    pub fn pieces<C: Codec>(&self, codec: &C, out: &mut dyn Assemble<C::Packed>, tasks: Vec<Task>, memory: u64, ahead: u64) -> Result<()> {
        let job = self.job;
        let parts = |t: &Task| match t {
            Task::Whole(_) => 1,
            Task::Parts(i) => job.sources[*i].size / codec.part() as u64 + 1,
        };
        let useful = tasks.iter().map(parts).fold(0, u64::saturating_add);
        let threads = (self.budget / memory).min(useful).clamp(1, self.threads as u64);
        let window = threads * ahead;
        let feed = Mutex::new(Feed { tasks: tasks.into_iter(), open: None, grown: Vec::new(), given: 0, written: 0 });
        let room = Condvar::new();
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|s| {
            for _ in 0..threads {
                let (tx, feed, room) = (tx.clone(), &feed, &room);
                s.spawn(move || {
                    crate::cpu::apply_priority(self.priority);
                    while let Some((n, work)) = next(codec, job, feed, room, window) {
                        let r = crate::limits::no_panic(|| {
                            let mut p = match work {
                                Work::Read(files) => read_whole(codec.part(), job, &files, feed),
                                Work::Part(p) => p,
                                Work::Lost => return Ok(Done::Lost),
                            };
                            if p.members.is_empty() {
                                return Ok(Done::Nothing);
                            }
                            let packed = codec.pack(&mut p, job)?;
                            (p.data, p.before) = (Vec::new(), Vec::new());
                            Ok(Done::Piece(p, packed))
                        });
                        if r.is_err() {
                            job.stop.store(true, Relaxed);
                        }
                        if tx.send((n, r)).is_err() {
                            break;
                        }
                    }
                });
            }
            drop(tx);
            let r = write_all(job, out, rx, |n| {
                feed.lock().unwrap().written = n;
                room.notify_one();
            });
            if r.is_err() {
                job.stop.store(true, Relaxed);
                room.notify_all();
            }
            r
        })
    }
}

/// Hands the pieces to `out` in order, and tells `written` how many there were.
fn write_all<P>(job: &Job, out: &mut dyn Assemble<P>, rx: mpsc::Receiver<(u64, Result<Done<P>>)>, written: impl Fn(u64)) -> Result<()> {
    let mut early = BTreeMap::new();
    let mut n = 0;
    // a file that the format gave up on: its later parts are ignored
    let mut dropped = false;
    for (at, r) in rx {
        early.insert(at, r?);
        while let Some(d) = early.remove(&n) {
            match d {
                Done::Nothing => {}
                Done::Lost if dropped => dropped = false,
                Done::Lost => out.abandon()?,
                Done::Piece(p, _) if dropped => dropped = !p.last,
                Done::Piece(p, packed) => {
                    if !out.write(&p, packed)? {
                        dropped = !p.last;
                        job.set(p.members[0].index, Outcome::Failed(Error::Io(io::Error::other("the file grew too much while it was read"))));
                    } else if p.last {
                        for m in &p.members {
                            job.set(m.index, Outcome::Added);
                            job.report(m.index, 0, 1);
                        }
                    }
                }
            }
            n += 1;
            written(n);
        }
    }
    // the workers also end early when the work was stopped
    if job.stopped() { Err(cancelled().into()) } else { Ok(()) }
}

/// The next piece of work and its number. Parts of a big file are read here, one at a time.
fn next<C: Codec>(codec: &C, job: &Job, feed: &Mutex<Feed>, room: &Condvar, window: u64) -> Option<(u64, Work)> {
    let mut f = feed.lock().unwrap();
    while f.given - f.written >= window && !job.stopped() {
        // not for ever: nobody tells when the caller cancels
        f = room.wait_timeout(f, Duration::from_millis(50)).unwrap().0;
    }
    let work = loop {
        if job.stopped() {
            return None;
        }
        if let Some(o) = &mut f.open {
            match read_part(codec, o) {
                Ok(p) => {
                    if p.last {
                        f.open = None;
                    }
                    break Work::Part(p);
                }
                Err(e) => {
                    job.set(o.index, Outcome::Failed(Error::Io(e)));
                    f.open = None;
                    break Work::Lost;
                }
            }
        }
        let index = match f.tasks.next() {
            Some(Task::Whole(files)) => break Work::Read(files),
            Some(Task::Parts(i)) => i,
            None => f.grown.pop()?,
        };
        match File::open(&job.sources[index].path).and_then(|x| Ok((x.metadata()?.len(), x))) {
            Ok((size, file)) => f.open = Some(Open { index, file, before: Vec::new(), first: true, size }),
            Err(e) => job.set(index, Outcome::Failed(Error::Io(e))),
        }
    };
    f.given += 1;
    Some((f.given - 1, work))
}

fn read_part<C: Codec>(codec: &C, o: &mut Open) -> io::Result<Piece> {
    let part = codec.part();
    let mut data = Vec::with_capacity(part);
    let n = (&o.file).take(part as u64).read_to_end(&mut data)?;
    let before = std::mem::replace(&mut o.before, data[n.saturating_sub(C::BEFORE)..].to_vec());
    let first = std::mem::replace(&mut o.first, false);
    // the checksum is left to the worker: this runs under the lock
    let m = Member { index: o.index, len: n as u64, crc: crc32fast::Hasher::new() };
    Ok(Piece { members: vec![m], data, before, first, last: n < part, size: o.size })
}

fn read_whole(part: usize, job: &Job, files: &[usize], feed: &Mutex<Feed>) -> Piece {
    let known: u64 = files.iter().map(|&i| job.sources[i].size).sum();
    let mut data = Vec::with_capacity(known as usize + 1);
    let mut members = Vec::with_capacity(files.len());
    for &index in files {
        if job.stopped() {
            break;
        }
        let at = data.len();
        match File::open(&job.sources[index].path).and_then(|f| f.take(part as u64 + 1).read_to_end(&mut data)) {
            // Windows' folder listings can be behind the file
            Ok(n) if n > part => {
                data.truncate(at);
                feed.lock().unwrap().grown.push(index);
            }
            Ok(n) => members.push(Member { index, len: n as u64, crc: crc32fast::Hasher::new() }),
            Err(e) => {
                data.truncate(at);
                job.set(index, Outcome::Failed(Error::Io(e)));
            }
        }
    }
    let size = data.len() as u64;
    Piece { members, data, before: Vec::new(), first: true, last: true, size }
}

/// The archive being written, with the position in it.
pub(super) struct Out {
    w: BufWriter<File>,
    pub pos: u64,
}

impl Out {
    pub fn new(f: File) -> Out {
        Out { w: BufWriter::with_capacity(1 << 20, f), pos: 0 }
    }

    pub fn put(&mut self, b: &[u8]) -> io::Result<()> {
        self.w.write_all(b)?;
        self.pos += b.len() as u64;
        Ok(())
    }

    /// Writes over what is at `at`, and goes back to the end.
    pub fn patch(&mut self, at: u64, b: &[u8]) -> io::Result<()> {
        self.w.seek(SeekFrom::Start(at))?;
        self.w.write_all(b)?;
        self.w.seek(SeekFrom::Start(self.pos)).map(drop)
    }

    /// Forgets everything from `pos` on.
    pub fn back_to(&mut self, pos: u64) -> io::Result<()> {
        self.pos = pos;
        self.w.seek(SeekFrom::Start(pos)).map(drop)
    }

    pub fn finish(self) -> io::Result<File> {
        let f = self.w.into_inner().map_err(|e| e.into_error())?;
        // what was taken back may have been longer than what came after it
        f.set_len(self.pos)?;
        Ok(f)
    }
}
