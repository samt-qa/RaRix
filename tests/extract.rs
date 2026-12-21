//! Extraction to disk: safe names, existing files, damaged members, times, cancelling.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, UNIX_EPOCH};

use rarchive::{Archive, Error, NameEncoding, OnConflict, Outcome, Report};

/// A folder of the test's own, removed at its end.
struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("rarchive-extract-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn out(&self) -> PathBuf {
        self.0.join("out")
    }
    fn zip(&self, members: &[(&[u8], &[u8])]) -> Archive {
        let p = self.0.join("a.zip");
        std::fs::write(&p, zip(members, |_| 0)).unwrap();
        Archive::open(p).unwrap()
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const DOS_TIME: u32 = (2020 - 1980) << 25 | 5 << 21 | 17 << 16 | 10 << 11 | 30 << 5;

/// A ZIP of stored members; `attr` gives each one's Unix mode.
fn zip(members: &[(&[u8], &[u8])], attr: impl Fn(usize) -> u32) -> Vec<u8> {
    let (mut out, mut cd) = (Vec::new(), Vec::new());
    for (i, (name, data)) in members.iter().enumerate() {
        let at = out.len() as u32;
        let mut h = Vec::new();
        h.extend([20, 0, 0, 0, 0, 0]);
        h.extend(DOS_TIME.to_le_bytes());
        h.extend(crc32fast::hash(data).to_le_bytes());
        h.extend((data.len() as u32).to_le_bytes());
        h.extend((data.len() as u32).to_le_bytes());
        h.extend((name.len() as u16).to_le_bytes());
        h.extend([0, 0]);
        out.extend(b"PK\x03\x04");
        out.extend(&h);
        out.extend(*name);
        out.extend(*data);
        cd.extend(b"PK\x01\x02");
        cd.extend([20, 3]); // made on Unix
        cd.extend(&h);
        cd.extend([0; 6]);
        cd.extend((attr(i) << 16).to_le_bytes());
        cd.extend(at.to_le_bytes());
        cd.extend(*name);
    }
    let at = out.len() as u32;
    out.extend(&cd);
    out.extend(b"PK\x05\x06\0\0\0\0");
    out.extend((members.len() as u16).to_le_bytes());
    out.extend((members.len() as u16).to_le_bytes());
    out.extend((cd.len() as u32).to_le_bytes());
    out.extend(at.to_le_bytes());
    out.extend([0, 0]);
    out
}

/// Every file under `d`, relative, sorted.
fn files(d: &Path) -> Vec<String> {
    fn walk(d: &Path, root: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            if e.path().is_dir() {
                walk(&e.path(), root, out);
            } else {
                out.push(e.path().strip_prefix(root).unwrap().to_str().unwrap().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(d, d, &mut out);
    out.sort();
    out
}

fn failed(r: &Report) -> Vec<&str> {
    r.failures().map(|(i, _)| i.name.as_str()).collect()
}

#[test]
fn bad_names_lose_nothing_and_stay_inside() {
    let d = Dir::new("names");
    let a = d.zip(&[(b"NUL", b"1"), (b"a?b.txt", b"2"), (b"x.txt:s", b"3"), (b"../evil.txt", b"4"), (b"/abs.txt", b"5"), (b"d/ok.txt", b"6"), (b"dir/", b"")]);
    let r = a.extractor().run(d.out()).unwrap();
    assert_eq!(files(&d.out()), ["_NUL", "a_b.txt", "abs.txt", "d/ok.txt", "x.txt_s"]);
    assert_eq!(std::fs::read(d.out().join("_NUL")).unwrap(), b"1");
    assert!(d.out().join("dir").is_dir());
    assert!(!d.0.join("evil.txt").exists());
    assert_eq!(failed(&r), ["../evil.txt"]);
    assert_eq!(r.extracted(), 5);
}

#[test]
fn clashing_members_are_all_kept() {
    let d = Dir::new("clash");
    let a = d.zip(&[(b"a.txt", b"1"), (b"a.txt", b"2"), (b"x", b"3"), (b"x/y", b"4"), (b"q?", b"5"), (b"q*", b"6")]);
    let r = a.extractor().on_conflict(OnConflict::Replace).run(d.out()).unwrap();
    assert_eq!(r.extracted(), 6);
    assert_eq!(files(&d.out()), ["a (2).txt", "a.txt", "q_", "q_ (2)", "x (2)", "x/y"]);
    if cfg!(windows) {
        let a = d.zip(&[(b"A.txt", b"1"), (b"a.TXT", b"2")]);
        assert_eq!(a.extractor().run(d.0.join("case")).unwrap().extracted(), 2);
        assert_eq!(files(&d.0.join("case")).len(), 2);
    }
}

#[test]
fn existing_files() {
    let d = Dir::new("existing");
    let a = d.zip(&[(b"keep.txt", b"new")]);
    std::fs::create_dir_all(d.out()).unwrap();
    let f = d.out().join("keep.txt");
    std::fs::write(&f, "old").unwrap();
    let r = a.extractor().run(d.out()).unwrap();
    assert!(matches!(r.items[0].outcome, Outcome::Exists));
    assert_eq!(std::fs::read(&f).unwrap(), b"old");
    let r = a.extractor().on_conflict(OnConflict::Rename).run(d.out()).unwrap();
    assert!(r.items[0].renamed);
    assert_eq!(std::fs::read(&f).unwrap(), b"old");
    assert_eq!(std::fs::read(d.out().join("keep (2).txt")).unwrap(), b"new");
    let mut asked = 0;
    let x = a.extractor().ask(|_, p| {
        assert_eq!(p, f);
        asked += 1;
        OnConflict::Replace
    });
    x.run(d.out()).unwrap();
    assert_eq!(asked, 1);
    assert_eq!(std::fs::read(&f).unwrap(), b"new");
    assert_eq!(files(&d.out()).len(), 2);
}

/// A damaged member leaves nothing behind (small or big), keeps the file it would have replaced,
/// and doesn't stop the others.
#[test]
fn existing_files_are_known_before() {
    let d = Dir::new("before");
    let a = d.zip(&[(b"a?.txt", b"1"), (b"d/b.txt", b"2"), (b"c.txt", b"3"), (b"c.txt", b"4"), (b"../a.zip", b"5"), (b"e.txt", b"6")]);
    assert!(a.extractor().existing(d.out()).unwrap().is_empty());
    assert!(!d.out().exists(), "only looks");
    a.extractor().select(|e| e.name != "e.txt").run(d.out()).unwrap();
    let names = |x: rarchive::Extractor| -> Vec<String> { x.existing(d.out()).unwrap().iter().map(|p| p.file_name().unwrap().to_str().unwrap().to_string()).collect() };
    assert_eq!(names(a.extractor()), ["a_.txt", "b.txt", "c.txt"]);
    assert_eq!(names(a.extractor().select(|e| e.name == "c.txt")), ["c.txt"]);
}

#[test]
fn damaged_members() {
    let d = Dir::new("damaged");
    let big = vec![b'B'; 3 << 20];
    let mut z = zip(&[(b"small.txt", b"HELLO"), (b"big.bin", &big), (b"old.txt", b"OLDER"), (b"after.txt", b"fine")], |_| 0);
    for find in [&b"HELLO"[..], &big[..64], b"OLDER"] {
        let at = z.windows(find.len()).position(|w| w == find).unwrap();
        z[at] ^= 1;
    }
    std::fs::write(d.0.join("a.zip"), z).unwrap();
    std::fs::create_dir_all(d.out()).unwrap();
    std::fs::write(d.out().join("old.txt"), "mine").unwrap();
    let a = Archive::open(d.0.join("a.zip")).unwrap();
    let r = a.extractor().on_conflict(OnConflict::Replace).run(d.out()).unwrap();
    assert_eq!(failed(&r), ["small.txt", "big.bin", "old.txt"]);
    assert!(r.failures().all(|(_, e)| matches!(e, Error::BadChecksum(_))));
    assert_eq!(files(&d.out()), ["after.txt", "old.txt"]);
    assert_eq!(std::fs::read(d.out().join("old.txt")).unwrap(), b"mine");
}

#[test]
fn links_are_not_created() {
    let d = Dir::new("links");
    let p = d.0.join("a.zip");
    std::fs::write(&p, zip(&[(b"l", b"../.."), (b"l/f.txt", b"x")], |i| if i == 0 { 0o120777 } else { 0o100644 })).unwrap();
    let r = Archive::open(p).unwrap().extractor().run(d.out()).unwrap();
    assert!(matches!(r.items[0].outcome, Outcome::Link));
    assert_eq!(files(&d.out()), ["l/f.txt"]);
    assert!(!d.out().join("l").symlink_metadata().unwrap().is_symlink());
}

#[test]
fn times_are_restored() {
    let d = Dir::new("times");
    d.zip(&[(b"dir/", b""), (b"dir/f.txt", b"x")]).extractor().run(d.out()).unwrap();
    // local time, within a day of it as UTC
    let want = UNIX_EPOCH + Duration::from_secs(1_589_711_400);
    for p in ["dir/f.txt", "dir"] {
        let t = std::fs::metadata(d.out().join(p)).unwrap().modified().unwrap();
        let off = t.duration_since(want).unwrap_or_else(|e| e.duration());
        assert!(off < Duration::from_secs(86_400), "{p}: {off:?}");
    }
}

#[test]
fn selection_progress_and_cancel() {
    let d = Dir::new("select");
    let data = vec![7u8; 2 << 20];
    let a = d.zip(&[(b"a/1", &data), (b"b/2", &data), (b"a/3", b"xyz")]);
    let top = AtomicU64::new(0);
    let x = a.extractor().select(|e| e.name.starts_with("a/")).progress(|p| {
        assert_eq!((p.total_bytes, p.total_files), ((2 << 20) + 3, 2));
        top.fetch_max(p.bytes, Relaxed);
    });
    assert_eq!(x.run(d.out()).unwrap().items.len(), 2);
    assert_eq!(top.into_inner(), (2 << 20) + 3);
    assert_eq!(files(&d.out()), ["a/1", "a/3"]);

    let stop = AtomicBool::new(false);
    let out = d.0.join("cancelled");
    let r = a.extractor().threads(1).cancel(&stop).progress(|_| stop.store(true, Relaxed)).run(&out).unwrap();
    assert!(r.cancelled);
    assert_eq!(r.extracted(), 0);
    assert!(files(&out).is_empty(), "{:?}", files(&out));
}

/// The formats' own test archives, some solid, some encrypted, against their sources.
#[test]
fn every_format() {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    for (dir, name, pw) in [
        ("zip", "aes256.zip", "şifre"),
        ("7z", "lzma2.7z", ""),
        ("7z", "aes.7z", "şifre"),
        ("rar4", "lz-solid.rar", ""),
        ("generated", "many-blocks.rar", ""),
        ("volumes", "vol-solid.rar", ""),
    ] {
        let d = Dir::new(name);
        let p = data.join(dir).join(name);
        let a = Archive::open_with_password(&p, Some(pw)).unwrap();
        let r = a.extractor().run(d.out()).unwrap();
        assert_eq!(failed(&r), [""; 0], "{name}");
        let want = a.entries().iter().filter(|e| !e.is_dir).count();
        assert!(want > 0 && r.extracted() == want, "{name}");
        for i in r.items.iter().filter(|i| !i.is_dir) {
            let e = &a.entries()[i.index];
            let got = std::fs::read(i.path.as_ref().unwrap()).unwrap();
            assert_eq!(got.len() as u64, e.size, "{name}: {}", i.name);
            if let (Some(c), false) = (e.crc32, e.encrypted) {
                assert_eq!(crc32fast::hash(&got), c, "{name}: {}", i.name);
            }
        }
        if !pw.is_empty() {
            let out = d.0.join("wrong");
            let a = Archive::open_with_password(&p, Some("wrong")).unwrap();
            assert!(matches!(a.extractor().run(&out), Err(Error::BadPassword)), "{name}");
            assert!(!out.exists());
        }
    }
}

#[test]
fn arabic_names_in_old_code_pages() {
    let d = Dir::new("arabic");
    // "تقرير.txt" as Windows (1256) and MS-DOS (720) store it
    for (raw, enc) in [(&b"\xca\xde\xd1\xed\xd1.txt"[..], NameEncoding::Cp1256), (b"\xa2\xe7\xa9\xef\xa9.txt", NameEncoding::Cp720)] {
        let mut a = d.zip(&[(raw, b"x")]);
        assert_eq!(a.set_name_encoding(NameEncoding::Auto), Some(enc));
        assert_eq!(a.entries()[0].name, "تقرير.txt");
        a.set_name_encoding(NameEncoding::Cp437);
        assert_ne!(a.entries()[0].name, "تقرير.txt");
        a.set_name_encoding(enc);
        assert_eq!(a.entries()[0].name, "تقرير.txt");
    }
    let mut a = d.zip(&[("تقرير.txt".as_bytes(), b"x")]);
    assert_eq!(a.set_name_encoding(NameEncoding::Cp437), None);
    assert_eq!(a.entries()[0].name, "تقرير.txt");
}

#[cfg(windows)]
#[test]
fn mark_of_the_web_is_passed_on() {
    let d = Dir::new("zone");
    let big = vec![1u8; 2 << 20];
    let a = d.zip(&[(b"small.exe", b"x"), (b"big.exe", &big)]);
    std::fs::write(d.0.join("a.zip:Zone.Identifier"), "[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://example.com/\r\n").unwrap();
    a.extractor().run(d.out()).unwrap();
    for f in ["small.exe", "big.exe"] {
        let z = std::fs::read_to_string(d.out().join(format!("{f}:Zone.Identifier"))).unwrap();
        assert_eq!(z, "[ZoneTransfer]\r\nZoneId=3\r\n");
        let t = std::fs::metadata(d.out().join(f)).unwrap().modified().unwrap();
        assert!(t < UNIX_EPOCH + Duration::from_secs(1_600_000_000), "{f}: the time survives the mark");
    }
}
