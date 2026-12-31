// no console window next to the app
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod create;
mod error;
mod private;
#[cfg(windows)]
mod quick;
mod recent;
mod settings;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rarchive::create::Level;
use rarchive::{Archive, Entry, NameEncoding, OnConflict, Outcome, Priority};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::window::{ProgressBarState, ProgressBarStatus};
use tauri::{AppHandle, Manager, State, WebviewWindow, WindowEvent};
use tauri_plugin_dialog::DialogExt;

use error::Failure;
use recent::Recent;
use settings::Settings;

type Result<T> = std::result::Result<T, Failure>;

/// The archive on screen.
struct Open {
    path: PathBuf,
    encoding: NameEncoding,
    /// Checked: it is the right one.
    password: Option<String>,
    archive: Archive,
}

#[derive(Default)]
struct App {
    open: Mutex<Option<Arc<Open>>>,
    /// Where the last extraction went: the only folder the window can ask to show.
    last: Mutex<Option<PathBuf>>,
    extracting: AtomicBool,
    cancel: AtomicBool,
    /// The window was closed during an extraction: it goes once that has cleaned up.
    closing: AtomicBool,
}

/// What a panicking thread left behind is still a whole value here.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl App {
    fn archive(&self) -> Result<Arc<Open>> {
        lock(&self.open).clone().ok_or_else(|| Failure::code("closed"))
    }
}

/// Runs `f` where it may take its time.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| Failure::other(e.to_string()))?
}

const DIR: u8 = 1;
const ENCRYPTED: u8 = 2;
const LINK: u8 = 4;

/// One member as sent to the window, short since there can be very many: name, flags, size, time
/// in milliseconds since 1970, MS-DOS time.
#[derive(Serialize)]
struct Row(String, u8, u64, Option<i64>, Option<u32>);

impl From<&Entry> for Row {
    fn from(e: &Entry) -> Row {
        let flag = |on: bool, f: u8| if on { f } else { 0 };
        Row(e.name.clone(), flag(e.is_dir, DIR) | flag(e.encrypted, ENCRYPTED) | flag(e.is_link, LINK), e.size, e.mtime.map(millis), e.dos_time)
    }
}

fn millis(t: SystemTime) -> i64 {
    match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(e) => -(e.duration().as_millis() as i64),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Listing {
    name: String,
    size: u64,
    dest: PathBuf,
    /// The code page of names that are not Unicode; `None` when all are.
    encoding: Option<&'static str>,
    entries: Vec<Row>,
}

fn encoding_of(name: &str) -> NameEncoding {
    match name {
        "cp437" => NameEncoding::Cp437,
        "cp720" => NameEncoding::Cp720,
        "cp1256" => NameEncoding::Cp1256,
        _ => NameEncoding::Auto,
    }
}

/// Opens `path`; `password` was `checked` before, or is now.
fn open_archive(path: &Path, password: Option<&str>, checked: bool) -> Result<Archive> {
    let mut archive = Archive::open_with_password(path, password)?;
    // someone is waiting for this: at the library's low priority a busy processor stops it entirely
    archive.set_priority(Priority::Normal);
    if password.is_some() && !checked {
        archive.verify_password()?;
    }
    Ok(archive)
}

/// On disk, all volumes together.
fn disk_size(archive: &Archive) -> u64 {
    archive.files().iter().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum()
}

fn read(path: PathBuf, password: Option<String>, checked: bool, encoding: NameEncoding) -> Result<(Open, Listing)> {
    let mut archive = open_archive(&path, password.as_deref(), checked)?;
    let used = archive.set_name_encoding(encoding).map(|e| match e {
        NameEncoding::Cp720 => "cp720",
        NameEncoding::Cp1256 => "cp1256",
        _ => "cp437",
    });
    let listing = Listing {
        name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        size: disk_size(&archive),
        dest: folder_for(&path),
        encoding: used,
        entries: archive.entries().iter().map(Row::from).collect(),
    };
    Ok((Open { path, encoding, password, archive }, listing))
}

/// A folder next to the archive, named after it: `photos.part1.rar` goes into `photos`.
fn folder_for(archive: &Path) -> PathBuf {
    let full = archive.file_name().unwrap_or_default().to_string_lossy();
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let mut name = match full.rsplit_once('.') {
        Some((stem, n)) if digits(n) => stem.rsplit_once('.').map_or(stem, |(s, _)| s), // x.7z.001
        Some((stem, _)) => stem,
        None => &full,
    };
    if let Some((stem, part)) = name.rsplit_once('.')
        && part.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("part"))
        && digits(&part[4..])
    {
        name = stem;
    }
    if let Some((stem, "tar")) = name.rsplit_once('.') {
        name = stem; // x.tar.gz
    }
    let name = name.trim_end_matches(['.', ' ']);
    let name = if name.is_empty() { "RaRix" } else { name };
    let dir = archive.with_file_name(name);
    // an archive without an extension is in the way itself
    if dir.is_file() { archive.with_file_name(format!("{name} (2)")) } else { dir }
}

#[derive(Serialize)]
struct Start {
    /// The archive the app was started with.
    path: Option<PathBuf>,
    recent: Vec<Recent>,
    settings: Settings,
}

/// Where an extraction started from Explorer's menu goes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    /// A folder named after the archive.
    Folder,
    /// Next to the archive.
    Here,
}

/// `[--extract | --extract-here] archive`; anything else is ignored.
fn command_line(args: impl IntoIterator<Item = std::ffi::OsString>) -> (Option<PathBuf>, Option<Place>) {
    let (mut path, mut extract) = (None, None);
    for a in args {
        match a.to_str() {
            Some("--extract") => extract = Some(Place::Folder),
            Some("--extract-here") => extract = Some(Place::Here),
            Some(s) if s.starts_with("--") => {}
            _ if path.is_none() => path = std::path::absolute(a).ok(),
            _ => {}
        }
    }
    let extract = extract.filter(|_| path.is_some());
    (path, extract)
}

/// The files and folders to make one ZIP of: `--compress path...`, or `--compress-list` for more
/// than fit on a command line, which come through `list`. All that follows is a path, even `--x`.
#[cfg(windows)]
fn to_compress(args: impl IntoIterator<Item = std::ffi::OsString>, list: impl std::io::Read) -> Vec<PathBuf> {
    let mut args = args.into_iter();
    let paths: Vec<_> = match args.next() {
        Some(a) if a == "--compress" => args.collect(),
        Some(a) if a == "--compress-list" => read_list(list).unwrap_or_default(),
        _ => Vec::new(),
    };
    paths.into_iter().filter_map(|p| std::path::absolute(p).ok()).collect()
}

/// UTF-16 with a NUL after each path and one more at the end (`list` in `shell/src/lib.rs`).
/// Without that one something is missing, and there is nothing to go by.
#[cfg(windows)]
fn read_list(mut from: impl std::io::Read) -> Option<Vec<std::ffi::OsString>> {
    use std::os::windows::ffi::OsStringExt;
    let mut bytes = Vec::new();
    from.read_to_end(&mut bytes).ok()?;
    let units: Vec<u16> = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    let paths = units.strip_suffix(&[0, 0])?;
    Some(paths.split(|&u| u == 0).map(std::ffi::OsString::from_wide).collect())
}

#[tauri::command]
async fn start(app: AppHandle) -> Result<Start> {
    blocking(move || {
        let data = data(&app)?;
        Ok(Start { path: command_line(std::env::args_os().skip(1)).0, recent: recent::list(&data), settings: settings::load(&data) })
    })
    .await
}

/// The app's own data folder.
fn data(app: &AppHandle) -> Result<PathBuf> {
    app.path().app_local_data_dir().map_err(|e| Failure::other(e.to_string()))
}

#[tauri::command]
async fn set_settings(app: AppHandle, settings: Settings) -> Result<()> {
    blocking(move || settings::save(&data(&app)?, settings)).await
}

#[tauri::command]
async fn recents(app: AppHandle) -> Result<Vec<Recent>> {
    blocking(move || Ok(recent::list(&data(&app)?))).await
}

#[tauri::command]
async fn clear_recents(app: AppHandle) -> Result<()> {
    blocking(move || recent::clear(&data(&app)?)).await
}

#[tauri::command]
async fn open(app: AppHandle, path: PathBuf, password: Option<String>) -> Result<Listing> {
    blocking(move || {
        let state = app.state::<App>();
        if state.extracting.load(Relaxed) {
            return Err(Failure::code("busy"));
        }
        let (open, listing) = read(path, password, false, NameEncoding::Auto)?;
        if let Ok(d) = data(&app) {
            recent::add(&d, &open.path, listing.size);
        }
        *lock(&state.open) = Some(Arc::new(open));
        Ok(listing)
    })
    .await
}

// Both open the archive on screen again; its members keep their order.

#[tauri::command]
async fn unlock(app: AppHandle, password: String) -> Result<()> {
    blocking(move || {
        let state = app.state::<App>();
        let now = state.archive()?;
        let (open, _) = read(now.path.clone(), Some(password), false, now.encoding)?;
        *lock(&state.open) = Some(Arc::new(open));
        Ok(())
    })
    .await
}

#[tauri::command]
async fn set_encoding(app: AppHandle, encoding: String) -> Result<Listing> {
    blocking(move || {
        let state = app.state::<App>();
        let now = state.archive()?;
        let (open, listing) = read(now.path.clone(), now.password.clone(), true, encoding_of(&encoding))?;
        *lock(&state.open) = Some(Arc::new(open));
        Ok(listing)
    })
    .await
}

#[tauri::command]
async fn pick_archive(app: AppHandle, window: WebviewWindow) -> Result<Option<PathBuf>> {
    blocking(move || {
        let l = settings::load(&data(&app)?).language;
        let d = app.dialog().file().set_parent(&window).set_title(l.pick("Open archive", "فتح أرشيف"));
        let d = d.add_filter(l.pick("Archives", "الأرشيفات"), &ARCHIVES).add_filter(l.pick("All files", "كل الملفات"), &["*"]);
        Ok(d.blocking_pick_file().and_then(|f| f.into_path().ok()))
    })
    .await
}

#[tauri::command]
async fn pick_folder(app: AppHandle, window: WebviewWindow, from: PathBuf, save: Option<bool>) -> Result<Option<PathBuf>> {
    blocking(move || {
        let l = settings::load(&data(&app)?).language;
        let title = if save == Some(true) { l.pick("Save in", "الحفظ في") } else { l.pick("Extract to", "الاستخراج إلى") };
        let mut d = app.dialog().file().set_parent(&window).set_title(title);
        if let Some(dir) = from.ancestors().find(|p| p.is_dir()) {
            d = d.set_directory(dir);
        }
        Ok(d.blocking_pick_folder().and_then(|f| f.into_path().ok()))
    })
    .await
}

/// The members at `indexes`, or all of them.
fn chosen(archive: &Archive, indexes: Option<&[usize]>) -> impl Fn(&Entry) -> bool + use<> {
    // an entry is told by its address: names can repeat
    let set: Option<HashSet<usize>> =
        indexes.map(|l| l.iter().filter_map(|&i| archive.entries().get(i)).map(|e| std::ptr::from_ref(e).addr()).collect());
    move |e| set.as_ref().is_none_or(|s| s.contains(&std::ptr::from_ref(e).addr()))
}

#[derive(Serialize)]
struct Existing {
    count: usize,
    names: Vec<String>,
}

/// What has to be asked before extracting: `needPassword`, or which files are already there.
#[tauri::command]
async fn check(app: AppHandle, indexes: Option<Vec<usize>>, dest: PathBuf) -> Result<Existing> {
    blocking(move || {
        private::refuse(&dest)?;
        let open = app.state::<App>().archive()?;
        let want = chosen(&open.archive, indexes.as_deref());
        if open.password.is_none() && open.archive.entries().iter().any(|e| e.encrypted && want(e)) {
            return Err(Failure::code("needPassword"));
        }
        let found = open.archive.extractor().select(want).existing(dest)?;
        let name = |p: &PathBuf| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        Ok(Existing { count: found.len(), names: found.iter().take(2).map(name).collect() })
    })
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Conflict {
    Skip,
    Both,
    Replace,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Step {
    name: String,
    percent: f64,
    files: usize,
    total_files: usize,
}

/// Some members by name, and how many there are in all.
#[derive(Serialize)]
struct Group<T> {
    count: usize,
    items: Vec<T>,
}

impl<T> Default for Group<T> {
    fn default() -> Self {
        Group { count: 0, items: Vec::new() }
    }
}

impl<T> Group<T> {
    fn push(&mut self, t: impl FnOnce() -> T) {
        self.count += 1;
        if self.items.len() < 200 {
            self.items.push(t());
        }
    }
}

#[derive(Serialize)]
struct Failed {
    name: String,
    why: Failure,
}

#[derive(Serialize)]
struct Renamed {
    name: String,
    /// Its name on disk.
    now: String,
}

#[derive(Default, Serialize)]
struct Summary {
    cancelled: bool,
    extracted: usize,
    /// Files that were to be extracted.
    files: usize,
    failed: Group<Failed>,
    existed: Group<String>,
    links: Group<String>,
    renamed: Group<Renamed>,
}

/// Marks an extraction as running, and as over however it ends.
struct Running<'a> {
    app: &'a App,
    window: &'a WebviewWindow,
}

impl<'a> Running<'a> {
    fn start(app: &'a App, window: &'a WebviewWindow) -> Result<Running<'a>> {
        if app.extracting.swap(true, Relaxed) {
            return Err(Failure::code("busy"));
        }
        app.cancel.store(false, Relaxed);
        Ok(Running { app, window })
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.app.extracting.store(false, Relaxed);
        let _ = self.window.set_progress_bar(ProgressBarState { status: Some(ProgressBarStatus::None), progress: None });
        if self.app.closing.load(Relaxed) {
            let _ = self.window.destroy();
        }
    }
}

/// Tells `step` how far the work is, 20 times a second at most.
fn paced(step: impl Fn(Step) + Sync) -> impl Fn(rarchive::Progress<'_>) + Sync {
    let began = Instant::now();
    let next = AtomicU64::new(0);
    move |p| {
        // called for every piece of data from every thread
        let now = began.elapsed();
        let due = next.load(Relaxed);
        if (now.as_millis() as u64) < due || next.compare_exchange(due, (now + Duration::from_millis(50)).as_millis() as u64, Relaxed, Relaxed).is_err() {
            return;
        }
        let part = |n: f64, of: f64| if of > 0.0 { (n / of * 100.0).min(100.0) } else { 0.0 };
        let percent = if p.total_bytes > 0 { part(p.bytes as f64, p.total_bytes as f64) } else { part(p.files as f64, p.total_files as f64) };
        step(Step { name: p.name.to_string(), percent, files: p.files, total_files: p.total_files });
    }
}

/// Extracts what `want`s into `dest`.
fn run(archive: &Archive, want: impl Fn(&Entry) -> bool, dest: &Path, existing: OnConflict, cancel: &AtomicBool, step: impl Fn(Step) + Sync) -> Result<Summary> {
    private::refuse(dest)?;
    let report = archive.extractor().select(want).progress(paced(step)).cancel(cancel).on_conflict(existing).run(dest)?;
    let mut s = Summary { cancelled: report.cancelled, extracted: report.extracted(), files: report.items.iter().filter(|i| !i.is_dir).count(), ..Summary::default() };
    for i in report.items {
        match i.outcome {
            Outcome::Extracted if i.renamed && !i.is_dir => {
                let now = i.path.as_deref().and_then(Path::file_name).unwrap_or_default().to_string_lossy().into_owned();
                s.renamed.push(|| Renamed { name: i.name, now });
            }
            Outcome::Exists => s.existed.push(|| i.name),
            Outcome::Link => s.links.push(|| i.name),
            Outcome::Failed(e) => s.failed.push(|| Failed { name: i.name, why: e.into() }),
            _ => {}
        }
    }
    Ok(s)
}

/// How far the work is, in the taskbar and on screen.
fn tell(window: &WebviewWindow, steps: &Channel<Step>, s: Step) {
    let _ = window.set_progress_bar(ProgressBarState { status: Some(ProgressBarStatus::Normal), progress: Some(s.percent as u64) });
    let _ = steps.send(s);
}

#[tauri::command]
async fn extract(window: WebviewWindow, indexes: Option<Vec<usize>>, dest: PathBuf, existing: Conflict, steps: Channel<Step>) -> Result<Summary> {
    blocking(move || {
        let app = window.state::<App>();
        let open = app.archive()?;
        let running = Running::start(&app, &window)?;
        let existing = match existing {
            Conflict::Skip => OnConflict::Skip,
            Conflict::Both => OnConflict::Rename,
            Conflict::Replace => OnConflict::Replace,
        };
        let summary = run(&open.archive, chosen(&open.archive, indexes.as_deref()), &dest, existing, &app.cancel, |s| tell(&window, &steps, s))?;
        drop(running);
        *lock(&app.last) = Some(dest);
        Ok(summary)
    })
    .await
}

/// Something to put into an archive.
#[derive(Serialize)]
struct Input {
    path: PathBuf,
    dir: bool,
    /// Of a file.
    size: u64,
    /// By its name, an archive to open.
    archive: bool,
}

const ARCHIVES: [&str; 16] = ["rar", "zip", "7z", "tar", "gz", "tgz", "bz2", "tbz", "tbz2", "xz", "txz", "zst", "tzst", "001", "cbr", "cbz"];

#[derive(Serialize)]
struct Inputs {
    items: Vec<Input>,
    /// Where the archive could go, and its name without an extension.
    dir: PathBuf,
    name: String,
}

/// What was dropped or picked.
#[tauri::command]
async fn look(paths: Vec<PathBuf>) -> Result<Inputs> {
    blocking(move || {
        let (dir, name) = create::suggest(&paths);
        let input = |path: PathBuf| {
            let m = path.metadata().ok();
            let is_dir = m.as_ref().is_some_and(|m| m.is_dir());
            let archive = !is_dir && path.extension().is_some_and(|x| ARCHIVES.iter().any(|a| x.eq_ignore_ascii_case(a)));
            Input { dir: is_dir, size: m.map_or(0, |m| m.len()), archive, path }
        };
        Ok(Inputs { items: paths.into_iter().map(input).collect(), dir, name })
    })
    .await
}

#[tauri::command]
async fn pick_inputs(app: AppHandle, window: WebviewWindow, folders: bool) -> Result<Vec<PathBuf>> {
    blocking(move || {
        let l = settings::load(&data(&app)?).language;
        let d = app.dialog().file().set_parent(&window).set_title(l.pick("Add to the archive", "إضافة إلى الأرشيف"));
        let picked = if folders { d.blocking_pick_folders() } else { d.blocking_pick_files() };
        Ok(picked.unwrap_or_default().into_iter().filter_map(|f| f.into_path().ok()).collect())
    })
    .await
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Making {
    inputs: Vec<PathBuf>,
    dir: PathBuf,
    /// Without the extension.
    name: String,
    seven: bool,
    level: String,
    password: Option<String>,
    hide_names: bool,
    replace: bool,
}

#[tauri::command]
async fn make(window: WebviewWindow, making: Making, steps: Channel<Step>) -> Result<create::Made> {
    blocking(move || {
        let app = window.state::<App>();
        let m = making;
        if !create::valid(&m.name) {
            return Err(Failure::code("badName"));
        }
        let running = Running::start(&app, &window)?;
        let level = match m.level.as_str() {
            "store" => Level::Store,
            "fast" => Level::Fast,
            "best" => Level::Best,
            _ => Level::Normal,
        };
        let options = create::Options { level, password: m.password, hide_names: m.hide_names && m.seven, replace: m.replace };
        let target = m.dir.join(format!("{}.{}", m.name, if m.seven { "7z" } else { "zip" }));
        let made = create::run(&m.inputs, &target, options, &app.cancel, |s| tell(&window, &steps, s))?;
        drop(running);
        *lock(&app.last) = Some(m.dir);
        Ok(made)
    })
    .await
}

#[tauri::command]
fn cancel(app: State<App>) {
    app.cancel.store(true, Relaxed);
}

/// Shows the folder of the last extraction in Explorer.
#[tauri::command]
fn show_folder(app: State<App>) -> Result<()> {
    show(&lock(&app.last).clone().ok_or_else(|| Failure::code("closed"))?)
}

fn show(dir: &Path) -> Result<()> {
    if !dir.is_dir() {
        return Err(Failure::code("notFound"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // by its full path, so that nothing else named explorer runs; quoted by hand, as Explorer
        // splits its command line at commas too. A path can't contain a quote.
        let exe = Path::new(&std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into())).join("explorer.exe");
        let mut arg = std::ffi::OsString::from("\"");
        arg.push(dir);
        arg.push("\"");
        std::process::Command::new(exe).raw_arg(arg).spawn().map_err(rarchive::Error::from)?;
    }
    #[cfg(not(windows))]
    std::process::Command::new(if cfg!(target_os = "macos") { "open" } else { "xdg-open" }).arg(dir).spawn().map_err(rarchive::Error::from)?;
    Ok(())
}

/// The full window is drawn by WebView2. The installer adds it where Windows lacks it; a package
/// from the Store cannot.
#[cfg(windows)]
fn no_webview() {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::{IDOK, MB_ICONINFORMATION, MB_OKCANCEL, MB_RIGHT, MB_RTLREADING, MESSAGEBOX_STYLE, MessageBoxW, SW_SHOWNORMAL};
    use windows::core::{HSTRING, w};
    let l = quick::data().map(|d| settings::load(&d).language).unwrap_or_default();
    let text = HSTRING::from(l.pick(
        "RaRix needs Microsoft Edge WebView2, which is missing from this computer. It is free, from Microsoft.\n\nPress OK to open its page, install the Evergreen Runtime, then start RaRix again.",
        "يحتاج RaRix إلى Microsoft Edge WebView2، وهو غير موجود على هذا الجهاز. وهو مجاني من Microsoft.\n\nاضغط «موافق» لفتح صفحته، وثبّت Evergreen Runtime، ثم شغّل RaRix من جديد.",
    ));
    let side = l.pick(MESSAGEBOX_STYLE(0), MB_RIGHT | MB_RTLREADING);
    // SAFETY: NUL-terminated strings, alive for the calls
    unsafe {
        if MessageBoxW(None, &text, w!("RaRix"), MB_OKCANCEL | MB_ICONINFORMATION | side) == IDOK {
            ShellExecuteW(None, w!("open"), w!("https://developer.microsoft.com/microsoft-edge/webview2/"), None, None, SW_SHOWNORMAL);
        }
    }
}

fn main() {
    // from Explorer's menu: a small native window, which needs a tenth of the memory of this one
    #[cfg(windows)]
    {
        let args = || std::env::args_os().skip(1);
        let inputs = to_compress(args(), std::io::stdin());
        if !inputs.is_empty() {
            return quick::start(quick::Job::Compress(inputs));
        }
        if let (Some(path), Some(into)) = command_line(args()) {
            return quick::start(quick::Job::Extract(path, into));
        }
        if tauri::webview_version().is_err() {
            return no_webview();
        }
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(App::default())
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let app = window.state::<App>();
                // an extraction first removes its unfinished files
                if app.extracting.load(Relaxed) {
                    app.closing.store(true, Relaxed);
                    app.cancel.store(true, Relaxed);
                    api.prevent_close();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            start, set_settings, recents, clear_recents, open, unlock, set_encoding, pick_archive, pick_folder, check, extract, look, pick_inputs, make, cancel, show_folder
        ])
        .run(tauri::generate_context!())
        .expect("the window could not be created");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_are_named_after_the_archive() {
        let d = std::env::temp_dir();
        for (file, dir) in [
            ("photos.rar", "photos"),
            ("photos.part1.rar", "photos"),
            ("photos.PART03.rar", "photos"),
            ("photos.7z.001", "photos"),
            ("a.b.zip", "a.b"),
            ("src-1.2.tar.gz", "src-1.2"),
            ("src.tar", "src"),
            ("notes.txt.gz", "notes.txt"),
            ("مشروع 2006.zip", "مشروع 2006"),
            ("عمل.partمن.zip", "عمل.partمن"),
            ("x.€€.zip", "x.€€"),
            ("ends. .zip", "ends"),
            (".zip", "RaRix"),
            ("none", "none"),
        ] {
            assert_eq!(folder_for(&d.join(file)), d.join(dir), "{file}");
        }
    }

    #[test]
    fn command_lines() {
        let line = |a: &[&str]| command_line(a.iter().map(std::ffi::OsString::from));
        let p = std::path::absolute("a.rar").unwrap();
        assert_eq!(line(&[]), (None, None));
        assert_eq!(line(&["a.rar"]), (Some(p.clone()), None));
        assert_eq!(line(&["--extract", "a.rar"]), (Some(p.clone()), Some(Place::Folder)));
        assert_eq!(line(&["--extract-here", "a.rar", "b.rar"]), (Some(p.clone()), Some(Place::Here)));
        assert_eq!(line(&["--extract"]), (None, None));
        assert_eq!(line(&["--other", "a.rar"]), (Some(p), None));
    }

    #[test]
    #[cfg(windows)]
    fn what_to_compress() {
        let get = |a: &[&str], list: &[u8]| to_compress(a.iter().map(std::ffi::OsString::from), list);
        let full = |a: &[&str]| a.iter().map(|p| std::path::absolute(p).unwrap()).collect::<Vec<_>>();
        assert_eq!(get(&["--compress", "a", "--b", "ج 1"], b""), full(&["a", "--b", "ج 1"]));
        let list = b"a\0\0\0\x28\x06\0\0\0\0";
        assert_eq!(get(&["--compress-list"], list), full(&["a", "ب"]));
        // cut short, it is not half a selection
        for n in 0..list.len() {
            assert!(get(&["--compress-list"], &list[..n]).is_empty(), "{n}");
        }
        assert!(get(&["--compress"], list).is_empty());
        assert!(get(&["a.rar", "--compress", "b"], list).is_empty());
    }
}
