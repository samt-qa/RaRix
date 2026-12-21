//! ZIP output. A file up to 1 MB is compressed in one go; a bigger one is cut into parts that
//! compress in parallel, each with the 32 KB before it as its dictionary and ending on a byte
//! boundary, so that together they are one Deflate stream again (as in pigz).

use std::fs::File;
use std::time::SystemTime;

use flate2::{Compress, Compression, FlushCompress, Status};

use super::pipeline::{Assemble, Codec, Job, Out, Piece, Run, Task};
use super::{Level, Outcome, Source, random, to_filetime};
use crate::error::{Error, Result};
use crate::zip::{AES, CENTRAL, DEFLATE, EOCD, EOCD64, EOCD64_LOCATOR, LOCAL, STORED};
use crate::zipcrypt::AesSealer;

/// Data in one piece.
const PART: usize = 1 << 20;

const ENCRYPTED: u16 = 1;
const UTF8: u16 = 0x800;
/// The largest value a 32-bit field holds; the one above it refers to the ZIP64 fields.
const MAX32: u64 = 0xFFFF_FFFE;
/// From this size on a file gets the ZIP64 fields: their room must be there before the packed
/// size is known.
const ZIP64_FROM: u64 = 0xF000_0000;

pub(super) fn write(run: &Run, file: File, level: Level, password: Option<&str>) -> Result<Option<File>> {
    let job = run.job;
    let mut w = Writer { sources: job.sources, out: Out::new(file), central: Vec::new(), count: 0, current: None };
    for (i, s) in job.sources.iter().enumerate().filter(|(_, s)| s.is_dir) {
        w.folder(s)?;
        job.set(i, Outcome::Added);
    }
    let task = |(i, s): (usize, &Source)| if s.size > PART as u64 { Task::Parts(i) } else { Task::Whole(vec![i]) };
    let tasks = job.sources.iter().enumerate().filter(|(_, s)| !s.is_dir).map(task).collect();
    let level = match level {
        Level::Store => None,
        // 1 saves no time worth the bigger archive
        Level::Fast => Some(2),
        Level::Normal => Some(6),
        Level::Best => Some(9),
    };
    let codec = Deflater { level: level.map(Compression::new), password };
    run.pieces(&codec, &mut w, tasks, 5 * PART as u64, 4)?;
    w.finish()
}

struct Deflater<'a> {
    /// `None`: stored.
    level: Option<Compression>,
    password: Option<&'a str>,
}

struct Packed {
    method: u16,
    data: Vec<u8>,
    seal: Option<Seal>,
}

/// The encryption of a file, which comes with its first piece.
struct Seal {
    head: [u8; 18],
    state: SealState,
}

enum SealState {
    /// The piece is all of the file, already encrypted: only this code is missing.
    Done([u8; 10]),
    /// Goes on over all of its parts, in order.
    Open(Box<AesSealer>),
}

impl Codec for Deflater<'_> {
    type Packed = Packed;
    const BEFORE: usize = 32 << 10;

    fn part(&self) -> usize {
        PART
    }

    fn pack(&self, p: &mut Piece, job: &Job) -> Result<Packed> {
        let whole = p.first && p.last;
        let len = p.data.len();
        p.members[0].crc.update(&p.data);
        let mut packed = Packed { method: STORED, data: Vec::new(), seal: None };
        if let Some(l) = self.level {
            packed.data = deflate(l, p)?;
            packed.method = DEFLATE;
        }
        if packed.method == STORED || whole && packed.data.len() >= len {
            packed.data = std::mem::take(&mut p.data);
            packed.method = STORED;
        }
        // an empty file has nothing to hide
        if let Some(pw) = self.password.filter(|_| p.first && len > 0) {
            // a salt of its own for every file: with the same one they'd share a keystream
            let (mut s, head) = AesSealer::new(pw.as_bytes(), &random()?);
            let state = if whole {
                s.apply(&mut packed.data);
                SealState::Done(s.code())
            } else {
                SealState::Open(Box::new(s))
            };
            packed.seal = Some(Seal { head, state });
        }
        p.done(job, 0, len)?;
        Ok(packed)
    }
}

/// `p` as Deflate data: a whole stream, or its part of one.
fn deflate(level: Compression, p: &Piece) -> Result<Vec<u8>> {
    let bad = |_| Error::Corrupt("the compressor failed");
    // a used compressor packs a little differently than a new one, even after a reset, and the
    // same folder should always give the same archive
    let mut c = Compress::new(level, false);
    if !p.before.is_empty() {
        c.set_dictionary(&p.before).map_err(bad)?;
    }
    let flush = if p.last { FlushCompress::Finish } else { FlushCompress::Sync };
    let mut out = Vec::with_capacity(p.data.len() / 2 + 1024);
    loop {
        let used = c.total_in() as usize;
        let status = c.compress_vec(&p.data[used..], &mut out, flush).map_err(bad)?;
        // a flush is complete once it leaves room in the output
        if status == Status::StreamEnd || !p.last && c.total_in() as usize == p.data.len() && out.len() < out.capacity() {
            return Ok(out);
        }
        out.reserve(p.data.len() / 4 + 1024);
    }
}

/// The file being written.
struct Current {
    index: usize,
    offset: u64,
    method: u16,
    zip64: bool,
    encrypted: bool,
    sealer: Option<Box<AesSealer>>,
    size: u64,
    packed: u64,
    crc: crc32fast::Hasher,
}

impl Current {
    fn new(index: usize, offset: u64, method: u16) -> Current {
        Current { index, offset, method, zip64: false, encrypted: false, sealer: None, size: 0, packed: 0, crc: crc32fast::Hasher::new() }
    }
}

struct Writer<'a> {
    sources: &'a [Source],
    out: Out,
    central: Vec<u8>,
    count: u64,
    current: Option<Current>,
}

impl Assemble<Packed> for Writer<'_> {
    fn write(&mut self, p: &Piece, mut packed: Packed) -> Result<bool> {
        let m = &p.members[0];
        let whole = p.first && p.last;
        // what encryption puts in front of the data and behind it
        let (mut head, mut code) = (None, None);
        if p.first {
            let mut c = Current::new(m.index, self.out.pos, packed.method);
            c.zip64 = !whole && p.size >= ZIP64_FROM;
            if let Some(s) = packed.seal {
                c.encrypted = true;
                head = Some(s.head);
                match s.state {
                    SealState::Done(x) => code = Some(x),
                    SealState::Open(x) => c.sealer = Some(x),
                }
            }
            self.current = Some(c);
        }
        let c = self.current.as_mut().ok_or(Error::Corrupt("a part without a start"))?;
        if let Some(s) = &mut c.sealer {
            s.apply(&mut packed.data);
        }
        if let Some(s) = c.sealer.take_if(|_| p.last) {
            code = Some(s.code());
        }
        c.size += m.len;
        c.crc.combine(&m.crc);
        c.packed += head.map_or(0, |h| h.len() as u64) + packed.data.len() as u64 + code.map_or(0, |c| c.len() as u64);
        if !c.zip64 && c.size.max(c.packed) > MAX32 {
            self.abandon()?;
            return Ok(false);
        }
        let s = &self.sources[c.index];
        if p.first {
            // when more is to come, the sizes and the checksum are filled in at the end
            self.out.put(&local_header(s, c))?;
        }
        if let Some(h) = head {
            self.out.put(&h)?;
        }
        self.out.put(&packed.data)?;
        if let Some(x) = code {
            self.out.put(&x)?;
        }
        if p.last {
            if !whole {
                self.out.patch(c.offset, &local_header(s, c))?;
            }
            central_header(&mut self.central, s, c);
            self.count += 1;
            self.current = None;
        }
        Ok(true)
    }

    fn abandon(&mut self) -> Result<()> {
        if let Some(c) = self.current.take() {
            self.out.back_to(c.offset)?;
        }
        Ok(())
    }
}

impl Writer<'_> {
    fn folder(&mut self, s: &Source) -> Result<()> {
        let c = Current::new(0, self.out.pos, STORED);
        self.out.put(&local_header(s, &c))?;
        central_header(&mut self.central, s, &c);
        self.count += 1;
        Ok(())
    }

    fn finish(mut self) -> Result<Option<File>> {
        if self.count == 0 {
            return Ok(None);
        }
        let end = end_records(self.out.pos, self.central.len() as u64, self.count);
        self.out.put(&self.central)?;
        self.out.put(&end)?;
        Ok(Some(self.out.finish()?))
    }
}

/// What follows the directory, with the ZIP64 records when something doesn't fit without.
fn end_records(offset: u64, size: u64, count: u64) -> Vec<u8> {
    let mut b = Vec::new();
    if offset > MAX32 || size > MAX32 || count >= 0xFFFF {
        b.extend(EOCD64.to_le_bytes());
        b.extend(44u64.to_le_bytes()); // the length of the rest
        b.extend([45, 0, 45, 0]);
        b.extend([0; 8]); // this disk, the directory's disk
        for v in [count, count, size, offset] {
            b.extend(v.to_le_bytes());
        }
        b.extend(EOCD64_LOCATOR.to_le_bytes());
        b.extend(0u32.to_le_bytes());
        b.extend((offset + size).to_le_bytes());
        b.extend(1u32.to_le_bytes());
    }
    b.extend(EOCD.to_le_bytes());
    b.extend([0; 4]);
    let n = count.min(0xFFFF) as u16;
    b.extend(n.to_le_bytes());
    b.extend(n.to_le_bytes());
    b.extend(low32(size).to_le_bytes());
    b.extend(low32(offset).to_le_bytes());
    b.extend([0; 2]);
    b
}

/// A 32-bit field: all ones when the value is in the ZIP64 fields instead.
fn low32(v: u64) -> u32 {
    if v > MAX32 { u32::MAX } else { v as u32 }
}

fn stored_name(s: &Source) -> String {
    if s.is_dir { format!("{}/", s.name) } else { s.name.clone() }
}

/// The fields both headers have, from the needed version to the extra field's length.
fn common(s: &Source, c: &Current, name: &str, extra: &[u8], (size, packed): (u32, u32)) -> Vec<u8> {
    let zip64 = size == u32::MAX || packed == u32::MAX || low32(c.offset) == u32::MAX;
    let version: u16 = if c.encrypted { 51 } else if zip64 { 45 } else { 20 };
    let flags = if c.encrypted { ENCRYPTED } else { 0 } | if name.is_ascii() { 0 } else { UTF8 };
    let method = if c.encrypted { AES } else { c.method };
    // AE-2 leaves the checksum out: it would tell something about the content
    let crc = if c.encrypted { 0 } else { c.crc.clone().finalize() };
    let mut b = Vec::with_capacity(26);
    for v in [version, flags, method] {
        b.extend(v.to_le_bytes());
    }
    for v in [s.mtime.map_or(DOS_EPOCH, dos_time), crc, packed, size] {
        b.extend(v.to_le_bytes());
    }
    for v in [name.len() as u16, extra.len() as u16] {
        b.extend(v.to_le_bytes());
    }
    b
}

fn aes_extra(x: &mut Vec<u8>, c: &Current) {
    if c.encrypted {
        x.extend([0x01, 0x99, 7, 0, 2, 0, b'A', b'E', 3]); // AE-2, 256 bits
        x.extend(c.method.to_le_bytes());
    }
}

fn local_header(s: &Source, c: &Current) -> Vec<u8> {
    let name = stored_name(s);
    let mut x = Vec::new();
    if c.zip64 {
        x.extend([1, 0, 16, 0]);
        x.extend(c.size.to_le_bytes());
        x.extend(c.packed.to_le_bytes());
    }
    // the time in UTC for readers that go by these headers: seconds, while they fit
    let secs = s.mtime.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).and_then(|d| i32::try_from(d.as_secs()).ok());
    if let Some(t) = secs {
        x.extend([0x55, 0x54, 5, 0, 1]);
        x.extend(t.to_le_bytes());
    }
    aes_extra(&mut x, c);
    let sizes = if c.zip64 { (u32::MAX, u32::MAX) } else { (c.size as u32, c.packed as u32) };
    let mut b = LOCAL.to_le_bytes().to_vec();
    b.extend(common(s, c, &name, &x, sizes));
    b.extend(name.as_bytes());
    b.extend(x);
    b
}

fn central_header(b: &mut Vec<u8>, s: &Source, c: &Current) {
    let name = stored_name(s);
    let mut x = Vec::new();
    let big: Vec<u64> = [c.size, c.packed, c.offset].into_iter().filter(|v| *v > MAX32).collect();
    if !big.is_empty() {
        x.extend([1, 0, 8 * big.len() as u8, 0]);
        big.iter().for_each(|v| x.extend(v.to_le_bytes()));
    }
    if let Some(t) = s.mtime {
        // NTFS times: modified, accessed, created. Only the first is worth keeping, but the
        // field has all three.
        x.extend([0x0a, 0, 32, 0, 0, 0, 0, 0, 1, 0, 24, 0]);
        (0..3).for_each(|_| x.extend(to_filetime(t).to_le_bytes()));
    }
    aes_extra(&mut x, c);
    b.extend(CENTRAL.to_le_bytes());
    // made by: tells what the attributes mean, Windows' or Unix'
    b.extend([63, if cfg!(unix) { 3 } else { 0 }]);
    b.extend(common(s, c, &name, &x, (low32(c.size), low32(c.packed))));
    b.extend([0; 6]); // comment, disk, internal attributes
    b.extend(s.attributes.to_le_bytes());
    b.extend(low32(c.offset).to_le_bytes());
    b.extend(name.as_bytes());
    b.extend(x);
}

/// 1 January 1980: as early as it gets.
const DOS_EPOCH: u32 = (1 << 21) + (1 << 16);

/// Local time in MS-DOS form, to two seconds, within the years it can hold.
fn dos_time(t: SystemTime) -> u32 {
    match local(t) {
        Some([y @ 1980..=2107, mo, d, h, mi, s]) => ((y - 1980) << 25) + (mo << 21) + (d << 16) + (h << 11) + (mi << 5) + s / 2,
        _ => DOS_EPOCH,
    }
}

/// Year, month, day, hour, minute and second where we are.
#[cfg(windows)]
fn local(t: SystemTime) -> Option<[u32; 6]> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn FileTimeToSystemTime(ft: *const [u32; 2], st: *mut [u16; 8]) -> i32;
        fn SystemTimeToTzSpecificLocalTime(tz: *const u8, utc: *const [u16; 8], local: *mut [u16; 8]) -> i32;
    }
    let ft = to_filetime(t);
    let (mut utc, mut l) = ([0u16; 8], [0u16; 8]);
    // SAFETY: plain Win32 calls on local structures (a FILETIME is two 32-bit halves, a
    // SYSTEMTIME eight 16-bit fields)
    let ok = unsafe { FileTimeToSystemTime(&[ft as u32, (ft >> 32) as u32], &mut utc) != 0 && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut l) != 0 };
    // the third field is the day of the week
    ok.then(|| [l[0], l[1], l[3], l[4], l[5], l[6]].map(u32::from))
}

/// No time zone database here: UTC, which is also how the reader takes it.
#[cfg(not(windows))]
fn local(t: SystemTime) -> Option<[u32; 6]> {
    let secs = t.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs();
    // the usual conversion of days, with years that start in March
    let z = secs / 86_400 + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + u64::from(m <= 2);
    Some([y, m, doy - (153 * mp + 2) / 5 + 1, secs / 3600 % 24, secs / 60 % 60, secs % 60].map(|v| u32::try_from(v).unwrap_or(u32::MAX)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dos_times_round_trip() {
        // winter, summer, a leap day
        for secs in [1_700_000_000, 1_720_000_000, 946_684_800 + 86_400 * 59] {
            let t = crate::archive::unix_time(secs, 0);
            assert_eq!(crate::rar4::dos_to_system(dos_time(t)), Some(t));
        }
        assert_eq!(dos_time(SystemTime::UNIX_EPOCH), DOS_EPOCH);
    }

    #[test]
    fn zip64_only_when_needed() {
        assert_eq!(end_records(MAX32, 100, 0xFFFE).len(), 22);
        for r in [end_records(MAX32 + 1, 100, 1), end_records(0, 100, 0xFFFF)] {
            assert_eq!(r.len(), 56 + 20 + 22);
        }
    }
}
