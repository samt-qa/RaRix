//! The small window of what Explorer's menu starts, extracting or making a ZIP: progress, then the
//! outcome. A plain Windows window, so that nothing of the web view is loaded for it. It says the same things
//! as the full window (`ui/app.js`), in the same words.
//!
//! The work is done on a thread of its own ([`work`]), which says what to show ([`View`]) and waits
//! for the answers to its questions. The window's own thread lays each view out from top to bottom
//! and makes the window as tall as it needs.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use rarchive::{NameEncoding, OnConflict};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::GdiPlus as gp;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::SystemServices::{SS_ENDELLIPSIS, SS_NOPREFIX, SS_RIGHT};
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, EM_SETMARGINS, EM_SETPASSWORDCHAR, ODS_FLAGS, ODS_FOCUS, ODS_SELECTED, SetWindowTheme, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus, IsWindowEnabled, SetFocus, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::Shell::{DefSubclassProc, ITaskbarList3, SetWindowSubclass, TBPF_NOPROGRESS, TaskbarList};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use crate::create::{self, Made};
use crate::error::Failure;
use crate::settings::{self, Language, Theme};
use crate::{Group, Place, Result, Step, Summary, disk_size, folder_for, lock, open_archive, private, recent, run, show};

/// The app's identifier (tauri.conf.json), which names its data folder.
const IDENTIFIER: &str = "qa.samt.rarix";

pub fn data() -> Option<PathBuf> {
    Some(Path::new(&std::env::var_os("LOCALAPPDATA")?).join(IDENTIFIER))
}

// ---- words ----

/// Characters that reorder or hide text would let a name pass for another.
fn plain(s: &str) -> String {
    let odd = |c| matches!(c, '\0'..='\x1f' | '\x7f' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    s.chars().map(|c| if odd(c) { '\u{fffd}' } else { c }).collect()
}

/// Left-to-right text among Arabic.
fn ltr(s: &str) -> String {
    format!("\u{202a}{s}\u{202c}")
}

/// A name in its own direction, whatever is around it; its extension stays apart from a number
/// before it.
fn name(s: &str) -> String {
    let s = plain(s);
    let arabic = |s: &str| s.chars().any(|c| ('\u{600}'..='\u{6ff}').contains(&c));
    match s.rsplit_once('.') {
        Some((stem, ext)) if arabic(stem) && !arabic(ext) => format!("\u{202b}{stem}\u{200f}.{ext}\u{202c}"),
        _ if arabic(&s) => format!("\u{202b}{s}\u{202c}"),
        _ => ltr(&s),
    }
}

/// `D:\…\folder`
fn short(p: &Path) -> String {
    let full = plain(&p.to_string_lossy());
    let parts: Vec<&str> = full.split('\\').filter(|s| !s.is_empty()).collect();
    ltr(&if parts.len() > 2 && !full.starts_with("\\\\") { format!("{}\\…\\{}", parts[0], parts[parts.len() - 1]) } else { full })
}

fn num(n: usize) -> String {
    let d = n.to_string();
    let mut out = String::new();
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// So many files; `after` a noun or preposition («من ملفين»).
fn files(l: Language, n: usize, after: bool) -> String {
    if l == Language::English {
        return if n == 1 { "1 file".into() } else { format!("{} files", if n == 0 { "No".into() } else { num(n) }) };
    }
    match (n, n % 100) {
        (0, _) => "لا ملفات".into(),
        (1, _) => "ملف واحد".into(),
        (2, _) => if after { "ملفين" } else { "ملفان" }.into(),
        (_, 3..=10) => num(n) + " ملفات",
        (_, 11..=99) => num(n) + " ملفًا",
        _ => num(n) + " ملف",
    }
}

fn size(l: Language, n: u64) -> String {
    const MB: u64 = 1 << 20;
    const GB: u64 = 1 << 30;
    match n {
        GB.. => format!("{:.2} {}", n as f64 / GB as f64, l.pick("GB", "غ.ب")),
        MB.. => format!("{:.1} {}", n as f64 / MB as f64, l.pick("MB", "م.ب")),
        _ => format!("{} {}", num(n.div_ceil(1024) as usize), l.pick("KB", "ك.ب")),
    }
}

/// What stopped the work: a title, and what to do about it.
fn words(l: Language, f: &Failure) -> (&'static str, &'static str) {
    match f.code {
        "notArchive" => l.pick(
            ("This file is not an archive RaRix can open", "RaRix opens RAR, ZIP, 7z, TAR, GZ, BZ2, XZ and ZST files. This may be another kind of file, or its download did not finish."),
            ("هذا الملف ليس أرشيفًا يمكن فتحه", "يفتح RaRix ملفات RAR وZIP و7z وTAR وGZ وBZ2 وXZ وZST. قد يكون الملف من نوع آخر، أو لم يكتمل تنزيله."),
        ),
        "oldFormat" => l.pick(
            ("This archive is from a very old version", "It was made with a version of RAR from before 1996 and cannot be opened here."),
            ("هذا الأرشيف من إصدار قديم جدًا", "أُنشئ بإصدار RAR من قبل عام 1996، ولا يمكن فتحه هنا."),
        ),
        "unsupported" => l.pick(
            ("This archive uses an unsupported feature", "It was compressed or encrypted in a way RaRix cannot open."),
            ("يستخدم هذا الأرشيف ميزة غير مدعومة", "ضُغط أو شُفّر بطريقة لا يفتحها RaRix."),
        ),
        "missingVolume" => l.pick(
            ("A part of this archive is missing", "Put all of its parts in one folder, then open the first one."),
            ("ينقص جزء من هذا الأرشيف", "ضع كل أجزاء الأرشيف في مجلد واحد ثم افتح الجزء الأول."),
        ),
        "damaged" => l.pick(
            ("This archive is damaged", "Its contents cannot be read. If you still have the source, download it again."),
            ("هذا الأرشيف تالف", "لا يمكن قراءة محتوياته. إن كان لديك مصدره فنزّله من جديد."),
        ),
        "diskFull" => l.pick(
            ("There is not enough space", "Free some space on the disk, or choose a place on another one."),
            ("لا توجد مساحة كافية للاستخراج", "أفرغ مساحة على القرص، أو اختر مكانًا على قرص آخر."),
        ),
        "denied" => l.pick(
            ("Windows does not allow access to this place", "Open the archive in RaRix and choose another folder to extract to."),
            ("لا يسمح Windows بالوصول إلى هذا المكان", "افتح الأرشيف في RaRix واختر مجلدًا آخر للاستخراج."),
        ),
        "privateFolder" => l.pick(
            ("Other programs would not see the files here", "Windows hides what a Store app writes under AppData. Open the archive in RaRix and choose another folder."),
            ("لن ترى البرامج الأخرى الملفات هنا", "يخفي Windows ما تكتبه تطبيقات المتجر داخل AppData. افتح الأرشيف في RaRix واختر مجلدًا آخر."),
        ),
        "notFound" => l.pick(
            ("The file or folder is no longer there", "It may have been moved or deleted, or its drive disconnected."),
            ("لم يعد الملف أو المجلد موجودًا", "ربما نُقل أو حُذف أو فُصل القرص الذي كان عليه."),
        ),
        "inUse" => l.pick(
            ("The file is open in another program", "Close it there, then try again."),
            ("الملف مفتوح في برنامج آخر", "أغلقه هناك ثم أعد المحاولة."),
        ),
        _ => l.pick(
            ("This could not be completed", "The system reported:"),
            ("تعذر إكمال العملية", "هذا ما أبلغ به النظام:"),
        ),
    }
}

/// The same when making a ZIP, where the trouble is with its place: what can't be read is only
/// left out.
fn making_words(l: Language, f: &Failure) -> (&'static str, &'static str) {
    match f.code {
        "denied" => l.pick(
            ("Windows does not allow writing in this folder", "Open RaRix, add the files there, and choose another place for the ZIP."),
            ("لا يسمح Windows بالكتابة في هذا المجلد", "افتح RaRix وأضف الملفات فيه، ثم اختر مكانًا آخر لملف ZIP."),
        ),
        "privateFolder" => l.pick(
            ("Other programs would not see the ZIP here", "Windows hides what a Store app writes under AppData. Open RaRix, add the files there, and choose another place."),
            ("لن ترى البرامج الأخرى ملف ZIP هنا", "يخفي Windows ما تكتبه تطبيقات المتجر داخل AppData. افتح RaRix وأضف الملفات فيه، ثم اختر مكانًا آخر."),
        ),
        "diskFull" => l.pick(
            ("There is not enough space", "Free some space on the disk, or open RaRix and create the ZIP on another one."),
            ("لا توجد مساحة كافية لملف ZIP", "أفرغ مساحة على القرص، أو افتح RaRix وأنشئ الملف على قرص آخر."),
        ),
        "exists" => l.pick(
            ("Another file took this name in the meantime", "It was left as it is. Compress again, and the ZIP gets another name."),
            ("ظهر ملف آخر بهذا الاسم أثناء الضغط", "بقي ذلك الملف كما هو. أعد الضغط ليُنشأ ملف ZIP باسم آخر."),
        ),
        "notFound" | "inUse" => words(l, f),
        _ => words(l, &Failure::code("other")),
    }
}

/// Why a single file was not added.
fn left_out(l: Language, f: &Failure) -> String {
    match f.code {
        "inUse" => l.pick("It is open in another program", "مفتوح في برنامج آخر"),
        "denied" => l.pick("Windows does not allow reading it", "لا يسمح Windows بقراءته"),
        "notFound" => l.pick("It is no longer there", "لم يعد موجودًا"),
        "exists" => l.pick("Something else of this name is already in the ZIP", "في ملف ZIP عنصر آخر بالاسم نفسه"),
        "unsafePath" => l.pick("Something of this name or kind cannot go into a ZIP", "لا يمكن حفظ ما له هذا الاسم أو النوع في ملف ZIP"),
        _ => return f.detail.as_deref().map_or_else(|| l.pick("It could not be read", "تعذرت قراءته").into(), plain),
    }
    .into()
}

/// Why a single file was not extracted.
fn reason(l: Language, f: &Failure) -> String {
    match f.code {
        "damaged" => l.pick("Its data in the archive is damaged", "بياناته داخل الأرشيف تالفة"),
        "missingVolume" => l.pick("The part of the archive that holds it is missing", "ينقص جزء الأرشيف الذي يحتويه"),
        "unsupported" => l.pick("It was compressed or encrypted in an unsupported way", "ضُغط أو شُفّر بطريقة غير مدعومة"),
        "unsafePath" => l.pick("Its name tries to write outside the folder", "يحاول اسمه الكتابة خارج مجلد الاستخراج"),
        "denied" => l.pick("Windows does not allow writing in its place", "لا يسمح Windows بالكتابة في مكانه"),
        "inUse" => l.pick("The file in its place is open in another program", "الملف الموجود في مكانه مفتوح في برنامج آخر"),
        "badPassword" => l.pick("The password does not open it", "كلمة المرور لا تفتحه"),
        "needPassword" => l.pick("It needs a password", "يحتاج إلى كلمة مرور"),
        _ => return f.detail.clone().unwrap_or_else(|| l.pick("This could not be completed", "تعذر إكمال العملية").into()),
    }
    .into()
}

fn title(l: Language, s: &Summary) -> String {
    if s.cancelled {
        l.pick("Extraction cancelled", "أُلغي الاستخراج").into()
    } else if s.extracted == s.files {
        l.pick("Extraction complete", "اكتمل الاستخراج").into()
    } else if s.extracted > 0 {
        let (n, all) = (num(s.extracted), files(l, s.files, true));
        l.pick(format!("Extracted {n} of {all}"), format!("استُخرج {n} من {all}"))
    } else {
        l.pick("No file was extracted", "لم يُستخرج أي ملف").into()
    }
}

/// Title, the name when there is a ZIP, and what there is to say about it.
fn made_words(l: Language, m: &Made) -> (&'static str, String) {
    if m.cancelled {
        return (l.pick("Compression cancelled", "أُلغي الضغط"), l.pick("The unfinished ZIP was deleted.", "حُذف ملف ZIP غير المكتمل.").into());
    }
    let Some(now) = m.size else {
        let why = match (&m.failed.items[..], m.links.count) {
            ([one], 0) => format!("{}: {}", name(&one.name), left_out(l, &one.why)),
            ([], _) => l.pick("Links are not added, and nothing else was selected.", "لا تُضاف الروابط، ولم يُحدد غيرها.").into(),
            _ => l.pick("Nothing in the selection could be added.", "تعذرت إضافة كل ما حُدد.").into(),
        };
        return (l.pick("No ZIP was created", "لم يُنشأ ملف ZIP"), why);
    };
    let mut what = size(l, now);
    if m.failed.count > 0 && m.added == 0 {
        return (l.pick("No file could be added", "تعذرت إضافة أي ملف"), l.pick("The ZIP has only folders in it.", "ليس في ملف ZIP إلا مجلدات.").into());
    }
    if m.failed.count > 0 {
        // the sizes are not of the same files
        return (l.pick("ZIP created without some files", "أُنشئ ملف ZIP دون بعض الملفات"), what);
    }
    let less = m.before.saturating_sub(now) as f64 / m.before.max(1) as f64 * 100.0;
    if less >= 1.0 {
        what += &l.pick(format!(", {}% smaller than the files", less as u32), format!("، أصغر من الملفات بنسبة {}", ltr(&format!("{}%", less as u32))));
    }
    (l.pick("ZIP created", "أُنشئ ملف ZIP"), what)
}

/// What is not in the ZIP, unless that was said already; folders can be among it.
fn made_details(l: Language, m: &Made) -> String {
    let mut out = String::new();
    if m.size.is_none() && m.failed.count + m.links.count == 1 {
        return out;
    }
    let title = l.pick(format!("Could not be added ({})", num(m.failed.count)), format!("تعذرت إضافته ({})", num(m.failed.count)));
    part(l, &mut out, &m.failed, title, |f| format!("{}: {}", name(&f.name), left_out(l, &f.why)));
    let title = l.pick(format!("Links skipped, since they only point elsewhere ({})", num(m.links.count)), format!("روابط لم تُضف لأنها تشير إلى مكان آخر ({})", num(m.links.count)));
    part(l, &mut out, &m.links, title, |f| name(f));
    out.trim_end().into()
}

/// One list among the details.
fn part<T>(l: Language, out: &mut String, g: &Group<T>, title: String, row: impl Fn(&T) -> String) {
    if g.count == 0 {
        return;
    }
    *out += &format!("{title}:\r\n");
    for x in &g.items {
        *out += &format!("  {}\r\n", row(x));
    }
    if g.count > g.items.len() {
        let rest = g.count - g.items.len();
        *out += &l.pick(format!("  and {} more\r\n", num(rest)), format!("  و{} أخرى\r\n", files(l, rest, false)));
    }
    *out += "\r\n";
}

/// Everything the outcome has to say beyond its title; empty when all went as expected.
fn details(l: Language, s: &Summary) -> String {
    // so many files and what became of them, of one and of more
    let of = |n: usize, english: [&str; 2], arabic: [&str; 2]| format!("{} {}", files(l, n, false), l.pick(english, arabic)[(n != 1) as usize]);
    let mut out = String::new();
    if s.cancelled {
        let n = files(l, s.extracted, false);
        out += &if s.extracted > 0 {
            l.pick(format!("{n} finished before you cancelled."), format!("بقي {n} مما اكتمل قبل الإلغاء."))
        } else {
            l.pick("No file finished before you cancelled.", "لم يكتمل أي ملف قبل الإلغاء.").into()
        };
        out += "\r\n\r\n";
    }
    let title = of(s.failed.count, ["could not be extracted"; 2], ["لم يُستخرج", "لم تُستخرج"]);
    part(l, &mut out, &s.failed, title, |f| format!("{}: {}", name(&f.name), reason(l, &f.why)));
    let title = of(s.existed.count, ["left as it was in the folder", "left as they were in the folder"], ["بقي كما هو في المجلد", "بقيت كما هي في المجلد"]);
    part(l, &mut out, &s.existed, title, |f| name(f));
    let title = of(s.links.count, ["skipped: links can lead outside the folder"; 2], ["من نوع الاختصارات، لا تُنشأ لأنها قد تقود إلى خارج المجلد"; 2]);
    part(l, &mut out, &s.links, title, |f| name(f));
    let title = of(s.renamed.count, ["renamed"; 2], ["باسم جديد", "بأسماء جديدة"]);
    part(l, &mut out, &s.renamed, title, |r| format!("{} {} {}", name(&r.now), l.pick("was", "كان"), name(&r.name)));
    out.trim_end().into()
}

// ---- the work ----

/// What was chosen in the menu.
pub enum Job {
    Extract(PathBuf, Place),
    /// Into one ZIP, next to them.
    Compress(Vec<PathBuf>),
}

#[derive(Clone)]
enum View {
    /// Nothing to show yet.
    Opening,
    Password { wrong: bool },
    Existing { count: usize, names: Vec<String> },
    Progress,
    Done { summary: Arc<Summary>, dest: PathBuf, details: bool },
    Made { made: Arc<Made>, details: bool },
    Error(Arc<Failure>),
}

enum Answer {
    Password(String),
    Existing(OnConflict),
}

/// What the two threads have in common.
struct Shared {
    window: isize,
    view: Mutex<Option<View>>,
    step: Mutex<Option<Step>>,
    cancel: AtomicBool,
    /// Extracting or compressing: what is unfinished has to go before the window does.
    busy: AtomicBool,
}

impl Shared {
    fn show(&self, v: View) {
        *lock(&self.view) = Some(v);
        // SAFETY: a message to a window, which may be gone
        let _ = unsafe { PostMessageW(Some(HWND(self.window as _)), WM_VIEW, WPARAM(0), LPARAM(0)) };
    }
}

/// `None` when the window went away over a question.
fn work(s: &Shared, path: &Path, place: Place, answers: &Receiver<Answer>) -> Result<Option<View>> {
    let dest = match place {
        Place::Folder => folder_for(path),
        Place::Here => path.parent().unwrap_or(path).to_path_buf(),
    };
    private::refuse(&dest)?;
    let mut password: Option<String> = None;
    let mut archive = loop {
        match open_archive(path, password.as_deref(), false) {
            Ok(a) if password.is_some() || !a.entries().iter().any(|e| e.encrypted) => break a,
            Ok(_) => {}
            Err(e) if matches!(e.code, "needPassword" | "badPassword") => {}
            Err(e) => return Err(e),
        }
        s.show(View::Password { wrong: password.is_some() });
        let Ok(Answer::Password(p)) = answers.recv() else { return Ok(None) };
        password = Some(p);
    };
    archive.set_name_encoding(NameEncoding::Auto);
    if let Some(d) = data() {
        recent::add(&d, path, disk_size(&archive));
    }
    let found = archive.extractor().existing(&dest)?;
    let existing = if found.is_empty() {
        OnConflict::Skip
    } else {
        let names = found.iter().take(2).map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
        s.show(View::Existing { count: found.len(), names });
        let Ok(Answer::Existing(c)) = answers.recv() else { return Ok(None) };
        c
    };
    s.busy.store(true, Relaxed);
    s.show(View::Progress);
    let summary = run(&archive, |_| true, &dest, existing, &s.cancel, |step| *lock(&s.step) = Some(step));
    s.busy.store(false, Relaxed);
    Ok(Some(View::Done { summary: Arc::new(summary?), dest, details: false }))
}

fn compress(s: &Shared, inputs: &[PathBuf], target: &Path) -> Result<View> {
    s.busy.store(true, Relaxed);
    s.show(View::Progress);
    let made = create::run(inputs, target, create::Options::default(), &s.cancel, |step| *lock(&s.step) = Some(step));
    s.busy.store(false, Relaxed);
    Ok(View::Made { made: Arc::new(made?), details: false })
}

// ---- drawing ----

const MAROON: u32 = 0x8a1538;
const MAROON_DEEP: u32 = 0x6b0f2a;
const MAROON_LINE: u32 = 0xa44a65;
const ON_MAROON: u32 = 0xffffff;
const ON_MAROON_SOFT: u32 = 0xf3d3dc;
const GOLD: u32 = 0xe0ae55;

struct Colors {
    dark: bool,
    page: u32,
    ink: u32,
    soft: u32,
    line: u32,
    pick: u32,
    accent: u32,
    bad: u32,
}
static LIGHT: Colors = Colors { dark: false, page: 0xffffff, ink: 0x2b1018, soft: 0x75545e, line: 0xeadde1, pick: 0xf8e6eb, accent: 0x8a1538, bad: 0xb3261e };
static DARK: Colors = Colors { dark: true, page: 0x1d1115, ink: 0xf6e9ed, soft: 0xc0a1ab, line: 0x3d2830, pick: 0x47202e, accent: 0xf08aa6, bad: 0xffa59c };

fn dark_mode() -> bool {
    let (mut light, mut size) = (1u32, 4u32);
    let key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    // SAFETY: a DWORD-sized buffer and its size
    let _ = unsafe { RegGetValueW(HKEY_CURRENT_USER, key, w!("AppsUseLightTheme"), RRF_RT_REG_DWORD, None, Some((&raw mut light).cast()), Some(&mut size)) };
    light == 0
}

fn rgb(c: u32) -> COLORREF {
    COLORREF((c & 0xff) << 16 | c & 0xff00 | c >> 16)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

unsafe fn fill(dc: HDC, r: &RECT, c: u32) {
    unsafe {
        SetDCBrushColor(dc, rgb(c));
        FillRect(dc, r, HBRUSH(GetStockObject(DC_BRUSH).0));
    }
}

/// Runs `f` with an anti-aliasing GDI+ canvas on `dc`.
unsafe fn smooth(dc: HDC, f: impl FnOnce(*mut gp::GpGraphics)) {
    unsafe {
        let mut g = std::ptr::null_mut();
        if gp::GdipCreateFromHDC(dc, &mut g) == gp::Ok {
            gp::GdipSetSmoothingMode(g, gp::SmoothingModeAntiAlias);
            f(g);
            gp::GdipDeleteGraphics(g);
        }
    }
}

/// A rounded box with a border `width` thick.
unsafe fn round(dc: HDC, r: &RECT, radius: i32, inside: u32, border: u32, width: i32) {
    let width = width as f32;
    let (x, y) = (r.left as f32 + width / 2.0, r.top as f32 + width / 2.0);
    let (w, h) = ((r.right - r.left) as f32 - width - 1.0, (r.bottom - r.top) as f32 - width - 1.0);
    let d = radius as f32 * 2.0;
    unsafe {
        smooth(dc, |g| {
            let (mut path, mut brush, mut pen) = (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
            gp::GdipCreatePath(gp::FillModeAlternate, &mut path);
            for (cx, cy, from) in [(x, y, 180.0), (x + w - d, y, 270.0), (x + w - d, y + h - d, 0.0), (x, y + h - d, 90.0)] {
                gp::GdipAddPathArc(path, cx, cy, d, d, from, 90.0);
            }
            gp::GdipClosePathFigure(path);
            gp::GdipCreateSolidFill(0xff00_0000 | inside, &mut brush);
            gp::GdipFillPath(g, brush.cast(), path);
            gp::GdipCreatePen1(0xff00_0000 | border, width, gp::UnitPixel, &mut pen);
            gp::GdipDrawPath(g, pen, path);
            gp::GdipDeletePen(pen);
            gp::GdipDeleteBrush(brush.cast());
            gp::GdipDeletePath(path);
        });
    }
}

unsafe fn text(dc: HDC, s: &str, r: &RECT, font: HFONT, color: u32, format: DRAW_TEXT_FORMAT) {
    // no text has no address either, which DrawText reads all the same
    if s.is_empty() {
        return;
    }
    unsafe {
        SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, rgb(color));
        DrawTextW(dc, &mut wide(s), &mut r.clone(), format | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
    }
}

/// Draws off the screen first, so that nothing flickers. `r` starts at 0, 0.
unsafe fn buffered(to: HDC, r: &RECT, f: impl FnOnce(HDC)) {
    unsafe {
        let dc = CreateCompatibleDC(Some(to));
        let bitmap = CreateCompatibleBitmap(to, r.right, r.bottom);
        let was = SelectObject(dc, bitmap.into());
        f(dc);
        let _ = BitBlt(to, 0, 0, r.right, r.bottom, Some(dc), 0, 0, SRCCOPY);
        SelectObject(dc, was);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
    }
}

// ---- the window ----

const WIDTH: i32 = 440;
const HEIGHT: i32 = 200;
const PAD: i32 = 24;
const STYLE: WINDOW_STYLE = WINDOW_STYLE(WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_CLIPCHILDREN.0);

/// In Arabic the title bar runs from the right too; what is in the window is laid out by hand.
fn ex_style(l: Language) -> WINDOW_EX_STYLE {
    WS_EX_APPWINDOW | l.pick(WINDOW_EX_STYLE(0), WS_EX_LAYOUTRTL | WS_EX_NOINHERITLAYOUT)
}

/// There is a new view.
const WM_VIEW: u32 = WM_APP;
const TICK: usize = 1;
const LATE: usize = 2;

const GO: u16 = 101;
const CLOSE: u16 = 102;
const DETAILS: u16 = 103;
const FOLDER: u16 = 104;
const REVEAL: u16 = 105;
const SKIP: u16 = 106;
const BOTH: u16 = 107;
const REPLACE: u16 = 108;
const STOP: u16 = 109;
const EDIT: u16 = 120;
const BAD: u16 = 121;
const SOFT: u16 = 122;
const PLAIN: u16 = 123;
const REPORT: u16 = 124;

#[derive(Default, Clone, Copy)]
struct Fonts {
    text: HFONT,
    small: HFONT,
    bold: HFONT,
    title: HFONT,
    big: HFONT,
}

struct Ui {
    window: HWND,
    /// Fills the window: the parent of the controls.
    canvas: Cell<HWND>,
    dpi: Cell<i32>,
    fonts: Cell<Fonts>,
    colors: &'static Colors,
    language: Language,
    view: RefCell<View>,
    step: RefCell<Option<Step>>,
    /// The archive's name.
    archive: String,
    /// The ZIP being made; `None` when extracting.
    target: Option<PathBuf>,
    /// On maroon, or on the page color.
    maroon: Cell<bool>,
    /// The border around the password box.
    field: Cell<RECT>,
    hot: Cell<HWND>,
    shown: Cell<bool>,
    closing: Cell<bool>,
    revealed: Cell<bool>,
    taskbar: Option<ITaskbarList3>,
    shared: Arc<Shared>,
    answers: Sender<Answer>,
}

/// One piece of a view, from top to bottom.
enum Piece<'a> {
    Text(u16, HFONT, &'a str),
    /// On one line, cut where it doesn't fit.
    Line(u16, HFONT, &'a str),
    Gap(i32),
    Password,
    Choice(u16, &'a str),
    Report(&'a str),
    /// Buttons at the bottom, from the right; a link goes to the far left.
    Row(&'a [(u16, &'a str)]),
}

/// Buttons that look like links.
fn link(id: u16) -> bool {
    matches!(id, DETAILS | REVEAL)
}

impl Ui {
    /// Pixels on this screen.
    fn s(&self, n: i32) -> i32 {
        n * self.dpi.get() / 96
    }

    /// The words for the user.
    fn t<T>(&self, english: T, arabic: T) -> T {
        self.language.pick(english, arabic)
    }

    /// Everything is laid out for Arabic; English is its mirror image.
    fn place(&self, r: RECT, width: i32) -> RECT {
        self.t(RECT { left: width - r.right, right: width - r.left, ..r }, r)
    }

    /// For text in the middle, and at the side it starts from.
    fn reading(&self) -> DRAW_TEXT_FORMAT {
        self.t(DT_LEFT, DT_RTLREADING)
    }
    fn lead(&self) -> DRAW_TEXT_FORMAT {
        self.t(DT_LEFT, DT_RIGHT | DT_RTLREADING)
    }

    fn back(&self) -> u32 {
        if self.maroon.get() { MAROON } else { self.colors.page }
    }

    unsafe fn make_fonts(&self) {
        let make = |face: &str, size: i32| {
            let mut f = LOGFONTW { lfHeight: -self.s(size), lfCharSet: DEFAULT_CHARSET, lfQuality: CLEARTYPE_QUALITY, ..Default::default() };
            let face = wide(face);
            f.lfFaceName[..face.len()].copy_from_slice(&face);
            unsafe { CreateFontIndirectW(&f) }
        };
        let old = self.fonts.replace(Fonts {
            text: make("Segoe UI", 14),
            small: make("Segoe UI", 13),
            bold: make("Segoe UI Semibold", 14),
            title: make("Segoe UI Semibold", 20),
            big: make("Segoe UI Light", 48),
        });
        for f in [old.text, old.small, old.bold, old.title, old.big] {
            let _ = unsafe { DeleteObject(f.into()) };
        }
    }

    unsafe fn control(&self, class: PCWSTR, s: &str, style: u32, ex: WINDOW_EX_STYLE, r: RECT, id: u16, font: HFONT) -> HWND {
        let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style);
        let r = self.place(r, self.s(WIDTH));
        unsafe {
            let h = CreateWindowExW(ex, class, &HSTRING::from(s), style, r.left, r.top, r.right - r.left, r.bottom - r.top, Some(self.canvas.get()), Some(HMENU(id as usize as _)), None, None)
                .unwrap_or_default();
            SendMessageW(h, WM_SETFONT, Some(WPARAM(font.0 as usize)), None);
            h
        }
    }

    unsafe fn measure(&self, s: &str, font: HFONT, width: i32) -> (i32, i32) {
        unsafe {
            let dc = GetDC(Some(self.canvas.get()));
            let was = SelectObject(dc, font.into());
            let mut r = RECT { right: width, ..Default::default() };
            DrawTextW(dc, &mut wide(s), &mut r, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX | self.reading());
            SelectObject(dc, was);
            ReleaseDC(Some(self.canvas.get()), dc);
            (r.right, r.bottom)
        }
    }

    unsafe fn button(&self, id: u16, label: &str, r: RECT) {
        unsafe {
            let h = self.control(w!("BUTTON"), label, BS_OWNERDRAW as u32 | WS_TABSTOP.0, WINDOW_EX_STYLE(0), r, id, self.fonts.get().text);
            let _ = SetWindowSubclass(h, Some(hover), 1, std::ptr::from_ref(self) as usize);
        }
    }

    /// Replaces what is in the window, and fits its height.
    unsafe fn build(&self, pieces: &[Piece]) {
        unsafe {
            while let Ok(h) = GetWindow(self.canvas.get(), GW_CHILD) {
                if DestroyWindow(h).is_err() {
                    break;
                }
            }
            self.field.set(RECT::default());
            self.revealed.set(false);
            let f = self.fonts.get();
            let (left, right) = (self.s(PAD), self.s(WIDTH - PAD));
            let width = right - left;
            let mut y = self.s(20);
            let row = self.s(36);
            let (side, reading) = self.t((0, WINDOW_EX_STYLE(0)), (SS_RIGHT.0, WS_EX_RTLREADING));
            for p in pieces {
                let at = |h: i32| RECT { left, top: y, right, bottom: y + h };
                match *p {
                    Piece::Gap(n) => y += self.s(n),
                    Piece::Text(id, font, s) => {
                        let h = self.measure(s, font, width).1;
                        self.control(w!("STATIC"), s, side | SS_NOPREFIX.0, reading, at(h), id, font);
                        y += h;
                    }
                    Piece::Line(id, font, s) => {
                        let h = self.measure("أ", font, width).1;
                        self.control(w!("STATIC"), s, side | SS_NOPREFIX.0 | SS_ENDELLIPSIS.0, reading, at(h), id, font);
                        y += h;
                    }
                    Piece::Password => {
                        let (h, line) = (self.s(40), self.measure("A", f.text, width).1);
                        self.field.set(at(h));
                        let top = y + (h - line) / 2;
                        let r = RECT { left: left + self.s(12), top, right: right - self.s(12), bottom: top + line };
                        self.control(w!("EDIT"), "", (ES_PASSWORD | ES_AUTOHSCROLL) as u32 | WS_TABSTOP.0, WINDOW_EX_STYLE(0), r, EDIT, f.text);
                        y += h;
                    }
                    Piece::Choice(id, s) => {
                        self.button(id, s, at(self.s(58)));
                        y += self.s(58 + 8);
                    }
                    Piece::Report(s) => {
                        let h = self.s(240);
                        let style = (ES_MULTILINE | ES_READONLY | self.t(0, ES_RIGHT)) as u32 | WS_VSCROLL.0 | WS_TABSTOP.0;
                        let e = self.control(w!("EDIT"), s, style, self.t(reading, reading | WS_EX_LEFTSCROLLBAR), at(h), REPORT, f.small);
                        if self.colors.dark {
                            let _ = SetWindowTheme(e, w!("DarkMode_Explorer"), None);
                        }
                        let margin = self.s(10);
                        SendMessageW(e, EM_SETMARGINS, Some(WPARAM((EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize)), Some(LPARAM((margin << 16 | margin) as isize)));
                        y += h;
                    }
                    Piece::Row(buttons) => {
                        y = (y + self.s(18)).max(self.s(HEIGHT - 18) - row);
                        let mut x = right;
                        for &(id, s) in buttons {
                            let w = self.measure(s, f.bold, width).0 + self.s(if link(id) { 8 } else { 40 });
                            let from = if link(id) { left } else { x - w };
                            self.button(id, s, RECT { left: from, top: y, right: from + w, bottom: y + row });
                            x -= w + self.s(10);
                        }
                        y += row + self.s(18);
                    }
                }
            }
            self.resize(y.max(self.s(HEIGHT)));
            let _ = InvalidateRect(Some(self.canvas.get()), None, true);
        }
    }

    unsafe fn resize(&self, height: i32) {
        unsafe {
            let mut r = RECT { right: self.s(WIDTH), bottom: height, ..Default::default() };
            let _ = AdjustWindowRectExForDpi(&mut r, STYLE, false, ex_style(self.language), self.dpi.get() as u32);
            let _ = SetWindowPos(self.window, None, 0, 0, r.right - r.left, r.bottom - r.top, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    fn item(&self, id: u16) -> Option<HWND> {
        // SAFETY: a lookup among the window's own controls
        unsafe { GetDlgItem(Some(self.canvas.get()), id as i32) }.ok()
    }

    unsafe fn focus(&self, id: u16) {
        if let Some(h) = self.item(id) {
            let _ = unsafe { SetFocus(Some(h)) };
        }
    }

    unsafe fn enable(&self, id: u16, on: bool) {
        if let Some(h) = self.item(id) {
            let _ = unsafe { EnableWindow(h, on) };
        }
    }

    unsafe fn show(&self, v: View) {
        unsafe {
            let f = self.fonts.get();
            *self.view.borrow_mut() = v.clone();
            self.maroon.set(matches!(v, View::Opening | View::Done { .. } | View::Made { .. }));
            if !matches!(v, View::Progress) {
                let _ = KillTimer(Some(self.window), TICK);
                if let Some(t) = &self.taskbar {
                    let _ = t.SetProgressState(self.window, TBPF_NOPROGRESS);
                }
                let _ = SetWindowTextW(self.window, &HSTRING::from(self.archive.as_str()));
            }
            match &v {
                View::Opening => return,
                View::Progress => {
                    self.build(&[]);
                    // under the text, on the side that fills last
                    let (w, h) = (self.s(88), self.s(36));
                    let (left, top) = (self.s(16), self.s(HEIGHT - 16) - h);
                    self.button(STOP, self.t("Cancel", "إلغاء"), RECT { left, top, right: left + w, bottom: top + h });
                    SetTimer(Some(self.window), TICK, 33, None);
                    self.focus(STOP);
                    return; // it comes up by itself, if it takes long
                }
                View::Password { wrong } => {
                    self.build(&[
                        Piece::Text(PLAIN, f.title, self.t("This archive is protected by a password", "هذا الأرشيف محمي بكلمة مرور")),
                        Piece::Line(SOFT, f.text, &self.archive),
                        Piece::Gap(14),
                        Piece::Text(PLAIN, f.text, self.t("Password", "كلمة المرور")),
                        Piece::Gap(4),
                        Piece::Password,
                        Piece::Gap(4),
                        Piece::Text(BAD, f.small, if *wrong { self.t("Wrong password. Check the keyboard language and Caps Lock.", "كلمة المرور غير صحيحة. تحقق من لغة لوحة المفاتيح وحالة الأحرف.") } else { " " }),
                        Piece::Row(&[(GO, self.t("Continue", "متابعة")), (CLOSE, self.t("Cancel", "إلغاء")), (REVEAL, self.t("Show password", "إظهار كلمة المرور"))]),
                    ]);
                    self.focus(EDIT);
                }
                View::Existing { count, names } => {
                    let title = if *count == 1 {
                        self.t("1 file already exists in the folder", "يوجد في المجلد ملف بالاسم نفسه").into()
                    } else {
                        let n = files(self.language, *count, false);
                        self.t(format!("{n} already exist in the folder"), format!("{n} في المجلد بالأسماء نفسها"))
                    };
                    let list = names.iter().map(|n| name(n)).collect::<Vec<_>>().join(self.t(" and ", " و"));
                    let list = if *count > 2 { self.t("Including ", "منها ").to_string() + &list } else { list };
                    let first = names[0].as_str();
                    let next = first.rsplit_once('.').map_or(format!("{first} (2)"), |(stem, ext)| format!("{stem} (2).{ext}"));
                    let both = self.t("Keep both\nThe new one is saved under a name like ", "الاحتفاظ بالاثنين\nيُحفظ الجديد باسم مثل ").to_string() + &name(&next);
                    self.build(&[
                        Piece::Text(PLAIN, f.title, &title),
                        Piece::Line(SOFT, f.text, &list),
                        Piece::Gap(14),
                        Piece::Choice(SKIP, self.t("Keep the existing file\nFiles that already exist are not extracted", "إبقاء الموجود\nلا يُستخرج ما له ملف موجود")),
                        Piece::Choice(BOTH, &both),
                        Piece::Choice(REPLACE, self.t("Replace the existing file\nReplaced once the new one is verified. This cannot be undone", "استبدال الموجود\nيُستبدل بعد التحقق من سلامة الجديد، ولا يمكن التراجع")),
                        Piece::Row(&[(CLOSE, self.t("Cancel", "إلغاء"))]),
                    ]);
                    self.focus(SKIP);
                }
                View::Done { summary: s, dest, details: open } => {
                    let what = if s.cancelled && s.extracted == 0 {
                        self.t("Unfinished files were deleted.", "حُذف ما لم يكتمل.").into()
                    } else if s.cancelled {
                        self.t("Unfinished files were deleted. The rest is in", "حُذف ما لم يكتمل، والباقي في").into()
                    } else if s.files == 0 {
                        self.t("The folders were created in", "أُنشئت المجلدات في").into()
                    } else if s.extracted == s.files {
                        files(self.language, s.files, false) + self.t(" in", " في")
                    } else {
                        self.t("Folder:", "المجلد").to_string()
                    };
                    let what = if s.cancelled && s.extracted == 0 { what } else { format!("{what} {}", short(dest)) };
                    let (heading, more) = (title(self.language, s), details(self.language, s));
                    let mut p = vec![Piece::Text(PLAIN, f.title, &heading), Piece::Gap(4), Piece::Line(SOFT, f.text, &what)];
                    let mut row = vec![(FOLDER, self.t("Open folder", "فتح المجلد")), (CLOSE, self.t("Close", "إغلاق"))];
                    if *open {
                        p.extend([Piece::Gap(14), Piece::Report(&more)]);
                    } else if !more.is_empty() {
                        row.push((DETAILS, self.t("Details", "التفاصيل")));
                    }
                    p.push(Piece::Row(&row));
                    self.build(&p);
                    // it may not even have been made
                    let folder = dest.is_dir();
                    self.enable(FOLDER, folder);
                    self.focus(if folder { FOLDER } else { CLOSE });
                }
                View::Made { made: m, details: open } => {
                    let (heading, what) = made_words(self.language, m);
                    let more = made_details(self.language, m);
                    let mut p = vec![Piece::Text(PLAIN, f.title, heading), Piece::Gap(4)];
                    if m.size.is_some() {
                        p.push(Piece::Line(PLAIN, f.text, &self.archive));
                    }
                    p.push(Piece::Text(SOFT, f.text, &what));
                    let mut row = vec![(CLOSE, self.t("Close", "إغلاق"))];
                    if m.size.is_some() {
                        row.insert(0, (FOLDER, self.t("Open folder", "فتح المجلد")));
                    }
                    if *open {
                        p.extend([Piece::Gap(14), Piece::Report(&more)]);
                    } else if !more.is_empty() {
                        row.push((DETAILS, self.t("Details", "التفاصيل")));
                    }
                    p.push(Piece::Row(&row));
                    self.build(&p);
                    self.focus(row[0].0);
                }
                View::Error(e) => {
                    let (title, what) = if self.target.is_some() { making_words(self.language, e) } else { words(self.language, e) };
                    let detail = e.detail.as_deref().map(plain).unwrap_or_default();
                    let mut p = vec![Piece::Text(PLAIN, f.title, title), Piece::Line(SOFT, f.text, &self.archive), Piece::Gap(8), Piece::Text(SOFT, f.text, what)];
                    if !detail.is_empty() {
                        p.extend([Piece::Gap(6), Piece::Text(PLAIN, f.small, &detail)]);
                    }
                    let row = [(CLOSE, self.t("Close", "إغلاق"))];
                    p.push(Piece::Row(&row));
                    self.build(&p);
                    self.focus(CLOSE);
                }
            }
            self.appear();
        }
    }

    /// The window comes up with the first thing to say, or once the work takes a moment: a small
    /// archive shows its outcome alone.
    unsafe fn appear(&self) {
        if self.shown.replace(true) {
            return;
        }
        unsafe {
            let (mut r, mut m) = (RECT::default(), MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() });
            let _ = GetWindowRect(self.window, &mut r);
            let _ = GetMonitorInfoW(MonitorFromWindow(self.window, MONITOR_DEFAULTTONEAREST), &mut m);
            let mid = |from: i32, to: i32, size: i32| from + (to - from - size) / 2;
            let (x, y) = (mid(m.rcWork.left, m.rcWork.right, r.right - r.left), mid(m.rcWork.top, m.rcWork.bottom, r.bottom - r.top));
            let _ = SetWindowPos(self.window, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
            let _ = ShowWindow(self.window, SW_SHOWNORMAL);
            let _ = SetForegroundWindow(self.window);
        }
    }

    unsafe fn close(&self) {
        unsafe {
            if self.shared.busy.load(Relaxed) {
                // it first removes its unfinished files
                self.closing.set(true);
                self.stop();
            } else {
                let _ = DestroyWindow(self.window);
            }
        }
    }

    unsafe fn stop(&self) {
        self.shared.cancel.store(true, Relaxed);
        if let Some(h) = self.item(STOP) {
            let _ = unsafe { SetWindowTextW(h, self.t(w!("Cancelling"), w!("جارٍ الإلغاء"))) };
            unsafe { self.enable(STOP, false) };
        }
    }

    unsafe fn command(&self, id: u16) {
        unsafe {
            let answer = |c| {
                for b in [SKIP, BOTH, REPLACE] {
                    self.enable(b, false);
                }
                let _ = self.answers.send(Answer::Existing(c));
            };
            match id {
                GO => {
                    let Some(edit) = self.item(EDIT) else { return };
                    let mut buf = vec![0u16; GetWindowTextLengthW(edit) as usize + 1];
                    let n = GetWindowTextW(edit, &mut buf) as usize;
                    if n == 0 {
                        if let Some(h) = self.item(BAD) {
                            let _ = SetWindowTextW(h, self.t(w!("Enter the password first."), w!("اكتب كلمة المرور أولًا.")));
                        }
                        self.focus(EDIT);
                    } else {
                        self.enable(GO, false);
                        let _ = self.answers.send(Answer::Password(String::from_utf16_lossy(&buf[..n])));
                    }
                }
                REVEAL => {
                    let on = !self.revealed.get();
                    self.revealed.set(on);
                    if let (Some(edit), Some(b)) = (self.item(EDIT), self.item(REVEAL)) {
                        SendMessageW(edit, EM_SETPASSWORDCHAR, Some(WPARAM(if on { 0 } else { 0x25cf })), None);
                        let _ = InvalidateRect(Some(edit), None, true);
                        let _ = SetWindowTextW(b, if on { self.t(w!("Hide password"), w!("إخفاء كلمة المرور")) } else { self.t(w!("Show password"), w!("إظهار كلمة المرور")) });
                        self.focus(EDIT);
                    }
                }
                SKIP => answer(OnConflict::Skip),
                BOTH => answer(OnConflict::Rename),
                REPLACE => answer(OnConflict::Replace),
                STOP => self.stop(),
                CLOSE => self.close(),
                DETAILS => {
                    let mut v = self.view.borrow().clone();
                    if let View::Done { details, .. } | View::Made { details, .. } = &mut v {
                        *details = true;
                        self.show(v);
                    }
                }
                FOLDER => {
                    let dest = match (&*self.view.borrow(), &self.target) {
                        (View::Done { dest, .. }, _) => dest.clone(),
                        (_, Some(t)) => t.parent().unwrap_or(t).to_path_buf(),
                        _ => return,
                    };
                    match show(&dest) {
                        Ok(()) => self.close(),
                        Err(e) => self.show(View::Error(Arc::new(e))),
                    }
                }
                _ => {}
            }
        }
    }

    /// Enter: the button in focus, else the main one.
    unsafe fn enter(&self) {
        unsafe {
            let id = GetDlgCtrlID(GetFocus()) as u16;
            let id = if (GO..=STOP).contains(&id) {
                id
            } else if self.item(GO).is_some() {
                GO
            } else {
                FOLDER
            };
            if let Some(h) = self.item(id).filter(|&h| IsWindowEnabled(h).as_bool()) {
                SendMessageW(h, BM_CLICK, None, None);
            }
        }
    }

    unsafe fn tick(&self) {
        let Some(s) = lock(&self.shared.step).take() else { return };
        unsafe {
            let _ = SetWindowTextW(self.window, &HSTRING::from(format!("{}% {}", s.percent as u32, self.archive)));
            if let Some(t) = &self.taskbar {
                let _ = t.SetProgressValue(self.window, (s.percent * 10.0) as u64, 1000);
            }
            *self.step.borrow_mut() = Some(s);
            let _ = InvalidateRect(Some(self.canvas.get()), None, false);
            // its corners show what is behind it
            if let Some(h) = self.item(STOP) {
                let _ = InvalidateRect(Some(h), None, false);
            }
        }
    }

    /// The canvas without its controls, `size` big.
    unsafe fn draw(&self, dc: HDC, size: &RECT) {
        unsafe {
            fill(dc, size, self.back());
            let field = self.field.get();
            if field.right > 0 {
                round(dc, &field, self.s(6), self.colors.page, self.colors.accent, self.s(2));
            }
            if matches!(*self.view.borrow(), View::Progress) {
                self.draw_progress(dc, size);
            }
        }
    }

    /// The maroon side grows with its torn edge, and the text changes color where it passes.
    unsafe fn draw_progress(&self, dc: HDC, size: &RECT) {
        let step = self.step.borrow();
        let percent = step.as_ref().map_or(0.0, |s| s.percent);
        let tooth = self.s(11);
        // from outside the right side to outside the left one
        let edge = size.right - ((size.right + tooth) as f64 * percent / 100.0) as i32;
        let mut points = vec![POINT { x: size.right + tooth, y: 0 }, POINT { x: edge + tooth, y: 0 }];
        let mut y = 0;
        while y < size.bottom {
            points.extend([POINT { x: edge, y: y + tooth }, POINT { x: edge + tooth, y: y + 2 * tooth }]);
            y += 2 * tooth;
        }
        points.push(POINT { x: size.right + tooth, y });
        for p in &mut points {
            p.x = self.t(size.right - p.x, p.x);
        }
        let f = self.fonts.get();
        let (left, right) = (self.s(112), size.right - self.s(PAD));
        let line = |top: i32, h: i32| self.place(RECT { left, top: self.s(top), right, bottom: self.s(top + h) }, size.right);
        let (now, count) = step.as_ref().map_or_else(Default::default, |s| {
            let file = s.name.rsplit(['/', '\\']).next().unwrap_or_default();
            (name(file), format!("{} {} {}", num(s.files), self.t("of", "من"), files(self.language, s.total_files, true)))
        });
        let what = match self.target {
            None => self.t("Extracting", "جارٍ الاستخراج"),
            Some(_) => self.t("Compressing", "جارٍ الضغط"),
        };
        let write = |number: u32, rest: u32| unsafe {
            let one = self.lead() | DT_END_ELLIPSIS;
            text(dc, what, &line(24, 24), f.bold, rest, one);
            text(dc, &ltr(&format!("{}%", percent as u32)), &line(48, 64), f.big, number, one);
            text(dc, &now, &line(118, 22), f.small, rest, one);
            text(dc, &count, &line(142, 22), f.small, rest, one);
        };
        unsafe {
            write(self.colors.accent, self.colors.ink);
            let corners: Vec<gp::PointF> = points.iter().map(|p| gp::PointF { X: p.x as f32, Y: p.y as f32 }).collect();
            smooth(dc, |g| {
                let mut brush = std::ptr::null_mut();
                gp::GdipCreateSolidFill(0xff00_0000 | MAROON, &mut brush);
                gp::GdipFillPolygon(g, brush.cast(), corners.as_ptr(), corners.len() as i32, gp::FillModeAlternate);
                gp::GdipDeleteBrush(brush.cast());
            });
            // a region is in the pixels of the bitmap, whatever the origin
            let mut origin = POINT::default();
            let _ = GetViewportOrgEx(dc, &mut origin);
            for p in &mut points {
                *p = POINT { x: p.x + origin.x, y: p.y + origin.y };
            }
            let region = CreatePolygonRgn(&points, ALTERNATE);
            SelectClipRgn(dc, Some(region));
            write(ON_MAROON, ON_MAROON);
            SelectClipRgn(dc, None);
            let _ = DeleteObject(region.into());
        }
    }

    unsafe fn draw_button(&self, d: &DRAWITEMSTRUCT) {
        unsafe {
            let id = d.CtlID as u16;
            let on = |s: ODS_FLAGS| d.itemState.0 & s.0 != 0;
            let (hot, focus) = (on(ODS_SELECTED) || self.hot.get() == d.hwndItem, on(ODS_FOCUS));
            let (r, c, f) = (d.rcItem, self.colors, self.fonts.get());
            let mut buf = [0u16; 512];
            let n = GetWindowTextW(d.hwndItem, &mut buf) as usize;
            let label = String::from_utf16_lossy(&buf[..n]);
            let maroon = self.maroon.get();
            let main = matches!(id, GO | FOLDER);
            let (mut inside, mut border, mut ink) = match (main, maroon) {
                (true, true) => (if hot { ON_MAROON_SOFT } else { ON_MAROON }, ON_MAROON, MAROON),
                (true, false) => (if hot { MAROON_DEEP } else { MAROON }, MAROON, ON_MAROON),
                (false, true) => (if hot { MAROON_DEEP } else { MAROON }, MAROON_LINE, ON_MAROON),
                (false, false) => (if hot { c.pick } else { c.page }, c.line, c.ink),
            };
            if !IsWindowEnabled(d.hwndItem).as_bool() {
                // halfway to what is behind it
                let half = |a: u32| ((a & 0xfe_fefe) >> 1) + ((self.back() & 0xfe_fefe) >> 1);
                (inside, border, ink) = (half(inside), half(border), half(ink));
            }
            buffered(d.hDC, &r, |dc| {
                // what is behind it
                let mut at = [POINT::default()];
                MapWindowPoints(Some(d.hwndItem), Some(self.canvas.get()), &mut at);
                let mut size = RECT::default();
                let _ = GetClientRect(self.canvas.get(), &mut size);
                let _ = SetViewportOrgEx(dc, -at[0].x, -at[0].y, None);
                self.draw(dc, &size);
                let _ = SetViewportOrgEx(dc, 0, 0, None);
                if link(id) {
                    let color = if maroon { ON_MAROON } else { c.accent };
                    text(dc, &label, &r, f.text, color, DT_CENTER | self.reading());
                    let (w, h) = self.measure(&label, f.text, r.right);
                    let (x, y) = ((r.right - w) / 2, (r.bottom + h) / 2);
                    fill(dc, &RECT { left: x, top: y, right: x + w, bottom: y + self.s(if focus || hot { 2 } else { 1 }) }, color);
                    return;
                }
                if focus && !main {
                    round(dc, &r, self.s(6), inside, if maroon { GOLD } else { c.accent }, self.s(2));
                } else {
                    round(dc, &r, self.s(6), inside, border, self.s(1));
                }
                if focus && main {
                    let g = self.s(3);
                    round(dc, &RECT { left: g, top: g, right: r.right - g, bottom: r.bottom - g }, self.s(4), inside, ink, self.s(1));
                }
                match label.split_once('\n') {
                    None => text(dc, &label, &r, if main { f.bold } else { f.text }, ink, DT_CENTER | self.reading()),
                    Some((first, second)) => {
                        let line = |top: i32| RECT { left: self.s(14), top: self.s(top), right: r.right - self.s(14), bottom: self.s(top + 21) };
                        text(dc, first, &line(8), f.bold, ink, self.lead());
                        text(dc, second, &line(29), f.small, c.soft, self.lead() | DT_END_ELLIPSIS);
                    }
                }
            });
        }
    }
}

/// The `Ui` of a window, once it has one.
unsafe fn ui_of<'a>(h: HWND) -> Option<&'a Ui> {
    // SAFETY: only `start` stores it, for a `Ui` that lives as long as the process
    unsafe { (GetWindowLongPtrW(h, GWLP_USERDATA) as *const Ui).as_ref() }
}

unsafe extern "system" fn hover(h: HWND, m: u32, wp: WPARAM, lp: LPARAM, _: usize, ui: usize) -> LRESULT {
    unsafe {
        // SAFETY: see `ui_of`
        let ui = &*(ui as *const Ui);
        let hot = match m {
            WM_MOUSEMOVE if ui.hot.get() != h => {
                let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
                let _ = TrackMouseEvent(&mut t);
                Some(h)
            }
            WM_MOUSELEAVE => Some(HWND::default()),
            _ => None,
        };
        if let Some(hot) = hot {
            ui.hot.set(hot);
            let _ = InvalidateRect(Some(h), None, false);
        }
        DefSubclassProc(h, m, wp, lp)
    }
}

unsafe extern "system" fn on_canvas(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let Some(ui) = ui_of(h) else { return DefWindowProcW(h, m, wp, lp) };
        match m {
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let mut p = PAINTSTRUCT::default();
                let dc = BeginPaint(h, &mut p);
                let mut r = RECT::default();
                let _ = GetClientRect(h, &mut r);
                buffered(dc, &r, |dc| ui.draw(dc, &r));
                let _ = EndPaint(h, &p);
                LRESULT(0)
            }
            WM_DRAWITEM => {
                ui.draw_button(&*(lp.0 as *const DRAWITEMSTRUCT));
                LRESULT(1)
            }
            WM_COMMAND if (wp.0 >> 16) as u32 == BN_CLICKED => {
                ui.command(wp.0 as u16);
                LRESULT(0)
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
                let dc = HDC(wp.0 as _);
                let (c, maroon) = (ui.colors, ui.maroon.get());
                let (ink, back) = match GetDlgCtrlID(HWND(lp.0 as _)) as u16 {
                    EDIT | REPORT => (c.ink, c.page),
                    BAD => (c.bad, c.page),
                    SOFT => (if maroon { ON_MAROON_SOFT } else { c.soft }, ui.back()),
                    _ => (if maroon { ON_MAROON } else { c.ink }, ui.back()),
                };
                SetTextColor(dc, rgb(ink));
                SetBkColor(dc, rgb(back));
                SetDCBrushColor(dc, rgb(back));
                LRESULT(GetStockObject(DC_BRUSH).0 as isize)
            }
            _ => DefWindowProcW(h, m, wp, lp),
        }
    }
}

unsafe extern "system" fn on_window(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if m == WM_DESTROY {
            PostQuitMessage(0);
            return LRESULT(0);
        }
        let Some(ui) = ui_of(h) else { return DefWindowProcW(h, m, wp, lp) };
        match m {
            WM_VIEW => {
                let v = lock(&ui.shared.view).take();
                if ui.closing.get() {
                    ui.close();
                } else if let Some(v) = v {
                    ui.show(v);
                }
            }
            WM_TIMER if wp.0 == TICK => ui.tick(),
            WM_TIMER => {
                let _ = KillTimer(Some(h), LATE);
                ui.appear();
            }
            WM_SIZE => {
                let _ = SetWindowPos(ui.canvas.get(), None, 0, 0, lp.0 as i32 & 0xffff, lp.0 as i32 >> 16 & 0xffff, SWP_NOZORDER | SWP_NOACTIVATE);
            }
            WM_SETFOCUS => {
                if let Ok(c) = GetWindow(ui.canvas.get(), GW_CHILD) {
                    let _ = SetFocus(GetNextDlgTabItem(ui.canvas.get(), Some(c), true).ok());
                }
            }
            WM_DPICHANGED => {
                let r = &*(lp.0 as *const RECT);
                let _ = SetWindowPos(h, None, r.left, r.top, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
                ui.dpi.set((wp.0 & 0xffff) as i32);
                ui.make_fonts();
                let v = ui.view.borrow().clone();
                ui.show(v);
            }
            WM_CLOSE => ui.close(),
            _ => return DefWindowProcW(h, m, wp, lp),
        }
        LRESULT(0)
    }
}

pub fn start(job: Job) {
    let (path, target) = match &job {
        Job::Extract(path, _) => (path.clone(), None),
        Job::Compress(inputs) => {
            let (dir, name) = create::suggest(inputs);
            let zip = dir.join(name + ".zip");
            (zip.clone(), Some(zip))
        }
    };
    let settings = data().map(|d| settings::load(&d)).unwrap_or_default();
    let dark = settings.theme.map_or_else(dark_mode, |t| t == Theme::Dark);
    // SAFETY: Win32 calls with live arguments, all on this thread, which owns the windows; `Ui`
    // is never freed, so the pointer the windows keep stays good.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let mut token = 0;
        gp::GdiplusStartup(&mut token, &gp::GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() }, std::ptr::null_mut());

        let instance = GetModuleHandleW(None).unwrap_or_default();
        // the icon tauri-build puts in the program
        let icon = |size: SYSTEM_METRICS_INDEX| {
            let n = GetSystemMetrics(size);
            LoadImageW(Some(instance.into()), PCWSTR(32512 as _), IMAGE_ICON, n, n, LR_SHARED).map(|h| HICON(h.0)).unwrap_or_default()
        };
        for (class, on) in [(w!("RaRix.Extract"), on_window as unsafe extern "system" fn(_, _, _, _) -> _), (w!("RaRix.Canvas"), on_canvas)] {
            RegisterClassExW(&WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(on),
                hInstance: instance.into(),
                hIcon: icon(SM_CXICON),
                hIconSm: icon(SM_CXSMICON),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: class,
                ..Default::default()
            });
        }
        let archive = name(&path.file_name().unwrap_or_default().to_string_lossy());
        let window = CreateWindowExW(ex_style(settings.language), w!("RaRix.Extract"), &HSTRING::from(archive.as_str()), STYLE, CW_USEDEFAULT, CW_USEDEFAULT, WIDTH, HEIGHT, None, None, Some(instance.into()), None)
            .expect("the window could not be created");
        for (what, color) in [(DWMWA_CAPTION_COLOR, MAROON_DEEP), (DWMWA_BORDER_COLOR, MAROON_DEEP), (DWMWA_TEXT_COLOR, ON_MAROON)] {
            let color = rgb(color);
            // Windows 11 only; older ones keep their own title bar
            let _ = DwmSetWindowAttribute(window, what, (&raw const color).cast(), 4);
        }
        let shared = Arc::new(Shared { window: window.0 as isize, view: Mutex::new(None), step: Mutex::new(None), cancel: AtomicBool::new(false), busy: AtomicBool::new(false) });
        let (answers, replies) = channel();
        let ui: &'static Ui = Box::leak(Box::new(Ui {
            window,
            canvas: Cell::default(),
            dpi: Cell::new(GetDpiForWindow(window) as i32),
            fonts: Cell::default(),
            colors: if dark { &DARK } else { &LIGHT },
            language: settings.language,
            view: RefCell::new(View::Opening),
            step: RefCell::new(None),
            archive,
            target,
            maroon: Cell::new(true),
            field: Cell::default(),
            hot: Cell::default(),
            shown: Cell::new(false),
            closing: Cell::new(false),
            revealed: Cell::new(false),
            taskbar: CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).ok(),
            shared: shared.clone(),
            answers,
        }));
        let canvas = CreateWindowExW(WS_EX_CONTROLPARENT, w!("RaRix.Canvas"), None, WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN, 0, 0, 0, 0, Some(window), None, Some(instance.into()), None)
            .expect("the window could not be created");
        ui.canvas.set(canvas);
        ui.make_fonts();
        for h in [window, canvas] {
            SetWindowLongPtrW(h, GWLP_USERDATA, std::ptr::from_ref(ui) as isize);
        }
        ui.resize(ui.s(HEIGHT));
        SetTimer(Some(window), LATE, 300, None);

        let work = move |s: &Shared| match &job {
            Job::Extract(path, place) => work(s, path, *place, &replies),
            Job::Compress(inputs) => compress(s, inputs, &path).map(Some),
        };
        std::thread::spawn(move || match work(&shared) {
            Ok(Some(v)) => shared.show(v),
            Ok(None) => {}
            Err(e) => shared.show(View::Error(Arc::new(e))),
        });

        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).0 > 0 {
            if m.message == WM_KEYDOWN && m.wParam.0 == VK_ESCAPE.0 as usize {
                ui.close();
            } else if m.message == WM_KEYDOWN && m.wParam.0 == VK_RETURN.0 as usize {
                ui.enter();
            } else if !IsDialogMessageW(canvas, &m).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_of_files() {
        for (n, s) in [
            (0, "لا ملفات"),
            (1, "ملف واحد"),
            (2, "ملفان"),
            (3, "3 ملفات"),
            (10, "10 ملفات"),
            (11, "11 ملفًا"),
            (99, "99 ملفًا"),
            (100, "100 ملف"),
            (103, "103 ملفات"),
            (1111, "1,111 ملفًا"),
        ] {
            assert_eq!(files(Language::Arabic, n, false), s);
        }
        assert_eq!(files(Language::Arabic, 2, true), "ملفين");
        assert_eq!([0, 1, 2, 1111].map(|n| files(Language::English, n, false)), ["No files", "1 file", "2 files", "1,111 files"]);
    }

    #[test]
    fn what_became_of_a_zip() {
        let made = |size: Option<u64>, before: u64, failed: &[&'static str], links: usize| {
            let mut m = Made { size, before, files: 5, added: if size.is_some() { 5 - failed.len() } else { 0 }, ..Made::default() };
            failed.iter().for_each(|c| m.failed.push(|| crate::Failed { name: "a.txt".into(), why: Failure::code(c) }));
            (0..links).for_each(|_| m.links.push(|| "b".into()));
            m
        };
        let say = |m: &Made| {
            let (title, what) = made_words(Language::English, m);
            format!("{title}|{what}|{}", made_details(Language::English, m)).replace(['\u{202a}', '\u{202c}', '\r'], "")
        };
        const MB: u64 = 1 << 20;
        assert_eq!(say(&made(Some(3 * MB), 4 * MB, &[], 0)), "ZIP created|3.0 MB, 25% smaller than the files|");
        assert_eq!(say(&made(Some(150), 0, &[], 0)), "ZIP created|1 KB|");
        assert_eq!(say(&made(Some(MB), MB, &[], 1)), "ZIP created|1.0 MB|Links skipped, since they only point elsewhere (1):\n  b");
        let left = "Could not be added (1):\n  a.txt: It is open in another program";
        assert_eq!(say(&made(Some(MB), 4 * MB, &["inUse"], 0)), format!("ZIP created without some files|1.0 MB|{left}"));
        assert_eq!(say(&made(None, 0, &["denied"], 0)), "No ZIP was created|a.txt: Windows does not allow reading it|");
        assert_eq!(say(&made(None, 0, &["denied", "inUse"], 0)).split('|').nth(1), Some("Nothing in the selection could be added."));
        assert_eq!(say(&made(None, 0, &[], 1)), "No ZIP was created|Links are not added, and nothing else was selected.|");
        assert_eq!(say(&Made { cancelled: true, ..Made::default() }), "Compression cancelled|The unfinished ZIP was deleted.|");
        // no word of extraction, whatever goes wrong
        for code in ["denied", "privateFolder", "diskFull", "exists", "inUse", "notFound", "unsupported", "damaged", "unsafePath", "other"] {
            let f = Failure::code(code);
            let (title, what) = making_words(Language::English, &f);
            assert!(!format!("{title} {what} {}", left_out(Language::English, &f)).to_lowercase().contains("extract"), "{code}");
        }
    }

    #[test]
    fn names_cannot_reorder_text() {
        assert_eq!(name("a\u{202e}gpj.exe"), "\u{202a}a\u{fffd}gpj.exe\u{202c}");
        assert_eq!(name("مشروع 2006.zip"), "\u{202b}مشروع 2006\u{200f}.zip\u{202c}");
    }

    #[test]
    fn same_data_folder_as_the_full_window() {
        assert!(include_str!("../tauri.conf.json").contains(&format!("\"identifier\": \"{IDENTIFIER}\"")));
    }
}
