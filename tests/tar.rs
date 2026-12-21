//! TAR, plain and compressed, and single compressed files. The archives are made here, apart
//! from those in `tests/data/tar`, which Windows' tar.exe made.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, UNIX_EPOCH};

use rarchive::{Archive, Entry, Error, NameEncoding, OnConflict, Outcome, Report, Sink};

/// A folder of the test's own, removed at its end.
struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("rarchive-tar-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn file(&self, name: &str, data: &[u8]) -> PathBuf {
        let p = self.0.join(name);
        std::fs::write(&p, data).unwrap();
        p
    }
    fn open(&self, name: &str, data: &[u8]) -> rarchive::Result<Archive> {
        Archive::open(self.file(name, data))
    }
    fn out(&self) -> PathBuf {
        self.0.join("out")
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const MTIME: u64 = 1_500_000_000;

fn seal(b: &mut [u8]) {
    b[148..156].fill(b' ');
    let sum: u32 = b[..512].iter().map(|&c| u32::from(c)).sum();
    b[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
}

fn header(name: &[u8], size: u64, kind: u8) -> Vec<u8> {
    let mut b = vec![0u8; 512];
    b[..name.len()].copy_from_slice(name);
    b[100..108].copy_from_slice(b"0000644\0");
    b[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
    b[136..148].copy_from_slice(format!("{MTIME:011o}\0").as_bytes());
    b[156] = kind;
    b[257..265].copy_from_slice(b"ustar\x0000");
    seal(&mut b);
    b
}

fn padded(d: &[u8]) -> Vec<u8> {
    let mut v = d.to_vec();
    v.resize(d.len().next_multiple_of(512), 0);
    v
}

fn file(name: &[u8], data: &[u8]) -> Vec<u8> {
    [header(name, data.len() as u64, b'0'), padded(data)].concat()
}

fn special(kind: u8, data: &[u8]) -> Vec<u8> {
    [header(b"extended", data.len() as u64, kind), padded(data)].concat()
}

fn pax(records: &[(&str, &[u8])]) -> Vec<u8> {
    let mut d = Vec::new();
    for (k, v) in records {
        let rest = k.len() + v.len() + 3;
        let mut len = rest + 1;
        while len != rest + len.to_string().len() {
            len = rest + len.to_string().len();
        }
        d.extend(format!("{len} {k}=").as_bytes());
        d.extend(*v);
        d.push(b'\n');
    }
    d
}

fn end() -> Vec<u8> {
    vec![0; 1024]
}

/// Bytes that don't compress.
fn noise(n: usize, mut x: u64) -> Vec<u8> {
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 32) as u8
        })
        .collect()
}

fn gz(d: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(d).unwrap();
    e.finish().unwrap()
}

fn gz_named(name: &[u8], d: &[u8]) -> Vec<u8> {
    let mut e = flate2::GzBuilder::new().filename(name).mtime(MTIME as u32).write(Vec::new(), flate2::Compression::default());
    e.write_all(d).unwrap();
    e.finish().unwrap()
}

fn bz2(d: &[u8]) -> Vec<u8> {
    let mut e = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::best());
    e.write_all(d).unwrap();
    e.finish().unwrap()
}

fn zst(d: &[u8]) -> Vec<u8> {
    let mut e = zstd::stream::write::Encoder::new(Vec::new(), 3).unwrap();
    e.include_checksum(true).unwrap();
    e.write_all(d).unwrap();
    e.finish().unwrap()
}

/// An xz stream of one block, stored: only a decoder is there in this build.
fn xz(d: &[u8]) -> Vec<u8> {
    let crc = |b: &[u8]| crc32fast::hash(b).to_le_bytes();
    let vint = |out: &mut Vec<u8>, mut v: u64| {
        while v >= 0x80 {
            out.push(v as u8 | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    };
    let mut out = b"\xfd7zXZ\0\0\x01".to_vec();
    out.extend(crc(&[0, 1]));
    // one filter, LZMA2 with a 1 MB dictionary
    let mut block = vec![2, 0, 0x21, 1, 16, 0, 0, 0];
    block.extend(crc(&block));
    let mut unpadded = block.len() as u64;
    out.extend(block);
    for (i, c) in d.chunks(1 << 16).enumerate() {
        out.push(if i == 0 { 1 } else { 2 });
        out.extend(((c.len() - 1) as u16).to_be_bytes());
        out.extend(c);
        unpadded += 3 + c.len() as u64;
    }
    out.push(0);
    unpadded += 1;
    out.resize(out.len().next_multiple_of(4), 0);
    out.extend(crc(d));
    unpadded += 4;
    let mut index = vec![0, 1];
    vint(&mut index, unpadded);
    vint(&mut index, d.len() as u64);
    index.resize(index.len().next_multiple_of(4), 0);
    index.extend(crc(&index));
    let mut foot = (index.len() as u32 / 4 - 1).to_le_bytes().to_vec();
    foot.extend([0, 1]);
    out.extend(&index);
    out.extend(crc(&foot));
    out.extend(foot);
    out.extend(b"YZ");
    out
}

type Pack = fn(&[u8]) -> Vec<u8>;
/// Every way to wrap a TAR, with a name for it.
const WRAPS: [(&str, Pack); 5] = [("a.tar", |d| d.to_vec()), ("a.tar.gz", gz), ("a.tbz2", bz2), ("a.txz", xz), ("a.tar.zst", zst)];

type Got = Vec<(String, Vec<u8>)>;

#[derive(Default)]
struct Collect(Got);
impl Sink for Collect {
    fn begin(&mut self, e: &Entry) -> std::io::Result<bool> {
        if !e.is_dir {
            self.0.push((e.name.clone(), Vec::new()));
        }
        Ok(!e.is_dir)
    }
    fn data(&mut self, b: &[u8]) -> std::io::Result<()> {
        self.0.last_mut().unwrap().1.extend_from_slice(b);
        Ok(())
    }
    fn end(&mut self, _: &Entry) -> std::io::Result<()> {
        Ok(())
    }
}

fn collect(a: &Archive) -> (Got, rarchive::Result<()>) {
    let mut c = Collect::default();
    let r = a.extract(&mut c);
    (c.0, r)
}

/// Whether damage is noticed: when opening, if it is right at the start, or else when extracting.
fn corrupt(a: rarchive::Result<Archive>) -> bool {
    matches!(a.and_then(|a| collect(&a).1), Err(Error::Corrupt(_)))
}

fn names(a: &Archive) -> Vec<&str> {
    a.entries().iter().map(|e| e.name.as_str()).collect()
}

/// Files under `d` with their data, sorted.
fn on_disk(d: &Path) -> Got {
    fn walk(d: &Path, root: &Path, out: &mut Got) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            if e.path().is_dir() {
                walk(&e.path(), root, out);
            } else {
                let name = e.path().strip_prefix(root).unwrap().to_str().unwrap().replace('\\', "/");
                out.push((name, std::fs::read(e.path()).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    if d.exists() {
        walk(d, d, &mut out);
    }
    out.sort();
    out
}

fn why(r: &Report, name: &str) -> String {
    match &r.items.iter().find(|i| i.name == name).unwrap_or_else(|| panic!("{name}")).outcome {
        Outcome::Failed(e) => format!("{e:?}"),
        o => format!("{o:?}"),
    }
}

#[test]
fn every_wrap_reads_and_extracts() {
    let long = format!("{}/ملف طويل جدا.txt", ["مجلد عميق"; 12].join("/"));
    let split = (format!("{}/x", "p".repeat(100)), "in the prefix");
    let big = noise(3 << 20, 7);
    let mut t = Vec::new();
    t.extend(header(b"folder/", 0, b'5'));
    t.extend(file(b"folder/a.txt", b"hello"));
    t.extend(file(b"folder/empty", b""));
    t.extend(file("تقرير.txt".as_bytes(), "سلام".as_bytes()));
    t.extend(special(b'L', &[long.as_bytes(), b"\0"].concat()));
    t.extend(file(b"cut short", b"gnu long name"));
    t.extend(special(b'x', &pax(&[("path", format!("pax/{long}").as_bytes()), ("mtime", b"1600000000.5"), ("size", b"5")])));
    // the header's own size is wrong: the extended one counts
    t.extend([header(b"cut short", 0, b'0'), padded(b"12345")].concat());
    let mut h = header(b"x", split.1.len() as u64, b'0');
    h[345..445].copy_from_slice(&[b'p'; 100]);
    seal(&mut h);
    t.extend([h, padded(split.1.as_bytes())].concat());
    t.extend(file(b"big.bin", &big));
    t.extend(file(b"last", &[b'z'; 512]));
    t.extend(end());

    let mut want: Got = vec![
        ("folder/a.txt".into(), b"hello".to_vec()),
        ("folder/empty".into(), vec![]),
        ("تقرير.txt".into(), "سلام".as_bytes().to_vec()),
        (long.clone(), b"gnu long name".to_vec()),
        (format!("pax/{long}"), b"12345".to_vec()),
        (split.0.clone(), split.1.as_bytes().to_vec()),
        ("big.bin".into(), big),
        ("last".into(), vec![b'z'; 512]),
    ];
    for (name, pack) in WRAPS {
        let d = Dir::new(&format!("every-{name}"));
        // the name doesn't matter: the content tells
        for name in [name, "nameless"] {
            let a = d.open(name, &pack(&t)).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(a.can_extract() && !a.needs_password() && a.damage().is_none(), "{name}");
            assert!(a.verify_password().is_ok());
            let e = &a.entries()[0];
            assert!(e.is_dir && e.name == "folder", "{name}");
            assert_eq!(e.mtime, Some(UNIX_EPOCH + Duration::from_secs(MTIME)));
            let pax = a.entries().iter().find(|e| e.name.starts_with("pax/")).unwrap();
            assert_eq!(pax.mtime, Some(UNIX_EPOCH + Duration::from_millis(1_600_000_000_500)));
            let (got, r) = collect(&a);
            r.unwrap();
            assert!(got == want, "{name}: {:?}", got.iter().map(|g| (&g.0, g.1.len())).collect::<Vec<_>>());
        }
        let a = Archive::open(d.0.join(name)).unwrap();
        for threads in [1, 8] {
            let out = d.0.join(format!("out{threads}"));
            let (bytes, files) = (AtomicU64::new(0), AtomicU64::new(0));
            let r = a
                .extractor()
                .threads(threads)
                .progress(|p| {
                    bytes.fetch_max(p.bytes, Relaxed);
                    files.fetch_max(p.files as u64, Relaxed);
                    assert!(p.bytes <= p.total_bytes && p.total_files == 8);
                })
                .run(&out)
                .unwrap();
            assert_eq!((r.extracted(), r.failures().count()), (8, 0), "{name}");
            want.sort();
            assert!(on_disk(&out) == want, "{name}");
            assert_eq!(bytes.load(Relaxed), want.iter().map(|w| w.1.len() as u64).sum::<u64>());
            assert_eq!(files.load(Relaxed), 8);
            let t = std::fs::metadata(out.join("folder/a.txt")).unwrap().modified().unwrap();
            assert_eq!(t, UNIX_EPOCH + Duration::from_secs(MTIME));
            assert_eq!(a.extractor().existing(&out).unwrap().len(), 8);
            let again = a.extractor().run(&out).unwrap();
            assert!(again.items.iter().filter(|i| !i.is_dir).all(|i| matches!(i.outcome, Outcome::Exists)));
        }
        // one member out of the middle
        let one = d.0.join("one");
        let r = a.extractor().select(|e| e.name == "last").run(&one).unwrap();
        assert_eq!((r.items.len(), on_disk(&one).len()), (1, 1), "{name}");
        want = collect(&a).0;
    }
}

#[test]
fn old_tars_and_odd_headers() {
    let d = Dir::new("old");
    // v7: no magic number
    let mut h = header(b"v7.txt", 3, 0);
    h[257..265].fill(0);
    seal(&mut h);
    let v7 = [h, padded(b"old"), end()].concat();
    let a = d.open("v7", &v7).unwrap();
    assert_eq!(collect(&a).0, [("v7.txt".to_string(), b"old".to_vec())]);

    // sums of signed bytes, base-256 sizes, contiguous files, folders without a type flag
    let mut h = header("é".as_bytes(), 3, b'7');
    h[124..136].copy_from_slice(&[0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3]);
    h[148..156].fill(b' ');
    let sum: i32 = h.iter().map(|&c| i32::from(c as i8)).sum();
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    let t = [h, padded(b"abc"), file(b"dir/", b""), end()].concat();
    let a = d.open("odd", &t).unwrap();
    assert_eq!(names(&a), ["é", "dir"]);
    assert!(a.entries()[1].is_dir);
    assert_eq!(collect(&a).0, [("é".to_string(), b"abc".to_vec())]);

    // no end mark, "./" in front, a global header, a volume label, one lone empty block
    let t = [
        special(b'g', &pax(&[("comment", b"by git"), ("mtime", b"1400000000")])),
        header(b"label", 0, b'V'),
        header(b"./", 0, b'5'),
        file(b"./a", b"1"),
        vec![0; 512],
        file(b"./d/b", b"2"),
    ]
    .concat();
    let a = d.open("git.tar", &t).unwrap();
    assert_eq!(names(&a), ["a", "d/b"]);
    assert_eq!(a.entries()[0].mtime, Some(UNIX_EPOCH + Duration::from_secs(1_400_000_000)));
    assert_eq!(collect(&a).0.len(), 2);

    // nothing in it
    for (name, pack) in WRAPS {
        let a = d.open(name, &pack(&vec![0; 10240])).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert!(a.entries().is_empty() && collect(&a).1.is_ok(), "{name}");
        assert!(a.extractor().run(d.out()).unwrap().items.is_empty());
    }
    assert!(matches!(d.open("zeros.bin", &vec![0; 10240]), Err(Error::NotArchive)));
}

#[test]
fn legacy_names() {
    let d = Dir::new("names");
    // "تقرير.txt" and "سلام" in code page 1256
    let t = [file(b"\xca\xde\xd1\xed\xd1.txt", b"1"), file(b"./\xd3\xe1\xc7\xe3", b"2"), end()].concat();
    let mut a = d.open("a.tar", &t).unwrap();
    assert_eq!(a.set_name_encoding(NameEncoding::Auto), Some(NameEncoding::Cp1256));
    assert_eq!(names(&a), ["تقرير.txt", "سلام"]);
    let mut a = d.open("b.gz", &gz_named(b"\xca\xde\xd1\xed\xd1.txt", b"1")).unwrap();
    assert_eq!(a.set_name_encoding(NameEncoding::Auto), Some(NameEncoding::Cp1256));
    assert_eq!(names(&a), ["تقرير.txt"]);
}

#[test]
fn links_and_devices_are_not_created() {
    let link = |kind, size: u64| {
        let mut h = header(b"link", size, kind);
        h[157..163].copy_from_slice(b"target");
        seal(&mut h);
        h
    };
    let mut sparse = header(b"sparse", 512, b'S');
    sparse[257..265].copy_from_slice(b"ustar  \0");
    sparse[482] = 1; // the map goes on in one more block
    sparse[483..495].copy_from_slice(b"00000100000\0");
    seal(&mut sparse);
    let t = [
        file(b"target", b"data"),
        special(b'K', b"some/target\0"),
        link(b'2', 0),
        link(b'1', 0),
        link(b'1', 4), // a size without data
        file(b"between", b"1"),
        [link(b'1', 700), noise(1024, 3)].concat(), // and one with it
        header(b"device", 0, b'3'),
        header(b"pipe", 0, b'6'),
        [sparse, vec![0; 512], vec![9; 512]].concat(),
        special(b'x', &pax(&[("GNU.sparse.major", b"1"), ("GNU.sparse.name", b"new sparse"), ("GNU.sparse.realsize", b"9999"), ("path", b"GNUSparseFile.1/x")])),
        file(b"x", b"map and data"),
        file(b"after", b"2"),
        end(),
    ]
    .concat();
    for (name, pack) in WRAPS {
        let d = Dir::new(&format!("links-{name}"));
        let a = d.open(name, &pack(&t)).unwrap();
        assert_eq!(names(&a), ["target", "link", "link", "link", "between", "link", "device", "pipe", "sparse", "new sparse", "after"]);
        assert!(a.entries().iter().all(|e| e.is_link == (e.name == "link")));
        assert_eq!((a.entries()[8].size, a.entries()[9].size), (32768, 9999));
        assert!(matches!(a.unsupported(), Some((e, Error::Unsupported(_))) if e.name == "device"));
        let r = a.extractor().run(d.out()).unwrap();
        assert_eq!(on_disk(&d.out()).iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["after", "between", "target"], "{name}");
        assert_eq!(why(&r, "link"), "Link");
        for n in ["device", "pipe", "sparse", "new sparse"] {
            assert!(why(&r, n).starts_with("Unsupported"), "{name}: {n}");
        }
    }
}

#[test]
fn hostile_paths_stay_inside() {
    let t = [file(b"../up", b"1"), file(b"a/../../up", b"1"), file(b"/abs/x", b"2"), file(b"C:\\win\\y", b"3"), file(b"..\\back", b"1"), file(b"ok", b"4"), end()].concat();
    for (name, pack) in WRAPS {
        let d = Dir::new(&format!("paths-{name}"));
        let r = d.open(name, &pack(&t)).unwrap().extractor().run(d.out()).unwrap();
        let got: Vec<_> = on_disk(&d.out()).into_iter().map(|f| f.0).collect();
        assert_eq!(got, ["C_/win/y", "abs/x", "ok"], "{name}");
        assert_eq!(r.failures().count(), 3, "{name}");
        // nothing but the archive and the destination
        assert_eq!(std::fs::read_dir(&d.0).unwrap().count(), 2, "{name}");
    }
}

#[test]
fn damage_keeps_what_is_in_front() {
    let big = noise(300_000, 5);
    let good = [file(b"one", b"1"), file(b"two", &big), file(b"three", &noise(300_000, 6)), file(b"four", b"4"), end()].concat();
    let third = 512 + 512 + 512 + big.len().next_multiple_of(512);
    for (name, pack) in WRAPS {
        let d = Dir::new(&format!("damage-{name}"));
        // the TAR ends inside the third member
        let a = d.open(name, &pack(&good[..third + 5000])).unwrap();
        assert_eq!(names(&a), ["one", "two", "three"], "{name}");
        assert!(matches!(a.damage(), Some(Error::Corrupt(_))), "{name}");
        let (got, r) = collect(&a);
        assert!(matches!(r, Err(Error::Corrupt(_))), "{name}");
        assert!(got[1].1 == big);
        let r = a.extractor().run(d.out()).unwrap();
        assert_eq!((r.extracted(), r.failures().count(), r.items.len()), (2, 1, 3), "{name}");
        assert!(why(&r, "three").starts_with("Corrupt"), "{name}");
        assert_eq!(on_disk(&d.out()).len(), 2);

        // a damaged header behind the second member: the archive is what failed
        let mut bad = good.clone();
        bad[third + 5] ^= 0x40;
        let a = d.open(name, &pack(&bad)).unwrap();
        assert_eq!(names(&a), ["one", "two"], "{name}");
        assert!(matches!(collect(&a).1, Err(Error::Corrupt(_))), "{name}");
        assert!(matches!(a.extract_parallel(4, Collect::default), Err(Error::Corrupt(_))), "{name}");
        let out = d.0.join("second");
        let r = a.extractor().run(&out).unwrap();
        assert_eq!((r.extracted(), r.items.len()), (2, 3), "{name}");
        let last = r.items.last().unwrap();
        assert!(last.name == name && last.index == 2 && matches!(last.outcome, Outcome::Failed(Error::Corrupt(_))), "{name}");
        // who wants just a good one isn't troubled
        let r = a.extractor().select(|e| e.name == "one").on_conflict(OnConflict::Replace).run(&out).unwrap();
        assert_eq!((r.extracted(), r.items.len()), (1, 1), "{name}");

        // a damaged first header
        let mut bad = good.clone();
        bad[5] ^= 0x40;
        assert!(matches!(d.open(name, &pack(&bad)), Err(Error::Corrupt(_))), "{name}");

        if name != "a.tar" {
            // the file itself is cut
            let packed = pack(&good);
            let cut = &packed[..packed.len() * 3 / 4];
            assert!(corrupt(d.open(name, cut)) && corrupt(d.open(name, &packed[..20])), "{name}");
            // (bzip2 decodes blocks of 900 KB, whole or not at all)
            if name != "a.tbz2" {
                let a = d.open(name, cut).unwrap();
                assert!(a.damage().is_some() && names(&a) == ["one", "two", "three"], "{name}");
                let out = d.0.join("cut");
                let r = a.extractor().run(&out).unwrap();
                assert_eq!((r.extracted(), r.failures().count()), (2, 1), "{name}");
                assert!(on_disk(&out)[1].1 == big, "{name}");
            }
        }
    }
}

#[test]
fn checksums_are_verified() {
    let d = Dir::new("sums");
    let data = noise(700_000, 21);
    let tar = [file(b"a", &data), end()].concat();
    type At = fn(usize) -> usize;
    // where each format keeps the checksum of the data
    let cases: [(&str, Pack, At); 4] = [("gz", gz, |n| n - 8), ("bz2", bz2, |_| 10), ("xz", xz, |n| n - 12 - 12 - 4), ("zst", zst, |n| n - 4)];
    for (x, pack, at) in cases {
        let mut p = pack(&data);
        let i = at(p.len());
        assert!(d.open(&format!("ok.{x}"), &p).unwrap().extract(&mut Collect::default()).is_ok());
        p[i] ^= 1;
        assert!(corrupt(d.open(&format!("f.{x}"), &p)), "{x}");
        // (bzip2 checks its block before it hands out any of it: nothing opens)
        if x != "bz2" {
            let r = d.open(&format!("f.{x}"), &p).unwrap().extractor().run(d.out()).unwrap();
            assert!(why(&r, "f").starts_with("Corrupt"), "{x}");
            assert!(on_disk(&d.out()).is_empty(), "{x}");
        }

        let mut p = pack(&tar);
        let i = at(p.len());
        p[i] ^= 1;
        match d.open(&format!("t.tar.{x}"), &p) {
            Ok(a) => assert!(matches!(a.damage(), Some(Error::Corrupt(_))) && a.extractor().run(d.0.join(x)).unwrap().failures().count() == 1, "{x}"),
            Err(e) => assert!(matches!(e, Error::Corrupt(_)), "{x}: {e:?}"),
        }
    }
}

#[test]
fn single_files() {
    let d = Dir::new("single");
    let data = noise(2 << 20, 11);
    for (x, pack) in [("gz", gz as Pack), ("bz2", bz2), ("xz", xz), ("zst", zst)] {
        for data in [&data[..], b"tiny", b""] {
            let a = d.open(&format!("بيانات.csv.{x}"), &pack(data)).unwrap_or_else(|e| panic!("{x}: {e}"));
            assert_eq!(names(&a), ["بيانات.csv"]);
            assert_eq!(a.entries()[0].size, data.len() as u64, "{x}");
            assert_eq!(a.entries()[0].size_is_estimate, x == "gz");
            assert!(collect(&a).0[0].1 == data, "{x}");
            let r = a.extractor().on_conflict(OnConflict::Replace).run(d.out()).unwrap();
            assert_eq!(r.extracted(), 1, "{x}");
            assert!(std::fs::read(d.out().join("بيانات.csv")).unwrap() == data);
        }
        // several members, one after the other
        let whole = [&data[..], b"second", b"", b"third"].concat();
        let a = d.open(&format!("m.{x}"), &[pack(&data), pack(b"second"), pack(b""), pack(b"third")].concat()).unwrap();
        assert!(collect(&a).0[0].1 == whole, "{x}");
        assert_eq!(a.entries()[0].size, whole.len() as u64, "{x}");
        // cut off
        let p = pack(&data);
        assert!(corrupt(d.open(&format!("c.{x}"), &p[..p.len() / 2])), "{x}");
        // zeros behind it are padding
        if x != "zst" {
            assert!(collect(&d.open(&format!("p.{x}"), &[pack(b"x"), vec![0; 512]].concat()).unwrap()).1.is_ok(), "{x}");
        }
        assert!(corrupt(d.open(&format!("g.{x}"), &[pack(b"x"), b"garbage".to_vec()].concat())), "{x}");
    }
}

#[test]
fn members_of_a_compressed_tar() {
    let d = Dir::new("multi");
    let big = noise(300_000, 9);
    let tar = [file(b"a", &big), file(b"b", &big), end()].concat();
    for (name, pack) in &WRAPS[1..] {
        let parts: Vec<u8> = tar.chunks(100_000).flat_map(pack).collect();
        let a = d.open(name, &parts).unwrap();
        assert_eq!(names(&a), ["a", "b"], "{name}");
        let (got, r) = collect(&a);
        assert!(r.is_ok() && got[0].1 == big && got[1].1 == big, "{name}");
    }
    // split into numbered parts, and opened by any of them
    let p = gz(&tar);
    d.file("s.tar.gz.001", &p[..100_000]);
    d.file("s.tar.gz.002", &p[100_000..]);
    for n in ["s.tar.gz.001", "s.tar.gz.002"] {
        assert!(collect(&Archive::open(d.0.join(n)).unwrap()).0[1].1 == big);
    }
}

#[test]
fn gzip_names_and_times() {
    let d = Dir::new("gzname");
    for (given, want) in [
        (&b"inside.txt"[..], "inside.txt"),
        ("اسم.txt".as_bytes(), "اسم.txt"),
        (b"../up", "file.dat"),
        (b"/etc/x", "file.dat"),
        (b"C:x", "file.dat"),
        (b"a\\b", "file.dat"),
        (b"..", "file.dat"),
        (b"NUL", "file.dat"),
        (b"", "file.dat"),
    ] {
        let a = d.open("file.dat.gz", &gz_named(given, b"1")).unwrap();
        assert_eq!(names(&a), [want]);
        assert_eq!(a.entries()[0].mtime, Some(UNIX_EPOCH + Duration::from_secs(MTIME)));
    }
}

#[test]
fn gzip_size_is_only_a_hint() {
    let d = Dir::new("hint");
    let data = noise(3 << 20, 13);
    // too small, too big, absurd: the file is good all the same. The decoder checks the field, so
    // it is the last of two members that lies about the whole
    let last = gz(b"0123456789");
    let a = d.open("small.gz", &[gz(&data), last.clone()].concat()).unwrap();
    let r = a.extractor().progress(|p| assert!(p.bytes <= p.total_bytes)).run(d.out()).unwrap();
    assert_eq!(r.extracted(), 1);
    assert!(std::fs::read(d.out().join("small")).unwrap() == [&data[..], b"0123456789"].concat());

    // compressible, so the last member's ten bytes look possible for the whole
    let zeros = vec![0; 5 << 20];
    let a = d.open("under.gz", &[gz(&zeros), gz(&[7; 6000])].concat()).unwrap();
    assert!(a.entries()[0].size < 1 << 20 && a.entries()[0].size_is_estimate);
    assert_eq!(a.extractor().run(d.out()).unwrap().extracted(), 1);
    assert_eq!(std::fs::metadata(d.out().join("under")).unwrap().len(), (5 << 20) + 6000);

    // forged: gzip itself refuses that
    for forged in [0u32, 1, u32::MAX] {
        let mut p = gz(&data);
        let n = p.len();
        p[n - 4..].copy_from_slice(&forged.to_le_bytes());
        assert!(corrupt(d.open("forged.gz", &p)));
    }
}

#[test]
fn others_keep_their_files() {
    // a TAR whose last member is a ZIP is a TAR
    let d = Dir::new("others");
    let zip = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/zip/deflate.zip")).unwrap();
    let a = d.open("a.tar", &[file(b"in.zip", &zip), end()].concat()).unwrap();
    assert_eq!(names(&a), ["in.zip"]);
    // a ZIP behind a few bytes that look like gzip is a ZIP
    let a = d.open("b.zip", &[b"\x1f\x8b\x08\x00garbage, not gzip".to_vec(), zip].concat()).unwrap();
    assert!(a.entries().len() > 1);
    // plain text, a program
    assert!(matches!(d.open("x.tar", b"just some text, no archive at all"), Err(Error::NotArchive)));
    assert!(matches!(d.open("x.exe", &[b"MZ".to_vec(), noise(4096, 1)].concat()), Err(Error::NotArchive)));
}

#[test]
fn a_cancel_stops_a_stream() {
    let d = Dir::new("cancel");
    let tar: Vec<u8> = (0..200).flat_map(|i| file(format!("f{i}").as_bytes(), &noise(20_000, i + 1))).chain(file(b"big", &noise(4 << 20, 3))).chain(end()).collect();
    for (name, pack) in WRAPS {
        let a = d.open(name, &pack(&tar)).unwrap();
        let (stop, n) = (AtomicBool::new(false), AtomicU64::new(0));
        let out = d.0.join(format!("out-{name}"));
        let r = a.extractor().threads(4).cancel(&stop).progress(|_| if n.fetch_add(1, Relaxed) == 20 { stop.store(true, Relaxed) }).run(&out).unwrap();
        assert!(r.cancelled && r.extracted() < 201, "{name}");
        assert!(r.items.iter().any(|i| matches!(i.outcome, Outcome::Cancelled)), "{name}");
        assert_eq!(on_disk(&out).len(), r.extracted(), "{name}");
    }
}

/// Bombs: many headers, and a member that says it is huge.
#[test]
fn bombs_are_bounded() {
    let d = Dir::new("bomb");
    // a member of 1 PB that isn't there
    let mut h = header(b"huge", 0, b'0');
    h[124..136].copy_from_slice(&[0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    h[129] = 4;
    seal(&mut h);
    let t = [file(b"good", b"1"), h.clone(), vec![0; 5000]].concat();
    for (name, pack) in WRAPS {
        let a = d.open(name, &pack(&t)).unwrap();
        let out = d.0.join(format!("out-{name}"));
        let r = a.extractor().run(&out).unwrap();
        assert_eq!((r.extracted(), r.failures().count()), (1, 1), "{name}");
    }
    // more than a petabyte
    h[128] = 1;
    seal(&mut h);
    assert!(matches!(d.open("a.tar", &[h, end()].concat()), Err(Error::Corrupt(_))));
    // a name of 100 MB
    let mut h = header(b"name", 100 << 20, b'L');
    seal(&mut h);
    assert!(matches!(d.open("a.tar", &[h, vec![b'x'; 5000]].concat()), Err(Error::Corrupt(_))));
    // two million empty files in 100 KB
    let one = file(&[b'n'; 100], b"").repeat(2000);
    let mut e = zstd::stream::write::Encoder::new(Vec::new(), 1).unwrap();
    for _ in 0..1000 {
        e.write_all(&one).unwrap();
    }
    let p = e.finish().unwrap();
    assert!(p.len() < 1 << 20);
    assert!(matches!(d.open("a.tar.zst", &p), Err(Error::Unsupported(_))));
}

/// Takes up to 64 MB, like a caller with a limit of its own.
struct Limited(u64);
impl Sink for Limited {
    fn begin(&mut self, _: &Entry) -> std::io::Result<bool> {
        Ok(true)
    }
    fn data(&mut self, b: &[u8]) -> std::io::Result<()> {
        self.0 += b.len() as u64;
        if self.0 > 64 << 20 { Err(std::io::Error::other("limit")) } else { Ok(()) }
    }
    fn end(&mut self, _: &Entry) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn mutated_input_does_not_panic() {
    // the crate turns a panic in a decoder into an error: count them before it does
    static PANICS: AtomicU64 = AtomicU64::new(0);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        PANICS.fetch_add(1, Relaxed);
        hook(p);
    }));
    let d = Dir::new("mutated");
    let t = [
        header(b"folder/", 0, b'5'),
        special(b'x', &pax(&[("path", b"some/long/path"), ("size", b"5"), ("mtime", b"1.5"), ("GNU.sparse.name", b"")])),
        file(b"a", b"12345"),
        special(b'L', b"long name\0"),
        file(b"b", &noise(3000, 1)),
        header(b"link", 0, b'2'),
        file(b"c", &b"text ".repeat(1000)),
        end(),
    ]
    .concat();
    let mut x = 88172645463325252u64;
    let mut rnd = |n: usize| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x % n as u64) as usize
    };
    let mut opened = 0;
    for (name, pack) in WRAPS {
        let good = pack(&t);
        for round in 0..150 {
            let mut p = good.clone();
            if round % 3 == 0 && name != "a.tar" {
                // damage inside, whole outside
                let mut t = t.clone();
                for _ in 0..1 + rnd(4) {
                    let i = rnd(t.len());
                    t[i] = rnd(256) as u8;
                }
                for h in (0..t.len()).step_by(512).filter(|h| t[h + 257..h + 262] == *b"ustar").collect::<Vec<_>>() {
                    seal(&mut t[h..h + 512]);
                }
                p = pack(&t);
            } else {
                for _ in 0..1 + rnd(6) {
                    let i = rnd(p.len());
                    p[i] = rnd(256) as u8;
                }
                if name == "a.tar" && round % 2 == 0 {
                    for h in (0..p.len()).step_by(512).filter(|h| p[h + 257..h + 262] == *b"ustar").collect::<Vec<_>>() {
                        seal(&mut p[h..h + 512]);
                    }
                }
                if round % 7 == 0 {
                    p.truncate(rnd(p.len()));
                }
            }
            if let Ok(mut a) = d.open(name, &p) {
                opened += 1;
                a.set_name_encoding(NameEncoding::Auto);
                let _ = (a.unsupported(), a.verify_password());
                let _ = a.extract(&mut Limited(0));
                let _ = a.extract_parallel(3, || Limited(0));
            }
        }
        // nothing but noise behind a good start
        for round in 0..100 {
            let mut p = good[..good.len().min(8 + rnd(64))].to_vec();
            p.extend(noise(rnd(5000), round + 1));
            if let Ok(a) = d.open(name, &p) {
                let _ = a.extract(&mut Limited(0));
            }
        }
    }
    assert!(opened > 100, "{opened}");
    assert_eq!(PANICS.load(Relaxed), 0);
}

/// Archives made by bsdtar (`C:\Windows\System32\tar.exe`), see the README there.
#[test]
fn windows_tar() {
    let d = Dir::new("windows");
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/tar");
    let mut seen = 0;
    for f in std::fs::read_dir(data).unwrap().flatten().map(|f| f.path()).filter(|f| f.extension().is_some_and(|x| x != "md")) {
        let mut a = Archive::open(&f).unwrap_or_else(|e| panic!("{f:?}: {e}"));
        // GNU's format has no place for Unicode: bsdtar writes the console's code page
        let gnu = f.ends_with("plain-gnu.tar");
        assert_eq!(a.set_name_encoding(NameEncoding::Auto), gnu.then_some(NameEncoding::Cp720), "{f:?}");
        assert!(a.damage().is_none() && a.can_extract(), "{f:?}");
        let out = d.0.join(f.file_name().unwrap()).join("out");
        let r = a.extractor().run(&out).unwrap();
        assert_eq!((r.extracted(), r.failures().count()), (4, 0), "{f:?}");
        let got = on_disk(&out);
        let names: Vec<_> = got.iter().map(|g| g.0.as_str()).collect();
        let long = format!("مجلد/{}.txt", "اسم طويل ".repeat(13).trim_end());
        assert_eq!(names, ["empty", "numbers.txt", &long, "مجلد/ملف.txt"], "{f:?}");
        let numbers: String = (0..5000).map(|i| format!("{i}\n")).collect();
        assert!(got[0].1.is_empty() && got[1].1 == numbers.as_bytes() && got[2].1 == b"long" && got[3].1 == "مرحبا".as_bytes(), "{f:?}");
        seen += 1;
    }
    assert_eq!(seen, 6);
}
