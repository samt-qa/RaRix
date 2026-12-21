//! Creating archives: what goes in comes out, and trouble leaves nothing behind.
use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, SystemTime};

use rarchive::create::{Creator, Format, Level, Outcome, Report};
use rarchive::{Archive, Error};

/// A folder of the test's own, removed at its end.
struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("rarchive-create-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn file(&self, name: &str, data: impl AsRef<[u8]>) -> PathBuf {
        let p = self.0.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, data).unwrap();
        p
    }
    fn names(&self) -> Vec<String> {
        let mut v: Vec<_> = std::fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const FORMATS: [(Format, &str); 2] = [(Format::Zip, "zip"), (Format::SevenZ, "7z")];

/// Bytes that don't compress, the same every time.
fn noise(n: usize, mut x: u64) -> Vec<u8> {
    let mut v = Vec::with_capacity(n + 8);
    while v.len() < n {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        v.extend(x.wrapping_mul(0x2545_F491_4F6C_DD1D).to_le_bytes());
    }
    v.truncate(n);
    v
}

fn text(n: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(n + 40);
    let mut i = 0u32;
    while v.len() < n {
        v.extend(format!("line {i} of {}\n", i.wrapping_mul(2_654_435_761) % 9973).bytes());
        i += 1;
    }
    v.truncate(n);
    v
}

type Tree = BTreeMap<String, Option<Vec<u8>>>;

/// Everything under `root`, by its name there; folders have no data.
fn tree(root: &Path) -> Tree {
    fn walk(at: &Path, name: &str, out: &mut Tree) {
        for e in std::fs::read_dir(at).unwrap() {
            let e = e.unwrap();
            let n = format!("{name}{}", e.file_name().to_str().unwrap());
            if e.path().is_dir() {
                out.insert(n.clone(), None);
                walk(&e.path(), &format!("{n}/"), out);
            } else {
                out.insert(n, Some(std::fs::read(e.path()).unwrap()));
            }
        }
    }
    let mut t = Tree::new();
    walk(root, "", &mut t);
    t
}

fn extract(archive: &Path, password: Option<&str>, to: &Path) -> Tree {
    let _ = std::fs::remove_dir_all(to);
    let r = Archive::open_with_password(archive, password).unwrap().extractor().run(to).unwrap();
    assert!(r.items.iter().all(|i| matches!(i.outcome, rarchive::Outcome::Extracted) && !i.renamed), "{:?}", r.items);
    tree(to)
}

fn all_added(r: &Report) {
    assert!(!r.cancelled && r.size.is_some());
    assert!(r.items.iter().all(|i| matches!(i.outcome, Outcome::Added)), "{:?}", r.items);
}

/// A bit of everything, under `in`.
fn sample(d: &Dir) -> PathBuf {
    d.file("in/مجلد/ملف عربي.txt", "مرحبا");
    d.file("in/empty.txt", "");
    d.file("in/مجلد/empty too", "");
    std::fs::create_dir_all(d.0.join("in/فارغ/inside")).unwrap();
    d.file(&format!("in/{}deep.txt", "level/".repeat(40)), "deep");
    d.file("in/noise.bin", noise(3_500_001, 1));
    d.file("in/small noise.bin", noise(5000, 2));
    d.file("in/text.txt", text(4_000_000));
    // the sizes at which files are cut into parts
    d.file("in/exact.bin", text(1 << 20));
    d.file("in/exact2.bin", noise(2 << 20, 3));
    d.file("in/one more.bin", text((1 << 20) + 1));
    for i in 0..300 {
        d.file(&format!("in/many/{i}.txt"), text(i * 7));
    }
    let old = std::fs::File::options().write(true).open(d.0.join("in/exact.bin")).unwrap();
    old.set_modified(SystemTime::UNIX_EPOCH + Duration::from_nanos(1_234_567_890_123_456_700)).unwrap();
    d.0.join("in")
}

#[test]
fn what_goes_in_comes_out() {
    let d = Dir::new("round");
    let input = sample(&d);
    let want: Tree = [("in".into(), None)].into_iter().chain(tree(&input).into_iter().map(|(n, x)| (format!("in/{n}"), x))).collect();
    for (format, ext) in FORMATS {
        for level in [Level::Store, Level::Fast, Level::Normal, Level::Best] {
            for password in [None, Some("كلمة سر")] {
                // the slow ones once
                if password.is_some() && level == Level::Best {
                    continue;
                }
                let at = d.0.join(format!("a.{ext}"));
                let mut c = Creator::new(format).input(&input).level(level).replace(true);
                if let Some(p) = password {
                    c = c.password(p).encrypt_names(format == Format::SevenZ);
                }
                let r = c.run(&at).unwrap();
                all_added(&r);
                assert_eq!(r.size, Some(at.metadata().unwrap().len()));
                assert_eq!(r.added(), want.values().filter(|x| x.is_some()).count());
                assert!(extract(&at, password, &d.0.join("out")) == want, "{ext} {level:?}");
                if level == Level::Normal {
                    assert!(r.size.unwrap() < 8_000_000, "{ext} {:?}", r.size);
                }
            }
        }
    }
    assert_eq!(d.names(), ["a.7z", "a.zip", "in", "out"]);
}

#[test]
fn times_and_attributes_are_kept() {
    let d = Dir::new("times");
    let f = d.file("in/f.txt", "x");
    let t = SystemTime::UNIX_EPOCH + Duration::from_nanos(1_234_567_890_123_456_700);
    std::fs::File::options().write(true).open(&f).unwrap().set_modified(t).unwrap();
    let mut p = f.metadata().unwrap().permissions();
    p.set_readonly(true);
    std::fs::set_permissions(&f, p.clone()).unwrap();
    for (format, ext) in FORMATS {
        let at = d.0.join(format!("a.{ext}"));
        all_added(&Creator::new(format).input(d.0.join("in")).run(&at).unwrap());
        let a = Archive::open(&at).unwrap();
        let e = a.entries().iter().find(|e| e.name == "in/f.txt").unwrap();
        assert_eq!(e.mtime, Some(t));
        if cfg!(windows) {
            assert_eq!(e.attributes & 1, 1, "read-only");
        }
        assert!(a.entries().iter().any(|e| e.is_dir && e.name == "in" && e.mtime.is_some()));
    }
    #[allow(clippy::permissions_set_readonly_false)]
    p.set_readonly(false);
    std::fs::set_permissions(&f, p).unwrap();
}

#[test]
fn passwords() {
    let d = Dir::new("password");
    let f = d.file("secret name.txt", text(3_000_000));
    for (format, ext) in FORMATS {
        for names in [false, true] {
            if names && format == Format::Zip {
                assert!(matches!(Creator::new(format).input(&f).password("x").encrypt_names(true).run(d.0.join("no.zip")), Err(Error::Unsupported(_))));
                continue;
            }
            let at = d.0.join(format!("{names}.{ext}"));
            all_added(&Creator::new(format).input(&f).password("right").encrypt_names(names).run(&at).unwrap());
            let raw = std::fs::read(&at).unwrap();
            let utf16: Vec<u8> = "secret".encode_utf16().flat_map(u16::to_le_bytes).collect();
            assert!(!raw.windows(6).any(|w| w == b"line 1") && (!names || !raw.windows(12).any(|w| w == utf16)));
            for wrong in [None, Some("wrong")] {
                let r = Archive::open_with_password(&at, wrong).and_then(|a| a.verify_password());
                assert!(matches!(r, Err(Error::BadPassword | Error::NeedPassword)), "{ext} {names} {wrong:?}: {r:?}");
            }
            assert_eq!(extract(&at, Some("right"), &d.0.join("out"))["secret name.txt"], Some(text(3_000_000)));
        }
        let no = d.0.join("no");
        assert!(matches!(Creator::new(format).input(&f).password("").run(&no), Err(Error::Io(_))));
        assert!(matches!(Creator::new(format).input(&f).encrypt_names(true).run(&no), Err(Error::NeedPassword)));
        assert!(!no.exists());
    }
}

/// Two files with the same content and password have nothing in common once encrypted.
#[test]
fn salts_are_not_reused() {
    let d = Dir::new("salt");
    d.file("in/a", noise(4000, 1));
    d.file("in/b", noise(4000, 1));
    let at = d.0.join("a.zip");
    all_added(&Creator::new(Format::Zip).input(d.0.join("in")).password("x").run(&at).unwrap());
    let raw = std::fs::read(&at).unwrap();
    let mut seen = std::collections::HashSet::new();
    let repeated = raw.windows(16).filter(|w| w.iter().any(|&b| b != 0) && !seen.insert(w.to_vec())).count();
    // the headers have their likenesses; the data would add thousands
    assert!(repeated < 200, "{repeated}");
}

#[test]
fn cancelling_leaves_nothing() {
    let d = Dir::new("cancel");
    let f = d.file("big.txt", text(30_000_000));
    let old = d.file("old.zip", "precious");
    for (format, _) in FORMATS {
        // at once, and on the way
        for after in [0, 3_000_000] {
            let flag = AtomicBool::new(after == 0);
            let r = Creator::new(format).input(&f).cancel(&flag).replace(true).progress(|p| if p.bytes >= after { flag.store(true, Relaxed) }).run(&old).unwrap();
            assert!(r.cancelled && r.size.is_none() && r.added() == 0);
            assert!(r.items.iter().all(|i| matches!(i.outcome, Outcome::Cancelled)));
            assert_eq!(d.names(), ["big.txt", "old.zip"]);
            assert_eq!(std::fs::read(&old).unwrap(), b"precious");
        }
    }
}

#[test]
fn an_existing_file_is_replaced_only_on_request() {
    let d = Dir::new("existing");
    let f = d.file("f.txt", "new");
    let at = d.file("a.zip", "old");
    let r = Creator::new(Format::Zip).input(&f).run(&at);
    assert!(matches!(&r, Err(Error::Io(e)) if e.kind() == ErrorKind::AlreadyExists), "{r:?}");
    assert_eq!(std::fs::read(&at).unwrap(), b"old");
    all_added(&Creator::new(Format::Zip).input(&f).replace(true).run(&at).unwrap());
    assert_eq!(extract(&at, None, &d.0.join("out")).len(), 1);
    // a folder is never replaced
    assert!(Creator::new(Format::Zip).input(&f).replace(true).run(d.0.join("out")).is_err());
    assert!(d.0.join("out/f.txt").exists());
    // nowhere to put it
    assert!(Creator::new(Format::Zip).input(&f).run(d.0.join("missing/a.zip")).is_err());
    assert_eq!(d.names(), ["a.zip", "f.txt", "out"]);
}

#[test]
fn the_archive_does_not_contain_itself() {
    let d = Dir::new("itself");
    d.file("in/sub/f.txt", "x");
    for (format, ext) in FORMATS {
        let at = d.0.join(format!("in/sub/a.{ext}"));
        // the second time there is one from before; written differently, it is the same file
        for at in [at.clone(), d.0.join(format!("in/../in/sub/A.{ext}"))] {
            let at = if cfg!(windows) { at } else { d.0.join(format!("in/sub/a.{ext}")) };
            all_added(&Creator::new(format).input(d.0.join("in")).replace(true).run(at).unwrap());
        }
        let t = extract(&at, None, &d.0.join("out"));
        assert_eq!(t.keys().collect::<Vec<_>>(), ["in", "in/sub", "in/sub/f.txt"]);
        std::fs::remove_file(at).unwrap();
    }
}

/// A file that others may not read, and one whose middle can't be read, are left out alone.
#[cfg(windows)]
#[test]
fn locked_files_are_reported() {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LockFile(file: *mut std::ffi::c_void, lo: u32, hi: u32, len_lo: u32, len_hi: u32) -> i32;
    }
    let d = Dir::new("locked");
    for n in ["a", "b", "c", "d", "e", "f"] {
        d.file(&format!("in/{n}"), n);
    }
    let big = d.file("in/bb", noise(20_000_000, 5));
    d.file("in/bc", noise(3_000_000, 6));
    let _small = std::fs::File::options().read(true).share_mode(0).open(d.0.join("in/c")).unwrap();
    let part = std::fs::File::open(&big).unwrap();
    assert_ne!(unsafe { LockFile(part.as_raw_handle(), 14_000_000, 0, 1000, 0) }, 0);
    for (format, ext) in FORMATS {
        for password in [None, Some("x")] {
            let at = d.0.join(format!("a.{ext}"));
            let mut c = Creator::new(format).input(d.0.join("in")).input(d.0.join("not there")).level(Level::Fast).replace(true);
            if let Some(p) = password {
                c = c.password(p);
            }
            let r = c.run(&at).unwrap();
            let mut failed: Vec<_> = r.failures().map(|(i, _)| i.name.as_str()).collect();
            failed.sort();
            assert_eq!(failed, ["in/bb", "in/c", "not there"]);
            // what was written of the big one is gone too
            assert!(r.size.unwrap() < 4_000_000, "{:?}", r.size);
            let t = extract(&at, password, &d.0.join("out"));
            assert_eq!(t.keys().collect::<Vec<_>>(), ["in", "in/a", "in/b", "in/bc", "in/d", "in/e", "in/f"]);
            assert_eq!(t["in/bc"], Some(noise(3_000_000, 6)));
        }
    }
    // nothing at all to add: no archive
    let at = d.0.join("none.zip");
    let r = Creator::new(Format::Zip).input(d.0.join("in/c")).run(&at).unwrap();
    assert!(r.size.is_none() && !r.cancelled && r.failures().count() == 1 && !at.exists());
}

/// Junctions need no special rights, unlike symbolic links.
#[cfg(windows)]
#[test]
fn links_are_not_followed() {
    let d = Dir::new("links");
    d.file("in/f", "x");
    d.file("outside/secret", "x");
    let link = d.0.join("in").join("link");
    let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&link).arg(d.0.join("outside")).output().unwrap();
    assert!(made.status.success());
    for (format, ext) in FORMATS {
        let at = d.0.join(format!("a.{ext}"));
        let r = Creator::new(format).input(d.0.join("in")).input(&link).run(&at).unwrap();
        assert_eq!(r.items.iter().filter(|i| matches!(i.outcome, Outcome::Link)).count(), 2);
        assert_eq!(extract(&at, None, &d.0.join("out")).keys().collect::<Vec<_>>(), ["in", "in/f"]);
    }
    std::fs::remove_dir(link).unwrap();
}

#[test]
fn inputs_of_one_name() {
    let d = Dir::new("names");
    let (a, b) = (d.file("1/x/a", "a"), d.file("2/x/b", "b"));
    let (f, g) = (d.file("1/f", "first"), d.file("2/f", "second"));
    for (format, ext) in FORMATS {
        let at = d.0.join(format!("a.{ext}"));
        // folders come together; of two files the second is reported; the same path counts once
        let r = Creator::new(format).input(a.parent().unwrap()).input(b.parent().unwrap()).input(&f).input(&g).input(&f).run(&at).unwrap();
        assert_eq!(r.failures().map(|(i, _)| &i.path).collect::<Vec<_>>(), [&g]);
        let t = extract(&at, None, &d.0.join("out"));
        assert_eq!(t.keys().collect::<Vec<_>>(), ["f", "x", "x/a", "x/b"]);
        assert_eq!(t["f"], Some(b"first".to_vec()));
    }
}

#[test]
fn same_folder_same_archive_and_progress_adds_up() {
    let d = Dir::new("same");
    d.file("in/a.txt", text(12_000_000));
    d.file("in/b.bin", noise(100_000, 1));
    d.file("in/c.txt", text(500));
    for (format, ext) in FORMATS {
        let make = |threads| {
            let (bytes, files) = (AtomicU64::new(0), AtomicU64::new(0));
            let at = d.0.join(format!("{threads}.{ext}"));
            let c = Creator::new(format).input(d.0.join("in")).level(Level::Fast).threads(threads).memory_budget(4 << 30).progress(|p| {
                assert_eq!((p.total_bytes, p.total_files), (12_100_500, 3));
                bytes.fetch_max(p.bytes, Relaxed);
                files.fetch_max(p.files as u64, Relaxed);
            });
            all_added(&c.run(&at).unwrap());
            assert_eq!((bytes.into_inner(), files.into_inner()), (12_100_500, 3));
            std::fs::read(at).unwrap()
        };
        assert!(make(1) == make(8), "{ext}");
    }
}

/// More members than a 16-bit count holds, and a file above 4 GB: slow, so by hand
/// (`cargo test --release --test create -- --ignored`).
#[test]
#[ignore = "writes 5 GB"]
fn zip64() {
    let d = Dir::new("zip64");
    std::fs::File::create(d.0.join("big")).unwrap().set_len((4 << 30) + 12345).unwrap();
    d.file("after.txt", "after");
    let (zip, sz) = (d.0.join("a.zip"), d.0.join("a.7z"));
    let mut seen = 0;
    for (format, at, level) in [(Format::Zip, &zip, Level::Fast), (Format::Zip, &zip, Level::Store), (Format::SevenZ, &sz, Level::Store)] {
        all_added(&Creator::new(format).input(d.0.join("big")).input(d.0.join("after.txt")).level(level).replace(true).run(at).unwrap());
        let a = Archive::open(at).unwrap();
        assert_eq!(a.entries().iter().map(|e| e.size).collect::<Vec<_>>(), [(4 << 30) + 12345, 5]);
        struct Null;
        impl rarchive::Sink for Null {
            fn begin(&mut self, _: &rarchive::Entry) -> std::io::Result<bool> {
                Ok(true)
            }
            fn data(&mut self, _: &[u8]) -> std::io::Result<()> {
                Ok(())
            }
            fn end(&mut self, _: &rarchive::Entry) -> std::io::Result<()> {
                Ok(())
            }
        }
        a.extract(&mut Null).unwrap();
        seen += 1;
        if let Ok(keep) = std::env::var("RARCHIVE_KEEP") {
            std::fs::copy(at, Path::new(&keep).join(format!("{seen}.{}", at.extension().unwrap().to_str().unwrap()))).unwrap();
        }
        std::fs::remove_file(at).unwrap();
    }
}
