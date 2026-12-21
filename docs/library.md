# rarchive

An archive library in Rust that reads RAR, ZIP, 7z and TAR and creates ZIP and 7z, built to be fast and to stay out of the way.
Independent members, and independent blocks inside big RAR 5 and LZMA2 streams, decode in
parallel at low priority and within a memory budget, so a large extraction doesn't make the
rest of the machine stutter.

This is the engine of [RaRix](../README.md). It has no UnRAR code. All of it is Rust but the Zstandard library, which is C.

## Formats

| Format | What it reads |
|---|---|
| RAR 5 | Stored and compressed members, solid streams, DELTA / E8 / E8E9 / ARM filters, AES-256 with encrypted headers, volume sets, BLAKE2sp checksums |
| RAR 1.5 – 4.x | LZ, PPMd, the standard RarVM filters, RAR 2.0 audio, AES-128 encryption, volume sets |
| ZIP | Stored, Deflate, Deflate64, bzip2, LZMA, zstd, xz, PPMd; ZipCrypto and WinZip AES; ZIP64; split (`.zip.001`) and spanned (`.z01`) sets |
| 7z | LZMA, LZMA2, PPMd, the BCJ family, BCJ2, Delta, Deflate, Deflate64, BZip2, Zstd; AES-256, encrypted names included; split (`.7z.001`) sets |
| TAR | v7, ustar, GNU long names, PAX; plain, or compressed with gzip, bzip2, xz or zstd; split (`.tar.gz.001`) sets |
| gzip, bzip2, xz, zstd | Single compressed files (`.gz`, `.bz2`, `.xz`, `.zst`), several members or frames included |

Not supported: RAR 1.3/1.4, the RAR 1.5/2.0 encryption, custom RarVM programs, RAR 7
dictionaries over 4 GB, and PKWARE strong encryption. `Archive::unsupported()` tells you which
member can't be extracted and why, before anything is decoded.

A compressed TAR has no list of its members: opening one decodes all of it (without keeping the
data), and extracting decodes it again. A damaged TAR still opens with the members in front of the
damage, and `Archive::damage()` says so. Sparse members and devices are reported, not extracted.
TAR stores no checksums of the data; those of the compressed stream around it are verified. The
size of a single compressed file can be a guess (`Entry::size_is_estimate`).

## Speed

Decoding into memory and checking every CRC32, best of three runs, on a Ryzen 7 9800X3D with
the archives in the OS file cache:

| Archive | UnRAR (C++) | rarchive, one thread | rarchive, parallel |
|---|--:|--:|--:|
| 1.3 GB WinRAR archive, 32 MB dictionary, 195 files | 2.79 s | 0.98 s | 0.28 s (10×) |
| 400 MB solid archive | 0.95 s | 0.21 s | 0.21 s (4.5×) |
| 400 MB archive, 520 files | 1.03 s | 0.57 s | 0.063 s (16×) |

UnRAR is multi-threaded too; rarchive also spends less CPU time in total on the same work.
Method, CPU and memory figures, and stutter measurements: [docs/benchmarks.md](benchmarks.md).

## Use

In `Cargo.toml`:

```toml
[dependencies]
rarchive = { git = "https://github.com/samt-qa/RaRix" }
```

To extract to disk:

```rust
use rarchive::{Archive, NameEncoding, OnConflict};

fn main() -> rarchive::Result<()> {
    let mut archive = Archive::open("photos.zip")?;
    archive.set_name_encoding(NameEncoding::Auto); // old ZIP and RAR names: Arabic is recognised
    let report = archive
        .extractor()
        .on_conflict(OnConflict::Rename) // or Skip (the default), Replace, or ask per file
        .select(|e| e.name.starts_with("2019/"))
        .progress(|p| eprintln!("{} of {} bytes", p.bytes, p.total_bytes))
        .run("out")?;
    for (item, why) in report.failures() {
        eprintln!("{}: {why}", item.name);
    }
    Ok(())
}
```

Members decode in parallel. A file gets its name only once its checksum was verified, and a
damaged one doesn't stop the others (in a solid archive, those after it in the same block are
lost). Names that Windows can't store are adjusted, paths that lead out of the destination are
refused, links are not created, modification times are restored, and files from an archive
downloaded from the internet stay marked as such. `cancel` stops an extraction cleanly.

To create a ZIP or 7z archive (never RAR, whose licence forbids it):

```rust
use rarchive::create::{Creator, Format, Level};

fn main() -> rarchive::Result<()> {
    let report = Creator::new(Format::Zip) // or SevenZ
        .input("photos") // a folder with all that is in it, or a file
        .level(Level::Normal) // or Store, Fast, Best
        .password("secret") // AES-256; 7z can hide the names too: encrypt_names(true)
        .run("photos.zip")?;
    for (item, why) in report.failures() {
        eprintln!("left out: {}: {why}", item.path.display());
    }
    Ok(())
}
```

Files compress in parallel, big ones too. The archive gets its name only once it is complete, an
existing one is replaced only after `replace(true)`, files that can't be read are reported and
left out, and links are not followed.

To send the data elsewhere, implement a `Sink`: you decide where each member's bytes go.

```rust
use rarchive::{Archive, Entry, Sink};

struct Collect(Vec<(String, Vec<u8>)>);

impl Sink for Collect {
    fn begin(&mut self, e: &Entry) -> std::io::Result<bool> {
        self.0.push((e.name.clone(), Vec::new()));
        Ok(!e.is_dir) // false skips the member (without decoding it, where the format allows)
    }
    fn data(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.0.last_mut().unwrap().1.extend_from_slice(bytes);
        Ok(())
    }
    fn end(&mut self, _: &Entry) -> std::io::Result<()> {
        Ok(())
    }
}

fn main() -> rarchive::Result<()> {
    let archive = Archive::open_with_password("photos.rar", Some("secret"))?;
    for e in archive.entries() {
        println!("{} ({} bytes)", e.name, e.size);
    }
    archive.verify_password()?; // a wrong password fails here, before any output
    let mut out = Collect(Vec::new());
    archive.extract(&mut out)?;
    Ok(())
}
```

`Archive::extract_parallel(threads, make_sink)` runs the same on several threads, each with a
sink of its own. Any part of a volume set opens the whole set.

The `rarchive` binary is a small command line tool: `rarchive l`, `t` and `x` list, test and
extract an archive, `rarchive a` creates one (`RARCHIVE_PASSWORD` holds the password). `x` takes the members to extract
after the folder, `--existing=skip|replace|rename` for files that are already there, and
`--names=auto|cp437|cp720|cp1256` for names that are not Unicode. `a` takes the new `.zip` or
`.7z` file and what goes in it, `--level=store|fast|normal|best`, `--encrypt-names` (7z), and
`--existing=replace`.

## Tests

`cargo test` runs against archives in `tests/data` that were generated for this project and
checked against the official UnRAR and 7-Zip. Three third-party corpora (real WinRAR archives
and archives from historical RAR releases) are not redistributed here; the tests that use them
skip unless you put the files in place, as each folder's README explains.

Developed and tuned on Windows; the code has non-Windows fallbacks but is not tested there yet.

## License

MIT, see [src/LICENSE](../src/LICENSE) and [LICENSE](../LICENSE). The research notes in [docs/research.md](research.md) list the
public sources the decoders were written from.
