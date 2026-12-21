//! 7z output: LZMA2, AES-256.
//!
//! Every piece is an LZMA2 stream that starts anew, so pieces compress in parallel, and decode in
//! parallel too. Small files share one: a piece of them is a folder (a solid block) of its own,
//! and a file in several parts is one folder of joined pieces. A damaged or unwanted folder then
//! costs the others nothing.

use std::fs::File;
use std::io::Write;

use aes::Aes256;
use aes::cipher::{BlockEncrypt, KeyInit, generic_array::GenericArray};
use lzma_rust2::{Lzma2Options, Lzma2Writer, LzmaOptions};

use super::pipeline::{Assemble, Codec, Job, Out, Piece, Run, Task};
use super::{Level, Outcome, Source, random, to_filetime};
use crate::error::{Error, Result};
use crate::sevenz::*;

/// Bytes handed to the compressor at a time: how often it notices a cancellation.
const STEP: usize = 256 << 10;

/// Rounds of the key derivation, as a power of two: what 7-Zip uses.
const KEY_CYCLES: u8 = 19;

pub(super) fn write(run: &Run, file: File, level: Level, password: Option<&str>, encrypt_names: bool) -> Result<Option<File>> {
    let job = run.job;
    // bigger pieces compress better, but fewer fit in memory at a time (a dictionary bigger than
    // a piece would never fill)
    let (preset, part) = match level {
        Level::Store => (None, 16 << 20),
        Level::Fast => (Some(1), 8 << 20),
        Level::Normal => (Some(6), 16 << 20),
        Level::Best => (Some(9), 64 << 20),
    };
    let options = preset.map(|p| {
        let mut o = Lzma2Options::with_preset(p);
        if level == Level::Best {
            o.lzma_options.nice_len = LzmaOptions::NICE_LEN_MAX;
        }
        o
    });
    let key = password.map(Key::new).transpose()?;
    let codec = Lzma2 { options, part, key };
    let mut out = Out::new(file);
    out.put(&[0; 32])?; // the start header comes last
    let mut w = Writer { codec: &codec, sources: job.sources, out, folders: Vec::new(), files: Vec::new(), current: None };
    for (i, _) in job.sources.iter().enumerate().filter(|(_, s)| s.is_dir) {
        w.files.push((i, false));
        job.set(i, Outcome::Added);
    }
    let encoder = codec.options.as_ref().map_or(0, |o| u64::from(o.lzma_options.get_memory_usage()) << 10);
    run.pieces(&codec, &mut w, tasks(job.sources, part as u64), encoder + 3 * part as u64, 2)?;
    w.finish(encrypt_names)
}

/// Fills pieces with small files, and gives the big ones pieces of their own.
fn tasks(sources: &[Source], part: u64) -> Vec<Task> {
    let mut tasks = Vec::new();
    let (mut group, mut size) = (Vec::new(), 0);
    for (i, s) in sources.iter().enumerate().filter(|(_, s)| !s.is_dir) {
        if s.size > part {
            tasks.push(Task::Parts(i));
            continue;
        }
        if size + s.size > part {
            tasks.push(Task::Whole(std::mem::take(&mut group)));
            size = 0;
        }
        group.push(i);
        size += s.size;
    }
    if !group.is_empty() {
        tasks.push(Task::Whole(group));
    }
    tasks
}

struct Lzma2 {
    /// `None`: stored.
    options: Option<Lzma2Options>,
    /// Data in one piece.
    part: usize,
    key: Option<Key>,
}

struct Packed {
    data: Vec<u8>,
    /// The dictionary's size, as the format writes it.
    dict: u8,
    /// Encryption of the folder, which comes with its first piece.
    seal: Option<Cbc>,
    /// Bytes before the encryption, when the worker did that already.
    sealed: Option<u64>,
}

impl Codec for Lzma2 {
    type Packed = Packed;
    const BEFORE: usize = 0;

    fn part(&self) -> usize {
        self.part
    }

    fn pack(&self, p: &mut Piece, job: &Job) -> Result<Packed> {
        let mut at = 0;
        for m in &mut p.members {
            m.crc.update(&p.data[at..at + m.len as usize]);
            at += m.len as usize;
        }
        let whole = p.first && p.last;
        let (mut data, dict) = match &self.options {
            None => {
                p.done(job, 0, p.data.len())?;
                (std::mem::take(&mut p.data), 0)
            }
            // nothing at all to store: empty files are only listed
            Some(_) if whole && p.data.is_empty() => (Vec::new(), 0),
            Some(o) => {
                let (mut packed, dict) = compress(o, &p.data, whole, |at, n| p.done(job, at, n))?;
                if !p.last {
                    packed.pop(); // the end mark: the stream goes on with the next part
                }
                (packed, dict)
            }
        };
        let mut seal = self.key.as_ref().filter(|_| p.first).map(Key::cbc).transpose()?;
        let mut sealed = None;
        if let Some(s) = seal.as_mut().filter(|_| whole) {
            sealed = Some(data.len() as u64);
            s.apply(&mut data, true);
        }
        Ok(Packed { data, dict, seal, sealed })
    }
}

/// `data` as an LZMA2 stream, and its dictionary size as the format writes it. `fit`: this is all
/// of the data, so no bigger dictionary than that is needed.
fn compress(o: &Lzma2Options, data: &[u8], fit: bool, mut done: impl FnMut(usize, usize) -> std::io::Result<()>) -> Result<(Vec<u8>, u8)> {
    let mut o = o.clone();
    let want = if fit { (data.len() as u32).min(o.lzma_options.dict_size) } else { o.lzma_options.dict_size };
    let dict = (0..40).find(|&p| lzma2_dict(p) >= want).unwrap_or(40);
    o.lzma_options.dict_size = lzma2_dict(dict);
    let mut w = Lzma2Writer::new(Vec::with_capacity(data.len() / 2 + 1024), o);
    for (i, d) in data.chunks(STEP).enumerate() {
        w.write_all(d)?;
        done(i * STEP, d.len())?;
    }
    Ok((w.finish()?, dict))
}

struct Key {
    key: [u8; 32],
    salt: [u8; 16],
}

impl Key {
    fn new(password: &str) -> Result<Key> {
        let salt = random()?;
        // derived by the reader's own code, from the properties that it will find
        let (key, _) = aes_key(&aes_props(&salt, &[0; 16]), password, &KeyCache::default())?;
        Ok(Key { key, salt })
    }

    fn cbc(&self) -> Result<Cbc> {
        let iv = random()?;
        Ok(Cbc { cipher: Aes256::new(&self.key.into()), props: aes_props(&self.salt, &iv), prev: iv, rest: Vec::new() })
    }
}

/// Properties of the AES coder: rounds, lengths of salt and vector, and these.
fn aes_props(salt: &[u8; 16], iv: &[u8; 16]) -> Vec<u8> {
    let mut p = vec![KEY_CYCLES | 0xC0, 0xFF];
    p.extend(salt);
    p.extend(iv);
    p
}

/// AES-256-CBC over the pieces of a folder.
struct Cbc {
    cipher: Aes256,
    props: Vec<u8>,
    prev: [u8; 16],
    /// Bytes short of a block, from the piece before.
    rest: Vec<u8>,
}

impl Cbc {
    /// Encrypts what makes whole blocks; the last piece is filled up with zeros.
    fn apply(&mut self, data: &mut Vec<u8>, last: bool) {
        if !self.rest.is_empty() {
            data.splice(..0, self.rest.drain(..));
        }
        if last {
            data.resize(data.len().next_multiple_of(16), 0);
        } else {
            self.rest = data.split_off(data.len() / 16 * 16);
        }
        for b in data.chunks_exact_mut(16) {
            b.iter_mut().zip(self.prev).for_each(|(b, p)| *b ^= p);
            self.cipher.encrypt_block(GenericArray::from_mut_slice(b));
            self.prev.copy_from_slice(b);
        }
    }
}

/// A folder as the header describes it.
struct Folder {
    /// The LZMA2 dictionary; `None` when stored.
    dict: Option<u8>,
    /// AES properties.
    aes: Option<Vec<u8>>,
    /// Bytes in the archive, and before encryption.
    stored: u64,
    packed: u64,
    /// Size and checksum of each file in it.
    files: Vec<(u64, u32)>,
}

impl Folder {
    fn size(&self) -> u64 {
        self.files.iter().map(|f| f.0).sum()
    }

    /// The coders, in the order that decodes, and how they connect.
    fn put(&self, b: &mut Vec<u8>) {
        let mut coders: Vec<(&[u8], &[u8])> = Vec::new();
        if let Some(p) = &self.aes {
            coders.push((AES, p));
        }
        let dict = self.dict.map(|d| [d]);
        match &dict {
            Some(d) => coders.push((LZMA2, d)),
            None if coders.is_empty() => coders.push((COPY, &[])),
            None => {}
        }
        num(b, coders.len() as u64);
        for (id, props) in &coders {
            b.push(id.len() as u8 | if props.is_empty() { 0 } else { 0x20 });
            b.extend(*id);
            if !props.is_empty() {
                num(b, props.len() as u64);
                b.extend(*props);
            }
        }
        if coders.len() == 2 {
            b.extend([1, 0]); // the second reads what the first puts out
        }
    }

    /// The size of what each coder puts out.
    fn put_sizes(&self, b: &mut Vec<u8>) {
        if self.aes.is_some() && self.dict.is_some() {
            num(b, self.packed);
        }
        num(b, self.size());
    }
}

/// The folder being written.
struct Current {
    index: usize,
    offset: u64,
    folder: Folder,
    seal: Option<Cbc>,
    size: u64,
    crc: crc32fast::Hasher,
}

struct Writer<'a> {
    codec: &'a Lzma2,
    sources: &'a [Source],
    out: Out,
    folders: Vec<Folder>,
    /// What is in the archive, in its order: position in the sources, and whether it has data.
    files: Vec<(usize, bool)>,
    current: Option<Current>,
}

impl Assemble<Packed> for Writer<'_> {
    fn write(&mut self, p: &Piece, mut packed: Packed) -> Result<bool> {
        if p.first {
            let aes = packed.seal.as_ref().map(|s| s.props.clone());
            let dict = self.codec.options.is_some().then_some(packed.dict);
            let folder = Folder { dict, aes, stored: 0, packed: 0, files: Vec::new() };
            self.current = Some(Current { index: p.members[0].index, offset: self.out.pos, folder, seal: packed.seal, size: 0, crc: crc32fast::Hasher::new() });
        }
        let c = self.current.as_mut().ok_or(Error::Corrupt("a part without a start"))?;
        c.folder.packed += packed.sealed.unwrap_or(packed.data.len() as u64);
        if let Some(s) = c.seal.as_mut().filter(|_| packed.sealed.is_none()) {
            s.apply(&mut packed.data, p.last);
        }
        c.folder.stored += packed.data.len() as u64;
        self.out.put(&packed.data)?;
        if p.first && p.last {
            for m in &p.members {
                self.files.push((m.index, m.len > 0));
                if m.len > 0 {
                    c.folder.files.push((m.len, m.crc.clone().finalize()));
                }
            }
        } else {
            c.size += p.members[0].len;
            c.crc.combine(&p.members[0].crc);
            if p.last {
                self.files.push((c.index, true));
                c.folder.files.push((c.size, c.crc.clone().finalize()));
            }
        }
        if p.last {
            let c = self.current.take().unwrap();
            if !c.folder.files.is_empty() {
                self.folders.push(c.folder);
            }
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
    fn finish(mut self, encrypt_names: bool) -> Result<Option<File>> {
        if self.files.is_empty() {
            return Ok(None);
        }
        // the header is compressed, and maybe encrypted, like a folder; a last small header
        // tells how to read it
        let plain = self.header();
        let options = Lzma2Options::with_preset(6);
        let (mut data, dict) = compress(&options, &plain, true, |_, _| Ok(()))?;
        let mut f = Folder { dict: Some(dict), aes: None, stored: 0, packed: data.len() as u64, files: vec![(plain.len() as u64, crc32fast::hash(&plain))] };
        if let Some(k) = self.codec.key.as_ref().filter(|_| encrypt_names) {
            let mut s = k.cbc()?;
            s.apply(&mut data, true);
            f.aes = Some(s.props);
        }
        f.stored = data.len() as u64;
        let mut last = vec![K_ENCODED_HEADER];
        put_folders(&mut last, self.out.pos - 32, &[f], true);
        last.push(K_END);
        self.out.put(&data)?;

        let mut start = Vec::with_capacity(20);
        start.extend((self.out.pos - 32).to_le_bytes());
        start.extend((last.len() as u64).to_le_bytes());
        start.extend(crc32fast::hash(&last).to_le_bytes());
        self.out.put(&last)?;
        let mut h = SIGNATURE.to_vec();
        h.extend([0, 4]); // format version
        h.extend(crc32fast::hash(&start).to_le_bytes());
        h.extend(start);
        self.out.patch(0, &h)?;
        Ok(Some(self.out.finish()?))
    }

    fn header(&self) -> Vec<u8> {
        let mut b = vec![K_HEADER];
        if !self.folders.is_empty() {
            b.push(K_MAIN_STREAMS);
            put_folders(&mut b, 0, &self.folders, false);
            b.push(K_SUBSTREAMS);
            b.push(K_NUM_UNPACK);
            self.folders.iter().for_each(|f| num(&mut b, f.files.len() as u64));
            // each folder's last size follows from the others
            if self.folders.iter().any(|f| f.files.len() > 1) {
                b.push(K_SIZE);
                self.folders.iter().flat_map(|f| &f.files[..f.files.len() - 1]).for_each(|x| num(&mut b, x.0));
            }
            b.extend([K_CRC, 1]);
            self.folders.iter().flat_map(|f| &f.files).for_each(|x| b.extend(x.1.to_le_bytes()));
            b.extend([K_END, K_END]);
        }
        b.push(K_FILES);
        num(&mut b, self.files.len() as u64);
        let sources = || self.files.iter().map(|&(i, _)| &self.sources[i]);
        let empty: Vec<&(usize, bool)> = self.files.iter().filter(|f| !f.1).collect();
        if !empty.is_empty() {
            property(&mut b, K_EMPTY_STREAM, &bits(self.files.iter().map(|f| !f.1)));
            // the rest of them are folders
            property(&mut b, K_EMPTY_FILE, &bits(empty.iter().map(|f| !self.sources[f.0].is_dir)));
        }
        let mut names = vec![0]; // not in another stream
        sources().for_each(|s| names.extend(s.name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes)));
        property(&mut b, K_NAME, &names);
        let mut times = Vec::new();
        if sources().all(|s| s.mtime.is_some()) {
            times.push(1);
        } else {
            times.push(0);
            times.extend(bits(sources().map(|s| s.mtime.is_some())));
        }
        times.push(0);
        sources().filter_map(|s| s.mtime).for_each(|t| times.extend(to_filetime(t).to_le_bytes()));
        property(&mut b, K_MTIME, &times);
        let mut attributes = vec![1, 0];
        // Unix modes are in the upper half, and this bit says so
        let unix = if cfg!(unix) { 0x8000 } else { 0 };
        sources().for_each(|s| attributes.extend((s.attributes | unix).to_le_bytes()));
        property(&mut b, K_ATTRIBUTES, &attributes);
        b.extend([K_END, K_END]);
        b
    }
}

/// The packed streams, one per folder from `at` on, and the folders. `crc`: with the checksum of
/// each one's only file.
fn put_folders(b: &mut Vec<u8>, at: u64, folders: &[Folder], crc: bool) {
    b.push(K_PACK_INFO);
    num(b, at);
    num(b, folders.len() as u64);
    b.push(K_SIZE);
    folders.iter().for_each(|f| num(b, f.stored));
    b.extend([K_END, K_UNPACK_INFO, K_FOLDER]);
    num(b, folders.len() as u64);
    b.push(0); // not in another stream
    folders.iter().for_each(|f| f.put(b));
    b.push(K_UNPACK_SIZE);
    folders.iter().for_each(|f| f.put_sizes(b));
    if crc {
        b.extend([K_CRC, 1]);
        folders.iter().for_each(|f| b.extend(f.files[0].1.to_le_bytes()));
    }
    b.push(K_END);
}

fn property(b: &mut Vec<u8>, id: u8, data: &[u8]) {
    b.push(id);
    num(b, data.len() as u64);
    b.extend(data);
}

/// 7z's number: the leading one bits of the first byte count the bytes after it, and its other
/// bits are the number's highest.
fn num(b: &mut Vec<u8>, v: u64) {
    let extra = (0..8).find(|n| v < 1 << (7 * (n + 1))).unwrap_or(8);
    let ones = !(0xFFu32 >> extra) as u8;
    let high = if extra < 8 { (v >> (8 * extra)) as u8 } else { 0 };
    b.push(ones | high);
    b.extend(&v.to_le_bytes()[..extra]);
}

/// A bit per item, highest first.
fn bits(v: impl Iterator<Item = bool>) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, x) in v.enumerate() {
        if i % 8 == 0 {
            out.push(0);
        }
        if x {
            *out.last_mut().unwrap() |= 0x80 >> (i % 8);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        for (v, want) in [
            (0, vec![0]),
            (0x7F, vec![0x7F]),
            (0x80, vec![0x80, 0x80]),
            (0x3FFF, vec![0xBF, 0xFF]),
            (0x4000, vec![0xC0, 0x00, 0x40]),
            (u64::MAX, vec![0xFF; 9]),
        ] {
            let mut b = Vec::new();
            num(&mut b, v);
            assert_eq!(b, want, "{v:x}");
        }
    }
}
