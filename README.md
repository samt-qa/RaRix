<div align="center">

<img src="assets/icon/icon.svg" width="96" height="96" alt="RaRix icon">

# RaRix

**Opens RAR, ZIP, 7z and TAR archives, and creates ZIP and 7z. A small app for Windows, in English and Arabic.**

[![CI](https://github.com/samt-qa/RaRix/actions/workflows/ci.yml/badge.svg)](https://github.com/samt-qa/RaRix/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-8A1538.svg)](LICENSE)
[![Rust 2024](https://img.shields.io/badge/rust-2024%20edition-B8963E.svg)](https://www.rust-lang.org)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-informational.svg)](#install)
[![Microsoft Store](https://img.shields.io/badge/Microsoft%20Store-Get%20RaRix-8A1538.svg)](https://apps.microsoft.com/detail/9NFH3431F715)

**English** · [العربية](README.ar.md)

<img src="docs/images/open-en.png" width="820" alt="RaRix with an archive open: its files on the right, the folder to extract to and the Extract button on the left">

</div>

## What it does

- **Opens** RAR, ZIP, 7z, TAR, GZ, BZ2, XZ and ZST, including password-protected and split archives.
- **Creates** ZIP and 7z, with four compression levels and optional AES-256 encryption. 7z can hide the file names too.
- **Works from File Explorer.** Right-click an archive to extract it, or any files and folders to compress them to one ZIP. A small native window shows the progress, without loading the full app.
- **Says what happened to every file.** A damaged file doesn't stop the others, and you see which ones failed and why.
- **Treats Arabic as a first language.** A true right-to-left layout, and readable Arabic names in old archives that show as symbols elsewhere.
- **Light and dark**, following Windows or as you choose.
- **Private.** RaRix collects nothing and sends nothing: see the [privacy policy](PRIVACY.md).

<table>
  <tr>
    <td width="50%"><img src="docs/images/create-en.png" alt="Creating an archive"></td>
    <td width="50%"><img src="docs/images/open-ar.png" alt="The Arabic interface, dark"></td>
  </tr>
  <tr>
    <td align="center">Creating an archive</td>
    <td align="center">Arabic, right to left, dark</td>
  </tr>
</table>

<p align="center">
  <img src="docs/images/quick-en.png" width="420" alt="The small window of File Explorer's commands">
  <br><sub>The small window of File Explorer's commands</sub>
</p>

## Safe by default

- A file gets its name only once its checksum is verified, so a damaged one never looks complete.
- Files whose names lead outside the folder you chose are refused.
- Existing files are replaced only if you say so.
- Cancelling removes what was unfinished.
- Files from an archive downloaded from the internet keep Windows' mark for that.

## Install

**[Get RaRix from the Microsoft Store](https://apps.microsoft.com/detail/9NFH3431F715)**, free, for Windows 10 or 11 (x64). It updates
by itself, and on Windows 11 its commands are in the short right-click menu. Windows hides what Store
apps write under `AppData`, so this version doesn't extract or compress there.

### Without the Store

[Download the installer](https://github.com/samt-qa/RaRix/releases/latest): the file ending in `-setup.exe`.

The installer is not signed yet, so Windows may warn about an unknown publisher. If you trust the
download, choose "More info", then "Run anyway". It is built
[on GitHub](.github/workflows/release.yml) from the code here, and each release has its SHA-256
checksum.

It installs for the current user, without administrator rights, and doesn't take over your archive
types: choose RaRix under "Open with" or in Windows' default apps.

On Windows 11, until the installer is signed, its commands are under "Show more options" in the right-click
menu. With Developer Mode on they are in the short menu.

## Build

You need Windows 10 or 11 (x64) and a current stable [Rust](https://rustup.rs) with the MSVC tools.

```sh
cargo install tauri-cli --version "^2" --locked   # once
cd app
cargo tauri build
```

The installer is then in `target/release/bundle/nsis`.

## Limits

- It doesn't create RAR archives; the format's licence forbids it.
- It can't yet add files to an existing archive, create split ones, or repair damaged ones.
- A few rare variants of RAR and ZIP can't be opened. The [list](docs/library.md#formats) says which.

## In this repository

| Folder | What it is |
|---|---|
| [`app/`](app) | The app: Rust and [Tauri 2](https://tauri.app), with a plain HTML, CSS and JavaScript interface |
| [`shell/`](shell) | The commands in File Explorer's menu |
| [`src/`](src) | `rarchive`, the archive engine: a Rust library with a command line tool ([guide](docs/library.md)) |
| [`tests/`](tests) | Tests, with the archives they use |
| [`docs/`](docs) | [Speed measurements](docs/benchmarks.md) and [notes on the formats](docs/research.md) |

## Contributing

Bug reports, ideas and code are welcome: see [CONTRIBUTING.md](CONTRIBUTING.md). Report security
problems privately, as [SECURITY.md](SECURITY.md) explains.

## License

RaRix is made by [Samt Software Solutions](https://samt.qa) and released under the [MIT licence](LICENSE).
The archive engine has its own MIT licence file, [src/LICENSE](src/LICENSE), and those of the libraries are in
[app/windows/libraries.txt](app/windows/libraries.txt). It is not affiliated with WinRAR or 7-Zip.
