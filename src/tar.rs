//! TAR (v7, ustar, GNU, PAX), plain or inside gzip, bzip2, xz or zstd, and single files
//! compressed with one of those.
//!
//! A plain TAR is read like a ZIP: every member is found by its offset. A compressed one can
//! only be decoded from its start: once, without keeping the data, to list the members, and
//! again to extract them. `Entry::data_offset` is then the place in the decoded stream.

use std::io::{self, BufRead, BufReader, ErrorKind, Read, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::archive::Entry;
use crate::cpu::Priority;
use crate::error::{Error, Result};
use crate::limits;
use crate::names::{self, NameEncoding};
use crate::volume::{Joined, ReadSeek};

const BLOCK: usize = 512;
type Block = [u8; BLOCK];
/// Most a name or an extended header may take.
const MAX_META: u64 = 1 << 20;
/// As for ZIP members: what `xz -9` needs, eight times over.
const XZ_MEMORY_KB: u32 = 512 << 10;
/// How much of a single file is decoded to learn its size, when nothing else tells.
const PROBE: u64 = 64 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Codec {
    Gzip,
    Bzip2,
    Xz,
    Zstd,
}

pub(crate) struct Opened {
    pub entries: Vec<Entry>,
    /// `None`: a plain TAR.
    pub codec: Option<Codec>,
    /// A compressed file that is not a TAR: one member, up to the end of the stream.
    pub single: bool,
    /// Why the members end where they do, when that isn't the archive's end.
    pub damage: Option<&'static str>,
}

fn ends_early() -> Error {
    Error::Corrupt("TAR data ends early")
}

/// Reads `src` if it is one of this module's formats; `path` helps to name a single file.
pub(crate) fn open(src: &Joined, path: &Path) -> Result<Option<Opened>> {
    let len = src.len();
    let mut head = Vec::new();
    src.stream(0, len.min(2 * BLOCK as u64))?.read_to_end(&mut head)?;
    // the memory the members may take, in proportion to what the archive really holds: a small
    // one can decode to any number of headers
    let budget = (256 << 20) + len.saturating_mul(32);
    let Some(codec) = codec_of(&head) else {
        let Some(first) = head.first_chunk::<BLOCK>() else { return Ok(None) };
        let empty = head.len() == 2 * BLOCK && head.iter().all(|&b| b == 0) && named_tar(path);
        if !is_tar(first)? && !empty {
            return Ok(None);
        }
        let mut f = src.open(256 << 10)?;
        f.seek(SeekFrom::Start(BLOCK as u64))?;
        let (entries, damage) = list(Source::File { f, len, pos: BLOCK as u64 }, *first, budget)?;
        return Ok(Some(Opened { entries, codec: None, single: false, damage }));
    };
    let mut d = Decoded::new(src, codec)?;
    let mut first = [0u8; BLOCK];
    let n = d.read_full(&mut first)?;
    if n == BLOCK && (is_tar(&first)? || first == [0; BLOCK] && named_tar(path)) {
        let (mut entries, damage) = list(Source::Stream(d), first, budget)?;
        // as in a 7z: the first member stands for the whole
        if let Some(e) = entries.iter_mut().find(|e| e.size > 0) {
            e.packed_size = len;
        }
        return Ok(Some(Opened { entries, codec: Some(codec), single: false, damage }));
    }
    let e = single(src, path, codec, d)?;
    Ok(Some(Opened { entries: vec![e], codec: Some(codec), single: true, damage: None }))
}

/// Why `e` can't be extracted, if it can't.
pub(crate) fn unsupported(e: &Entry) -> Option<&'static str> {
    match e.algo {
        b'S' => Some("sparse TAR member"),
        b'3' | b'4' | b'6' => Some("TAR device or pipe"),
        b'A'..=b'Z' => Some("TAR member type"),
        _ => None,
    }
}

fn codec_of(head: &[u8]) -> Option<Codec> {
    const ZSTD: &[u8] = &[0x28, 0xb5, 0x2f, 0xfd];
    // parallel zstd writes a skippable frame first; its size says where the real one starts
    let skippable = head.len() > 8 && matches!(head[0], 0x50..=0x5f) && head[1..4] == [0x2a, 0x4d, 0x18];
    let after = || head.get((u32::from_le_bytes(head[4..8].try_into().unwrap()) as usize).saturating_add(8)..);
    match head {
        // Deflate, and none of the reserved flags
        [0x1f, 0x8b, 8, flags, ..] if flags & 0xe0 == 0 => Some(Codec::Gzip),
        // a block's magic number, or that of the end of an empty file
        [b'B', b'Z', b'h', b'1'..=b'9', 0x31, 0x41, 0x59, 0x26, 0x53, 0x59, ..] => Some(Codec::Bzip2),
        [b'B', b'Z', b'h', b'1'..=b'9', 0x17, 0x72, 0x45, 0x38, 0x50, 0x90, ..] => Some(Codec::Bzip2),
        [0xfd, b'7', b'z', b'X', b'Z', 0, ..] => Some(Codec::Xz),
        _ if head.starts_with(ZSTD) || skippable && after().is_some_and(|h| h.starts_with(ZSTD)) => Some(Codec::Zstd),
        _ => None,
    }
}

/// `path`'s file name without the number of a split part.
fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    match name.rsplit_once('.') {
        Some((base, n)) if n.len() >= 3 && n.bytes().all(|b| b.is_ascii_digit()) => base.to_string(),
        _ => name,
    }
}

/// Whether the name says TAR: an empty one is nothing but zeros.
fn named_tar(path: &Path) -> bool {
    let name = file_name(path).to_ascii_lowercase();
    name.ends_with(".tar") || name.contains(".tar.") || [".tgz", ".tbz", ".tbz2", ".tb2", ".txz", ".tzst"].iter().any(|x| name.ends_with(x))
}

/// Whether `b` starts a TAR. An error when it says so but is damaged.
fn is_tar(b: &Block) -> Result<bool> {
    let magic = b[257..262] == *b"ustar";
    if sums_up(b) {
        // before ustar there was no magic number: the fields must make sense too
        return Ok(magic || b[0] != 0 && matches!(b[156], 0 | b'0'..=b'7') && number(&b[100..108]).is_some() && number(&b[124..136]).is_some());
    }
    if magic { Err(Error::Corrupt("TAR header checksum")) } else { Ok(false) }
}

/// Whether the header's checksum is right: the sum of its bytes, its own field counted as
/// spaces. Some old programs added them up as signed.
fn sums_up(b: &Block) -> bool {
    let field = &b[148..156];
    if !field.iter().any(u8::is_ascii_digit) {
        return false;
    }
    let Some(stored) = number(field) else { return false };
    let others = || b[..148].iter().chain(&b[156..]);
    let unsigned = others().map(|&c| u64::from(c)).sum::<u64>() + 8 * 32;
    let signed = others().map(|&c| i64::from(c as i8)).sum::<i64>() + 8 * 32;
    stored == unsigned || i64::try_from(stored) == Ok(signed)
}

/// A number field: octal digits, or (first bit set) a big-endian integer.
fn number(f: &[u8]) -> Option<u64> {
    if f[0] & 0x80 != 0 {
        return u64::try_from(binary(f)?).ok();
    }
    let s = f.trim_ascii_start();
    let end = s.iter().position(|&c| c == 0 || c == b' ').unwrap_or(s.len());
    s[..end].iter().try_fold(0u64, |v, &c| if matches!(c, b'0'..=b'7') { Some(v.checked_mul(8)? + u64::from(c - b'0')) } else { None })
}

/// GNU's base-256: two's complement behind the marker bit.
fn binary(f: &[u8]) -> Option<i64> {
    // the bit after the marker is the sign
    let high = i128::from(f[0] & 0x7f);
    let first = if f[0] & 0x40 != 0 { high - 0x80 } else { high };
    f[1..].iter().try_fold(first, |v, &b| Some(v.checked_mul(256)? + i128::from(b))).and_then(|v| i64::try_from(v).ok())
}

/// `None` when the system can't express it.
fn time(secs: i64, nanos: u32) -> Option<SystemTime> {
    let whole = Duration::from_secs(secs.unsigned_abs());
    let t = if secs < 0 { UNIX_EPOCH.checked_sub(whole) } else { UNIX_EPOCH.checked_add(whole) };
    t?.checked_add(Duration::from_nanos(nanos.into()))
}

/// Up to the first NUL.
fn text(f: &[u8]) -> &[u8] {
    &f[..f.iter().position(|&c| c == 0).unwrap_or(f.len())]
}

fn entry(raw_name: Vec<u8>) -> Entry {
    let utf8 = std::str::from_utf8(&raw_name).ok().map(str::to_string);
    let legacy_name = utf8.is_none();
    Entry {
        name: utf8.unwrap_or_else(|| names::decode(&raw_name, NameEncoding::Cp437)),
        raw_name,
        legacy_name,
        is_dir: false,
        size: 0,
        size_is_estimate: false,
        packed_size: 0,
        attributes: 0,
        mtime: None,
        dos_time: None,
        crc32: None,
        blake2sp: None,
        encrypted: false,
        is_link: false,
        method: 0,
        algo: 0,
        solid: false,
        dict_size: 0,
        split_before: false,
        split_after: false,
        data_offset: 0,
        crypt: None,
        parts: Vec::new(),
        zip: None,
        folder: None,
    }
}

/// What extended headers say about the members after them.
#[derive(Default)]
struct Extended {
    path: Option<Vec<u8>>,
    size: Option<u64>,
    mtime: Option<SystemTime>,
    sparse: bool,
    /// A sparse member's own name and its size with the holes: `path` and `size` are made up.
    sparse_name: Option<Vec<u8>>,
    real_size: Option<u64>,
}

impl Extended {
    /// Reads PAX records: `length key=value\n`, the length being the whole record's.
    fn read(&mut self, mut b: &[u8]) -> Result<()> {
        let bad = || Error::Corrupt("TAR extended header");
        while b.first().is_some_and(|&c| c != 0) {
            let space = b.iter().take(20).position(|&c| c == b' ').ok_or_else(bad)?;
            let len: usize = std::str::from_utf8(&b[..space]).ok().and_then(|s| s.parse().ok()).ok_or_else(bad)?;
            let rec = b.get(space + 1..len).and_then(|r| r.strip_suffix(b"\n")).ok_or_else(bad)?;
            b = &b[len..];
            let eq = rec.iter().position(|&c| c == b'=').ok_or_else(bad)?;
            let (key, value) = (&rec[..eq], &rec[eq + 1..]);
            // an empty value takes back what was said before
            let given = (!value.is_empty()).then_some(value);
            let num = |v: &[u8]| std::str::from_utf8(v).ok().and_then(|s| s.parse::<u64>().ok());
            match key {
                b"path" => self.path = given.map(<[u8]>::to_vec),
                b"size" => self.size = given.map(|v| num(v).ok_or_else(bad)).transpose()?,
                b"mtime" => self.mtime = given.and_then(pax_time),
                b"GNU.sparse.name" => self.sparse_name = given.map(<[u8]>::to_vec),
                b"GNU.sparse.realsize" | b"GNU.sparse.size" | b"SCHILY.realsize" => self.real_size = given.and_then(num),
                _ => {}
            }
            self.sparse |= key.starts_with(b"GNU.sparse.") || key == b"SCHILY.realsize";
        }
        Ok(())
    }
}

/// `[-]seconds[.fraction]`
fn pax_time(v: &[u8]) -> Option<SystemTime> {
    let s = std::str::from_utf8(v).ok()?;
    let (secs, frac) = s.split_once('.').unwrap_or((s, ""));
    let digits: String = frac.chars().chain("000000000".chars()).take(9).collect();
    let nanos: u32 = digits.parse().ok()?;
    let whole: i64 = secs.parse().ok()?;
    if s.starts_with('-') && nanos > 0 {
        // the fraction counts away from zero
        return time(whole.checked_sub(1)?, 1_000_000_000 - nanos);
    }
    time(whole, nanos)
}

/// Where the headers are read from.
enum Source {
    File { f: Box<dyn ReadSeek>, len: u64, pos: u64 },
    Stream(Decoded),
}

impl Source {
    fn pos(&self) -> u64 {
        match self {
            Source::File { pos, .. } => *pos,
            Source::Stream(d) => d.pos,
        }
    }

    /// The next block; `None` at the end of the data.
    fn block(&mut self) -> Result<Option<Block>> {
        let mut b = [0u8; BLOCK];
        let n = match self {
            Source::File { f, pos, .. } => {
                let mut n = 0;
                while n < BLOCK {
                    match f.read(&mut b[n..])? {
                        0 => break,
                        k => n += k,
                    }
                }
                *pos += n as u64;
                n
            }
            Source::Stream(d) => d.read_full(&mut b)?,
        };
        match n {
            0 => Ok(None),
            BLOCK => Ok(Some(b)),
            _ => Err(ends_early()),
        }
    }

    fn skip(&mut self, mut n: u64) -> Result<()> {
        match self {
            Source::File { f, len, pos } => {
                if n > len.saturating_sub(*pos) {
                    return Err(ends_early());
                }
                *pos += n;
                f.seek(SeekFrom::Start(*pos))?;
            }
            Source::Stream(d) => {
                while n > 0 {
                    let k = n.min(d.fill()?.len() as u64);
                    if k == 0 {
                        return Err(ends_early());
                    }
                    d.consume(k as usize);
                    n -= k;
                }
            }
        }
        Ok(())
    }

    /// The `size` bytes of a name or extended header.
    fn meta(&mut self, size: u64) -> Result<Vec<u8>> {
        if size > MAX_META {
            return Err(Error::Corrupt("TAR extended header size"));
        }
        let mut out = Vec::new();
        while (out.len() as u64) < size {
            out.extend_from_slice(&self.block()?.ok_or_else(ends_early)?);
        }
        out.truncate(size as usize);
        Ok(out)
    }
}

/// Reads every header from `first`, the first block, on. Members in front of damage are kept.
fn list(mut s: Source, first: Block, budget: u64) -> Result<(Vec<Entry>, Option<&'static str>)> {
    let mut entries = Vec::new();
    match walk(&mut s, first, budget, &mut entries) {
        Ok(()) => Ok((entries, None)),
        Err(Error::Corrupt(why)) if !entries.is_empty() => Ok((entries, Some(why))),
        Err(e) => Err(e),
    }
}

fn walk(s: &mut Source, first: Block, mut budget: u64, entries: &mut Vec<Entry>) -> Result<()> {
    let mut next = Some(first);
    let (mut global, mut local) = (Extended::default(), Extended::default());
    // an extended header waits for its member
    let mut pending = false;
    loop {
        let b = match next.take() {
            Some(b) => b,
            None => match s.block()? {
                Some(b) => b,
                // programs that leave the end mark out are common enough
                None if !pending => return Ok(()),
                None => return Err(ends_early()),
            },
        };
        if b == [0; BLOCK] {
            // two of them are the end, a single one is nothing
            next = s.block()?.filter(|b| *b != [0; BLOCK]);
            if next.is_some() {
                continue;
            }
            // the checksums of a compressed stream come last
            if let Source::Stream(d) = s {
                loop {
                    let n = d.fill()?.len();
                    if n == 0 {
                        break;
                    }
                    d.consume(n);
                }
            }
            return Ok(());
        }
        if !sums_up(&b) {
            return Err(Error::Corrupt("TAR header checksum"));
        }
        let size = number(&b[124..136]).filter(|&n| n <= limits::MAX_MEMBER).ok_or(Error::Corrupt("member size"))?;
        match b[156] {
            b'x' | b'X' => local.read(&s.meta(size)?)?,
            b'g' => global.read(&s.meta(size)?)?,
            // GNU: the next member's name, and its link target
            b'L' => local.path = Some(text(&s.meta(size)?).to_vec()),
            b'K' => drop(s.meta(size)?),
            // the volume label
            b'V' => s.skip(size.next_multiple_of(BLOCK as u64))?,
            _ => {
                pending = false;
                let x = std::mem::take(&mut local);
                next = member(s, &b, size, x, &global, &mut budget, entries)?;
                continue;
            }
        }
        pending |= !matches!(b[156], b'g' | b'V');
    }
}

/// Lists the member of header `b` and skips its data. Returns the next header, if it had to be
/// read to tell that there was no data.
fn member(s: &mut Source, b: &Block, size: u64, x: Extended, global: &Extended, budget: &mut u64, entries: &mut Vec<Entry>) -> Result<Option<Block>> {
    let kind = b[156];
    let gnu = b[257..265] == *b"ustar  \0";
    let raw = x.sparse_name.or(x.path).or_else(|| global.path.clone()).unwrap_or_else(|| {
        // GNU tar and star keep other things at the end of, or in, the prefix
        let mut p = match &b[257..263] {
            b"ustar\0" if b[508..] == *b"tar\0" => text(&b[345..476]).to_vec(),
            b"ustar\0" => text(&b[345..500]).to_vec(),
            _ => Vec::new(),
        };
        if !p.is_empty() {
            p.push(b'/');
        }
        p.extend_from_slice(text(&b[..100]));
        p
    });
    // `tar -c .` puts "./" in front of everything
    let mut plain = &raw[..];
    while let Some(p) = plain.strip_prefix(b"./") {
        plain = p;
    }
    let mut e = entry(plain.to_vec());
    e.name = e.name.replace('\\', "/");
    // folders dumped with a list of their files are folders all the same
    e.is_dir = matches!(kind, b'5' | b'D') || matches!(kind, 0 | b'0') && e.name.ends_with('/');
    if e.is_dir {
        e.name.truncate(e.name.trim_end_matches('/').len());
    }
    e.is_link = matches!(kind, b'1' | b'2');
    e.attributes = number(&b[100..108]).unwrap_or(0);
    e.mtime = x.mtime.or(global.mtime).or_else(|| {
        let f = &b[136..148];
        time(if f[0] & 0x80 != 0 { binary(f)? } else { i64::try_from(number(f)?).ok()? }, 0)
    });
    e.algo = match kind {
        _ if x.sparse => b'S',
        b'D' => b'5',
        k => k,
    };
    let old_sparse = kind == b'S' && gnu;
    if old_sparse {
        // the map of a file with many pieces goes on in blocks of its own
        let mut more = b[482] != 0;
        while more {
            more = s.block()?.ok_or_else(ends_early)?[504] != 0;
        }
    }
    e.data_offset = s.pos();
    // what follows the header
    let mut data = x.size.or(global.size).unwrap_or(size);
    let mut next = None;
    if matches!(kind, b'1'..=b'6') && data > 0 {
        // links, folders and devices: some programs give a size but no data
        match s.block()? {
            Some(b) if b != [0; BLOCK] && !sums_up(&b) => data = data.saturating_sub(BLOCK as u64),
            Some(b) => (next, data) = (Some(b), 0),
            None => data = 0,
        }
    } else if !e.is_dir {
        let real = if old_sparse { number(&b[483..495]) } else { x.real_size };
        e.size = real.filter(|_| e.algo == b'S').unwrap_or(data);
    }
    if data.max(e.size) > limits::MAX_MEMBER {
        return Err(Error::Corrupt("member size"));
    }
    if matches!(s, Source::File { .. }) {
        e.packed_size = data;
    }
    let cost = (size_of::<Entry>() + e.name.len() + e.raw_name.len() + 64) as u64;
    *budget = budget.checked_sub(cost).ok_or(Error::Unsupported("a TAR with this many members"))?;
    // "./" is the folder the archive is extracted to
    let listed = !(e.is_dir && matches!(e.name.as_str(), "" | "."));
    if listed {
        entries.push(e);
    }
    if let Err(x) = s.skip(data) {
        // cut off: there is less of it than it says
        if let Some(e) = entries.last_mut().filter(|_| listed) {
            e.size_is_estimate = true;
        }
        return Err(x);
    }
    s.skip(data.next_multiple_of(BLOCK as u64) - data)?;
    Ok(next)
}

/// The member of a compressed file that is not a TAR; `d` has decoded its start.
fn single(src: &Joined, path: &Path, codec: Codec, mut d: Decoded) -> Result<Entry> {
    let name = file_name(path);
    let stem = Path::new(&name).file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let mut e = entry(stem.into_bytes());
    let len = src.len();
    e.packed_size = len;
    let mut size = None;
    match codec {
        Codec::Gzip => {
            let h = flate2::bufread::GzDecoder::new(BufReader::new(src.stream(0, len.min(256 << 10))?));
            if let Some(h) = h.header() {
                let named = h.filename().filter(|n| n.len() <= 255).map(|n| entry(n.to_vec()));
                if let Some(x) = named.filter(|x| crate::extract::is_plain_name(&x.name)) {
                    (e.name, e.raw_name, e.legacy_name) = (x.name, x.raw_name, x.legacy_name);
                }
                e.mtime = h.mtime_as_datetime();
            }
            let mut t = [0u8; 4];
            src.stream(len.saturating_sub(4), 4)?.read_exact(&mut t)?;
            let t = u64::from(u32::from_le_bytes(t));
            // The last member's size modulo 4 GB. Deflate makes at most 1032 bytes of one, and
            // hardly ever expands: anything else is another member's, or wrapped around.
            size = Some(t).filter(|&t| t <= len.saturating_mul(1032) && len <= t + t / 1000 + 1024);
            e.size_is_estimate = size.is_some();
        }
        Codec::Xz => size = xz_size(src),
        Codec::Bzip2 | Codec::Zstd => {}
    }
    e.size = match size {
        Some(s) => s,
        None => {
            loop {
                match d.fill() {
                    // to the end, or to damage: that shows when it is extracted
                    Ok([]) => break,
                    Err(_) => {
                        e.size_is_estimate = true;
                        break;
                    }
                    Ok(b) => {
                        let n = b.len();
                        d.consume(n);
                    }
                }
                if d.pos > PROBE {
                    e.size_is_estimate = true;
                    break;
                }
            }
            if e.size_is_estimate {
                // the rest probably packs as well as the start did
                let whole = u128::from(d.pos) * u128::from(len) / u128::from(d.used.load(Relaxed).max(1));
                whole.min(limits::MAX_MEMBER.into()) as u64
            } else {
                d.pos
            }
        }
    }
    .min(limits::MAX_MEMBER);
    Ok(e)
}

/// The size of an xz file's contents, from the index at the end of each of its streams.
fn xz_size(src: &Joined) -> Option<u64> {
    let read = |at: u64, n: u64| {
        let mut b = Vec::new();
        src.stream(at, n).ok()?.read_to_end(&mut b).ok()?;
        (b.len() as u64 == n).then_some(b)
    };
    let mut end = src.len();
    let mut total = 0u64;
    // a file of very many streams is measured like the others
    for _ in 0..1000 {
        let foot = read(end.checked_sub(12)?, 12)?;
        if foot[8..] == [0; 4] {
            end -= 4; // padding between streams
            continue;
        }
        let index = (u64::from(u32::from_le_bytes(foot[4..8].try_into().unwrap())) + 1) * 4;
        if &foot[10..] != b"YZ" || index > 16 << 20 {
            return None;
        }
        let at = end.checked_sub(12 + index)?;
        let b = read(at, index)?;
        let mut i = 1;
        let mut vint = || {
            let mut v = 0u64;
            for k in 0..9 {
                let c = *b.get(i)?;
                i += 1;
                v |= u64::from(c & 0x7f) << (7 * k);
                if c & 0x80 == 0 {
                    return Some(v);
                }
            }
            None
        };
        let mut packed = 0u64;
        for _ in 0..vint()? {
            packed = packed.checked_add(vint()?.checked_next_multiple_of(4)?)?;
            total = total.checked_add(vint()?)?;
        }
        end = at.checked_sub(packed)?.checked_sub(12)?;
        if end == 0 {
            return Some(total);
        }
    }
    None
}

/// Counts what is read through it.
struct Counted<R>(R, Arc<AtomicU64>);

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(b)?;
        self.1.fetch_add(n as u64, Relaxed);
        Ok(n)
    }
}

type Input = BufReader<Counted<Box<dyn Read + Send>>>;

/// gzip or bzip2 members one after the other, up to the end or to padding with zeros.
enum Members {
    Gzip(Box<flate2::bufread::GzDecoder<Input>>),
    Bzip2(bzip2::bufread::BzDecoder<Input>),
    Done,
}

impl Read for Members {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = match self {
                Members::Gzip(d) => d.read(b)?,
                Members::Bzip2(d) => d.read(b)?,
                Members::Done => 0,
            };
            if n > 0 || b.is_empty() {
                return Ok(n);
            }
            match std::mem::replace(self, Members::Done) {
                Members::Gzip(d) => {
                    if let Some(r) = another(d.into_inner())? {
                        *self = Members::Gzip(Box::new(flate2::bufread::GzDecoder::new(r)));
                    }
                }
                Members::Bzip2(d) => {
                    if let Some(r) = another(d.into_inner())? {
                        *self = Members::Bzip2(bzip2::bufread::BzDecoder::new(r));
                    }
                }
                Members::Done => return Ok(0),
            }
        }
    }
}

/// `r` when more follows than zeros.
fn another(mut r: Input) -> io::Result<Option<Input>> {
    let mut padded = false;
    loop {
        let b = r.fill_buf()?;
        let n = b.len();
        if n == 0 {
            return Ok(None);
        }
        if b.iter().any(|&c| c != 0) {
            // a member starts right behind the one before it
            return if padded || b[0] == 0 { Err(ErrorKind::InvalidData.into()) } else { Ok(Some(r)) };
        }
        r.consume(n);
        padded = true;
    }
}

/// A decompressed stream. The decoder is always asked for the same pieces, so that damage stops
/// it at the same place each time: some of them lose what they made in the call that fails.
struct Decoded {
    r: Box<dyn Read + Send>,
    buf: Vec<u8>,
    at: usize,
    filled: usize,
    /// Bytes handed out.
    pos: u64,
    /// Bytes read from the file.
    used: Arc<AtomicU64>,
}

impl Decoded {
    fn new(src: &Joined, codec: Codec) -> Result<Decoded> {
        let used = Arc::new(AtomicU64::new(0));
        let input = BufReader::with_capacity(256 << 10, Counted(src.stream(0, src.len())?, used.clone()));
        let r: Box<dyn Read + Send> = match codec {
            Codec::Gzip => Box::new(Members::Gzip(Box::new(flate2::bufread::GzDecoder::new(input)))),
            Codec::Bzip2 => Box::new(Members::Bzip2(bzip2::bufread::BzDecoder::new(input))),
            Codec::Xz => Box::new(lzma_rust2::XzReader::new_mem_limit(input, true, XZ_MEMORY_KB)),
            Codec::Zstd => Box::new(zstd::stream::read::Decoder::with_buffer(input).map_err(Error::Io)?),
        };
        Ok(Decoded { r, buf: vec![0; 128 << 10], at: 0, filled: 0, pos: 0, used })
    }

    fn refill(&mut self) -> io::Result<()> {
        if self.at == self.filled {
            (self.at, self.filled) = (0, 0);
            self.filled = self.r.read(&mut self.buf)?;
        }
        Ok(())
    }

    /// The next decoded bytes; empty at the end.
    fn fill(&mut self) -> Result<&[u8]> {
        self.refill().map_err(decode_error)?;
        Ok(&self.buf[self.at..self.filled])
    }

    fn consume(&mut self, n: usize) {
        self.at += n;
        self.pos += n as u64;
    }

    /// Fills `b`, or as much of it as there is.
    fn read_full(&mut self, b: &mut [u8]) -> Result<usize> {
        let mut n = 0;
        while n < b.len() {
            match self.read(&mut b[n..]).map_err(decode_error)? {
                0 => break,
                k => n += k,
            }
        }
        Ok(n)
    }
}

impl Read for Decoded {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.refill()?;
        let n = b.len().min(self.filled - self.at);
        b[..n].copy_from_slice(&self.buf[self.at..self.at + n]);
        self.consume(n);
        Ok(n)
    }
}

fn decode_error(e: io::Error) -> Error {
    match e.kind() {
        ErrorKind::UnexpectedEof => Error::Corrupt("compressed data ends early"),
        ErrorKind::Unsupported => Error::Unsupported("xz filter or checksum"),
        ErrorKind::Other if e.to_string().contains("too much memory") => Error::Unsupported("zstd window over 128 MB"),
        ErrorKind::InvalidData | ErrorKind::InvalidInput | ErrorKind::Other => Error::Corrupt("bad compressed data"),
        _ => Error::Io(e),
    }
}

/// Reads members' data from a compressed stream, in archive order.
pub(crate) struct Stream {
    r: Box<dyn Read + Send>,
    pos: u64,
    single: bool,
    buf: Vec<u8>,
}

impl Stream {
    pub(crate) fn open(src: &Joined, codec: Codec, single: bool, priority: Priority) -> Result<Stream> {
        let mut r: Box<dyn Read + Send> = Box::new(Decoded::new(src, codec)?);
        if src.len() > 256 << 10 {
            r = Box::new(crate::sevenz::ReadAhead::new(r, priority));
        }
        Ok(Stream { r, pos: 0, single, buf: vec![0; 256 << 10] })
    }

    /// Decodes up to `e`'s data; `idle` is called on the way and can end it.
    pub(crate) fn seek(&mut self, e: &Entry, mut idle: impl FnMut() -> Result<()>) -> Result<()> {
        let gap = e.data_offset.checked_sub(self.pos).ok_or(Error::Corrupt("TAR member order"))?;
        self.pass(gap, |_| idle())
    }

    /// Hands `e`'s data to `out`.
    pub(crate) fn copy(&mut self, e: &Entry, mut out: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        if !self.single {
            return self.pass(e.size, out);
        }
        // the stream says itself where it ends, and has checksums of its own
        loop {
            let n = self.r.read(&mut self.buf).map_err(decode_error)?;
            if n == 0 {
                break;
            }
            self.pos += n as u64;
            out(&self.buf[..n])?;
        }
        if !e.size_is_estimate && self.pos != e.size {
            return Err(Error::Corrupt("the size differs from the recorded one"));
        }
        Ok(())
    }

    fn pass(&mut self, mut n: u64, mut out: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        while n > 0 {
            let want = n.min(self.buf.len() as u64) as usize;
            let k = self.r.read(&mut self.buf[..want]).map_err(decode_error)?;
            if k == 0 {
                return Err(ends_early());
            }
            self.pos += k as u64;
            n -= k as u64;
            out(&self.buf[..k])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(number(b"0000644\0"), Some(0o644));
        assert_eq!(number(b"   644 \0"), Some(0o644));
        assert_eq!(number(b"\0\0\0\0\0\0\0\0"), Some(0));
        assert_eq!(number(b"00x0644\0"), None);
        assert_eq!(number(&[0x80, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 0]), Some(8 << 30));
        assert_eq!(number(&[0xff; 12]), None);
        assert_eq!(binary(&[0xff; 12]), Some(-1));
        assert_eq!(number(&[0x80, 0, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]), None);
    }

    #[test]
    fn times() {
        assert_eq!(pax_time(b"1500000000.25"), Some(UNIX_EPOCH + Duration::from_millis(1_500_000_000_250)));
        assert_eq!(pax_time(b"-1.5"), Some(UNIX_EPOCH - Duration::from_millis(1500)));
        assert_eq!(pax_time(b"-0.5"), Some(UNIX_EPOCH - Duration::from_millis(500)));
        assert_eq!(pax_time(b"x"), None);
        // out of the system's range
        assert_eq!(pax_time(b"-9223372036854775808"), None);
    }
}
