# Contributing to RaRix

Thanks for helping. Bug reports, translations, docs and code are all welcome, in English or
Arabic. For more than a small fix, please open an issue first. See also the
[code of conduct](CODE_OF_CONDUCT.md).

## Setting up

You need Windows 10 or 11 and a current stable Rust with the MSVC tools.

```sh
cargo build --release -p rarix-shell   # first: the app bundles this DLL
cargo test --release --workspace
cd app && cargo tauri build --no-bundle   # needs tauri-cli; gives target/release/rarix.exe
```

The interface in `app/ui` is plain HTML, CSS and JavaScript, with no build step.

## Before a pull request

- `cargo test --release --workspace` passes, and `cargo clippy` says nothing new.
- A bug fix or a new behaviour comes with a test.
- After a change of dependencies, `python scripts/licenses.py` renews the licences in the installer.
- Every visible text is in English **and** Arabic (`app/ui/text.js`, `app/src/quick.rs`), and looks right in both directions.
- Every `unsafe` block has a `// SAFETY:` comment.
- **No code from UnRAR, and none written while reading it.** Its licence restricts what can be made from it. [docs/research.md](docs/research.md) lists the sources the decoders were written from.
- Don't add archives you have no right to share. Test archives are best generated.

## Bugs with an archive

An archive that shows the problem helps most, but issues are public: don't attach private files.
