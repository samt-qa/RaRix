//! rarchive command line: list, test and extract RAR, ZIP and 7z archives, create ZIP and 7z.
//!
//!   rarchive l <archive>                    list members
//!   rarchive t <archive> [runs]             decode everything, verify checksums, report speed
//!   rarchive x <archive> <dir> [member...]  extract into <dir>: everything, or the members
//!                                           (and folders) named
//!   rarchive a <archive.zip|.7z> <path...>  create an archive of files and folders
//!
//! Options:
//!   --existing=skip|replace|rename   files that are already there (skip unless given)
//!   --names=auto|cp437|cp720|cp1256  how names that are not Unicode are read (auto unless given)
//!   --level=store|fast|normal|best   how hard to compress (normal unless given)
//!   --encrypt-names                  hide the names too, with a password (7z)
//!
//! An existing archive is replaced only with --existing=replace.
//!
//! The password of an encrypted archive comes from the RARCHIVE_PASSWORD environment variable.

use std::io::{IsTerminal, Write};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use rarchive::create::{self, Creator, Format, Level};
use rarchive::{Archive, Entry, NameEncoding, OnConflict, Outcome, Sink};

const USAGE: &str = "usage: rarchive l <archive> | rarchive t <archive> [runs] | rarchive x <archive> <dir> [member...] | rarchive a <archive.zip|.7z> <path...>
options: --existing=skip|replace|rename  --names=auto|cp437|cp720|cp1256  --level=store|fast|normal|best  --encrypt-names";

struct Options {
    existing: OnConflict,
    names: NameEncoding,
    level: Level,
    encrypt_names: bool,
}

/// Takes the options out of `args`; `None` when one is unknown. After `--`, nothing is an option.
fn options(args: &mut Vec<String>) -> Option<Options> {
    let mut o = Options { existing: OnConflict::Skip, names: NameEncoding::Auto, level: Level::Normal, encrypt_names: false };
    let end = args.iter().position(|a| a == "--");
    let rest = end.map(|i| args.split_off(i)).unwrap_or_default();
    let (given, plain): (Vec<_>, Vec<_>) = std::mem::take(args).into_iter().partition(|a| a.starts_with("--"));
    *args = plain;
    for a in given {
        match a.as_str() {
            "--existing=skip" => o.existing = OnConflict::Skip,
            "--existing=replace" => o.existing = OnConflict::Replace,
            "--existing=rename" => o.existing = OnConflict::Rename,
            "--names=auto" => o.names = NameEncoding::Auto,
            "--names=cp437" => o.names = NameEncoding::Cp437,
            "--names=cp720" => o.names = NameEncoding::Cp720,
            "--names=cp1256" => o.names = NameEncoding::Cp1256,
            "--level=store" => o.level = Level::Store,
            "--level=fast" => o.level = Level::Fast,
            "--level=normal" => o.level = Level::Normal,
            "--level=best" => o.level = Level::Best,
            "--encrypt-names" => o.encrypt_names = true,
            _ => return None,
        }
    }
    args.extend(rest.into_iter().skip(1));
    Some(o)
}

fn main() -> ExitCode {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let usage = || {
        eprintln!("{USAGE}");
        ExitCode::from(2)
    };
    let Some(o) = options(&mut args) else { return usage() };
    let r = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["l", a] => list(a, &o),
        ["t", a] => test(a, 1),
        ["t", a, n] => test(a, n.parse().unwrap_or(1)),
        ["x", a, d, members @ ..] => match extract(a, d, members, &o) {
            Ok(true) => Ok(()),
            Ok(false) => return ExitCode::FAILURE,
            Err(e) => Err(e),
        },
        ["a", a, paths @ ..] if !paths.is_empty() => match create(a, paths, &o) {
            Ok(true) => Ok(()),
            Ok(false) => return ExitCode::FAILURE,
            Err(e) => Err(e),
        },
        ["blocks", a] => blocks(a),
        ["7zseg", a] => rarchive::sevenz::debug_segments(std::path::Path::new(a)).map(|l| l.iter().for_each(|x| println!("{x}"))),
        _ => return usage(),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("rarchive: {e}");
            ExitCode::FAILURE
        }
    }
}

fn open(a: &str) -> rarchive::Result<Archive> {
    let mut ar = Archive::open_with_password(a, std::env::var("RARCHIVE_PASSWORD").ok().as_deref())?;
    // started by hand: don't let a busy processor hold it up
    ar.set_priority(rarchive::Priority::Normal);
    Ok(ar)
}

fn list(a: &str, o: &Options) -> rarchive::Result<()> {
    let mut ar = open(a)?;
    ar.set_name_encoding(o.names);
    println!("{} members{}", ar.entries().len(), if ar.is_solid() { ", solid" } else { "" });
    for e in ar.entries() {
        println!(
            "{:>12} {:>12} m{} d{:>6}K {}{}{}",
            e.size,
            e.packed_size,
            e.method,
            e.dict_size >> 10,
            if e.blake2sp.is_some() { "[blake2] " } else { "" },
            e.name,
            if e.is_dir { "/" } else { "" }
        );
    }
    Ok(())
}

struct Count(u64);
impl Sink for Count {
    fn begin(&mut self, _: &Entry) -> std::io::Result<bool> {
        Ok(true)
    }
    fn data(&mut self, b: &[u8]) -> std::io::Result<()> {
        self.0 += b.len() as u64;
        Ok(())
    }
    fn end(&mut self, _: &Entry) -> std::io::Result<()> {
        Ok(())
    }
}

fn test(a: &str, runs: u32) -> rarchive::Result<()> {
    let mut best = f64::MAX;
    let mut bytes = 0;
    for _ in 0..runs.max(1) {
        let t = Instant::now();
        let ar = open(a)?;
        let mut c = Count(0);
        ar.extract(&mut c)?;
        best = best.min(t.elapsed().as_secs_f64());
        bytes = c.0;
    }
    println!("ok: {:.1} MB in {:.3} s ({:.0} MB/s)", bytes as f64 / 1e6, best, bytes as f64 / 1e6 / best);
    Ok(())
}

static CANCEL: AtomicBool = AtomicBool::new(false);

/// Ctrl+C stops the work, which then removes its unfinished files.
#[cfg(windows)]
fn cancel_on_ctrl_c() {
    unsafe extern "system" fn handler(_: u32) -> i32 {
        // a second one ends the program
        i32::from(!CANCEL.swap(true, Relaxed))
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(handler: unsafe extern "system" fn(u32) -> i32, add: i32) -> i32;
    }
    // SAFETY: the handler only touches an atomic
    unsafe { SetConsoleCtrlHandler(handler, 1) };
}

#[cfg(not(windows))]
fn cancel_on_ctrl_c() {}

/// Whether `name` is one of `members` or inside one.
fn selected(name: &str, members: &[String]) -> bool {
    members.is_empty() || members.iter().any(|m| name.strip_prefix(m.as_str()).is_some_and(|r| r.is_empty() || r.starts_with('/')))
}

/// Shows how far the work is.
fn show(p: rarchive::Progress) {
    static SHOWN: AtomicU64 = AtomicU64::new(0);
    let percent = (p.bytes as u128 * 100 / p.total_bytes.max(1) as u128) as u64;
    if SHOWN.fetch_max(percent, Relaxed) < percent {
        let _ = write!(std::io::stderr(), "\r{percent:>3}%\r");
    }
}

/// Returns whether everything went in.
fn create(a: &str, paths: &[&str], o: &Options) -> rarchive::Result<bool> {
    let t = Instant::now();
    let format = Format::of(a).ok_or(rarchive::Error::Unsupported("creating archives other than .zip and .7z"))?;
    cancel_on_ctrl_c();
    let mut c = Creator::new(format).level(o.level).encrypt_names(o.encrypt_names).replace(o.existing == OnConflict::Replace);
    c = c.priority(rarchive::Priority::Normal).cancel(&CANCEL);
    if let Ok(p) = std::env::var("RARCHIVE_PASSWORD") {
        c = c.password(p);
    }
    if std::io::stderr().is_terminal() {
        c = c.progress(show);
    }
    let r = paths.iter().fold(c, |c, p| c.input(p)).run(a)?;
    let mut links = 0;
    for i in &r.items {
        match &i.outcome {
            create::Outcome::Link => {
                links += 1;
                println!("link, skipped: {}", i.path.display());
            }
            create::Outcome::Failed(e) => eprintln!("failed: {}: {e}", i.path.display()),
            _ => {}
        }
    }
    let failed = r.failures().count();
    match r.size {
        Some(n) => println!("{}: {} files added, {links} skipped, {failed} failed; {:.1} MB in {:.2} s", if failed == 0 { "ok" } else { "incomplete" }, r.added(), n as f64 / 1e6, t.elapsed().as_secs_f64()),
        None => eprintln!("{}: no archive was made", if r.cancelled { "cancelled" } else { "nothing to add" }),
    }
    Ok(failed == 0 && r.size.is_some())
}

/// Returns whether every member made it.
fn extract(a: &str, d: &str, members: &[&str], o: &Options) -> rarchive::Result<bool> {
    let t = Instant::now();
    let mut ar = open(a)?;
    ar.set_name_encoding(o.names);
    let members: Vec<String> = members.iter().map(|m| m.replace('\\', "/").trim_end_matches('/').to_string()).collect();
    cancel_on_ctrl_c();
    let mut x = ar.extractor().on_conflict(o.existing).cancel(&CANCEL).select(|e| selected(&e.name, &members));
    if std::io::stderr().is_terminal() {
        x = x.progress(show);
    }
    let r = x.run(d)?;
    let mut ok = !r.cancelled;
    let (mut skipped, mut cancelled) = (0, 0);
    for i in &r.items {
        match &i.outcome {
            Outcome::Extracted if i.renamed => println!("{} -> {}", i.name, i.path.as_deref().unwrap_or("".as_ref()).display()),
            Outcome::Extracted => {}
            Outcome::Exists => {
                skipped += 1;
                println!("already there, skipped: {}", i.name);
            }
            Outcome::Link => {
                skipped += 1;
                println!("link, skipped: {}", i.name);
            }
            Outcome::Cancelled => cancelled += 1,
            Outcome::Failed(e) => {
                ok = false;
                eprintln!("failed: {}: {e}", i.name);
            }
            _ => {}
        }
    }
    if r.items.is_empty() && !members.is_empty() {
        eprintln!("rarchive: no such member");
        return Ok(false);
    }
    if r.cancelled {
        eprintln!("cancelled: {cancelled} files not extracted");
    }
    println!(
        "{}: {} files extracted, {skipped} skipped, {} failed in {:.2} s",
        if ok { "ok" } else { "incomplete" },
        r.extracted(),
        r.failures().count(),
        t.elapsed().as_secs_f64()
    );
    Ok(ok)
}

fn blocks(a: &str) -> rarchive::Result<()> {
    let ar = open(a)?;
    let stats = ar.block_stats()?;
    let (mut n, mut t, mut b) = (0usize, 0usize, 0u64);
    let mut biggest = (0usize, String::new());
    for (name, bn, bt, bb) in &stats {
        n += bn;
        t += bt;
        b += bb;
        if *bn > biggest.0 {
            biggest = (*bn, format!("{name}: {bn} blocks, {bt} with tables, {:.1} MB packed", *bb as f64 / 1e6));
        }
    }
    println!("{} members, {n} blocks ({t} with tables), avg {:.0} KB packed per block", stats.len(), b as f64 / n.max(1) as f64 / 1e3);
    println!("most blocks: {}", biggest.1);
    Ok(())
}
