//! Archives made to hang, crash or exhaust the reader: each must be dealt with quickly and in
//! bounded memory. Memory is capped by failing allocations, as a system under pressure does.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

struct Capped;
static USED: AtomicUsize = AtomicUsize::new(0);
const CAP: usize = 2 << 30;

// SAFETY: hands everything to the system allocator, or fails as an allocator may
unsafe impl GlobalAlloc for Capped {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if USED.fetch_add(l.size(), Relaxed) + l.size() > CAP {
            USED.fetch_sub(l.size(), Relaxed);
            return std::ptr::null_mut();
        }
        unsafe { System.alloc(l) }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        if USED.fetch_add(l.size(), Relaxed) + l.size() > CAP {
            USED.fetch_sub(l.size(), Relaxed);
            return std::ptr::null_mut();
        }
        unsafe { System.alloc_zeroed(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        USED.fetch_sub(l.size(), Relaxed);
        unsafe { System.dealloc(p, l) }
    }
}

#[global_allocator]
static ALLOC: Capped = Capped;

/// Takes up to 64 MB, like a caller with a limit of its own.
struct Limited(u64);
impl rarchive::Sink for Limited {
    fn begin(&mut self, _: &rarchive::Entry) -> std::io::Result<bool> {
        Ok(true)
    }
    fn data(&mut self, b: &[u8]) -> std::io::Result<()> {
        self.0 += b.len() as u64;
        if self.0 > 64 << 20 { Err(std::io::Error::other("limit")) } else { Ok(()) }
    }
    fn end(&mut self, _: &rarchive::Entry) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn hostile_archives_are_harmless() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/hostile");
    let mut seen = 0;
    for e in std::fs::read_dir(dir).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x != "md")) {
        let name = e.file_name().into_string().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let t = Instant::now();
        std::thread::spawn(move || {
            let Ok(mut a) = rarchive::Archive::open(e.path()) else { return tx.send("refused") };
            let _ = a.unsupported();
            let _ = a.extract(&mut Limited(0));
            let _ = a.extract_parallel(8, || Limited(0));
            a.set_memory_budget(1);
            let _ = a.extract_parallel(8, || Limited(0));
            tx.send("read")
        });
        // a hang, or a panic outside the guarded parts
        let how = rx.recv_timeout(Duration::from_secs(60)).unwrap_or_else(|e| panic!("{name}: {e}"));
        eprintln!("{name}: {how} in {:?}", t.elapsed());
        seen += 1;
    }
    assert!(seen >= 20, "{seen}");
}

/// A member that claims more than it has must not pass as extracted.
#[test]
fn impossible_sizes_are_not_a_success() {
    for f in ["rar5empty.rar", "rar5wrap.rar", "rar4sum.rar"] {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/hostile").join(f);
        assert!(rarchive::Archive::open(p).and_then(|a| a.extract(&mut Limited(0))).is_err(), "{f}");
    }
}
