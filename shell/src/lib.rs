// COM wants DllGetClassObject and DllCanUnloadNow exported PRIVATE; rustc cannot say so and the
// import library is never used, so the linker note about it is noise.
#![allow(linker_messages)]

//! `rarix_shell.dll`: "استخراج إلى مجلد باسمه", "استخراج هنا" and "ضغط إلى ZIP" in the Windows 11
//! File Explorer menu, the short one.
//!
//! Windows 11 lists only `IExplorerCommand` handlers of packaged apps there. The installer
//! registers a sparse package (`app/windows/shell/AppxManifest.xml`) whose manifest points a COM
//! class at this DLL: one "RaRix" entry on all files and folders, with the commands under it that
//! suit the selection. The commands start `rarix.exe`, which sits next to the DLL: with `--extract`
//! or `--extract-here` once for each archive, with `--compress` once for the whole selection.
//!
//! Where Windows refuses the package, the installer points a command of the classic menu at the
//! second class, "ضغط إلى ZIP" alone: a plain command line there would start once for each file.

#![cfg(windows)]

use std::ffi::OsString;
use std::io::Write;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use windows::Win32::Foundation::{
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_FAIL, E_NOTIMPL, E_POINTER, HMODULE, S_FALSE, S_OK,
};
use windows::Win32::System::Com::{CoTaskMemFree, IBindCtx, IClassFactory, IClassFactory_Impl};
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows::Win32::System::SystemServices::{SFGAO_FILESYSTEM, SFGAO_FLAGS, SFGAO_STREAM};
use windows::Win32::UI::Shell::{
    ECF_DEFAULT, ECF_HASSUBCOMMANDS, ECS_ENABLED, ECS_HIDDEN, IEnumExplorerCommand, IEnumExplorerCommand_Impl, IExplorerCommand, IExplorerCommand_Impl,
    IShellItem, IShellItemArray, SHStrDupW, SIATTRIBFLAGS_AND, SIGDN, SIGDN_FILESYSPATH, SIGDN_PARENTRELATIVEPARSING,
};
use windows::core::{BOOL, GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, PWSTR, Ref, Result, implement};

/// The "RaRix" entry. Also in the package manifest.
pub const CLSID_MENU: GUID = GUID::from_u128(0xfb8fcbe8_e99e_4e85_8f2e_f56c90983cbb);

/// "Compress to ZIP" alone, for the classic menu. Also in the installer (`app/windows/hooks.nsh`).
pub const CLSID_COMPRESS: GUID = GUID::from_u128(0xae778438_8cda_4082_b550_096b5fec93e1);

/// What the app opens, by extension. The same as in the installer.
pub const ARCHIVES: [&str; 13] = ["rar", "zip", "7z", "tar", "gz", "tgz", "bz2", "tbz", "tbz2", "xz", "txz", "zst", "tzst"];

/// Most archives one click extracts; each gets its own window.
const MAX_LAUNCHES: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Extract,
    Here,
    Compress,
}

const KINDS: [Kind; 3] = [Kind::Extract, Kind::Here, Kind::Compress];

impl Kind {
    pub fn title(self, arabic: bool) -> &'static str {
        match (self, arabic) {
            (Kind::Extract, false) => "Extract to its own folder",
            (Kind::Extract, true) => "استخراج إلى مجلد باسمه",
            (Kind::Here, false) => "Extract here",
            (Kind::Here, true) => "استخراج هنا",
            (Kind::Compress, false) => "Compress to ZIP",
            (Kind::Compress, true) => "ضغط إلى ZIP",
        }
    }
    pub fn flag(self) -> &'static str {
        match self {
            Kind::Extract => "--extract",
            Kind::Here => "--extract-here",
            Kind::Compress => "--compress",
        }
    }
}

/// Which of the selected files to start the app for: one per archive, so a split archive whose
/// volumes are all selected is extracted once, from its first volume.
pub fn archives(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let later_volume = |p: &Path| {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_lowercase();
        let part = name
            .strip_suffix(".rar")
            .and_then(|s| s.rsplit_once(".part"))
            .and_then(|(_, n)| n.parse::<u32>().ok());
        let numbered = name.rsplit_once('.').and_then(|(stem, n)| {
            (n.len() == 3 && (stem.ends_with(".7z") || stem.ends_with(".zip"))).then(|| n.parse::<u32>().ok()).flatten()
        });
        part.or(numbered).is_some_and(|n| n > 1)
    };
    let mut out: Vec<PathBuf> = paths.iter().filter(|p| !later_volume(p)).cloned().collect();
    // only later volumes picked: the app finds the first one itself
    if out.is_empty() {
        out = paths;
    }
    out.truncate(MAX_LAUNCHES);
    out
}

/// The language chosen in the app (`app/src/settings.rs`), which can change from one menu to the next.
fn arabic() -> bool {
    let file = std::env::var_os("LOCALAPPDATA").map(|d| Path::new(&d).join(r"qa.samt.rarix\settings.json"));
    file.and_then(|f| std::fs::read(f).ok()).is_some_and(|s| s.starts_with(br#"{"language":"ar""#))
}

fn dup(s: &str) -> Result<PWSTR> {
    // SAFETY: the HSTRING is NUL-terminated and alive for the call; Explorer frees the copy.
    unsafe { SHStrDupW(&HSTRING::from(s)) }
}

/// The app, next to this DLL.
fn exe() -> Option<PathBuf> {
    let mut module = HMODULE::default();
    // SAFETY: the address is a function of this DLL; UNCHANGED_REFCOUNT means no FreeLibrary is owed.
    unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(exe as *const () as *const u16),
            &mut module,
        )
    }
    .ok()?;
    let mut buf = [0u16; 2048];
    // SAFETY: `buf` is writable for its length.
    let n = unsafe { GetModuleFileNameW(Some(module), &mut buf) } as usize;
    if n == 0 || n >= buf.len() {
        return None;
    }
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..n])).parent()?.join("rarix.exe"))
}

/// One name of an item; as it is, valid Unicode or not.
fn name(item: &IShellItem, which: SIGDN) -> Option<OsString> {
    // SAFETY: the shell allocates the string with the COM allocator; it is copied and freed here.
    unsafe {
        let p = item.GetDisplayName(which).ok()?;
        let s = OsString::from_wide(p.as_wide());
        CoTaskMemFree(Some(p.0 as *const _));
        Some(s)
    }
}

fn items(all: &IShellItemArray) -> impl Iterator<Item = Option<IShellItem>> {
    // SAFETY: a live interface from Explorer.
    let count = unsafe { all.GetCount() }.unwrap_or(0);
    // SAFETY: the index is below the count Explorer just gave.
    (0..count).map(move |i| unsafe { all.GetItemAt(i) }.ok())
}

/// Whether all of the selection is really in the file system, and not a drive: an archive could
/// not go next to that.
fn on_disk(all: &IShellItemArray) -> bool {
    // SAFETY: plain attribute query on a live array.
    let attrs = unsafe { all.GetAttributes(SIATTRIBFLAGS_AND, SFGAO_FILESYSTEM) }.unwrap_or(SFGAO_FLAGS(0));
    let first = || name(&items(all).next()??, SIGDN_FILESYSPATH);
    (attrs & SFGAO_FILESYSTEM).0 != 0 && first().is_some_and(|p| Path::new(&p).parent().is_some())
}

fn is_archive(item: &IShellItem) -> bool {
    let named = |n: OsString| Path::new(&n).extension().is_some_and(|x| ARCHIVES.iter().any(|a| x.eq_ignore_ascii_case(a)));
    // a folder can have such a name; Windows takes a ZIP for a folder too, but one with content of its own
    // SAFETY: plain attribute query on a live item.
    name(item, SIGDN_PARENTRELATIVEPARSING).is_some_and(named) && unsafe { item.GetAttributes(SFGAO_STREAM) }.is_ok_and(|a| (a & SFGAO_STREAM).0 != 0)
}

/// Whether a command suits the selection. Asked before the menu shows, so it stops at the first
/// item that settles it.
fn suits(kind: Kind, all: &IShellItemArray) -> bool {
    on_disk(all) && (kind == Kind::Compress || items(all).all(|i| i.is_some_and(|i| is_archive(&i))))
}

/// The paths of all of the selection, or none.
fn selection(all: Option<&IShellItemArray>) -> Option<Vec<PathBuf>> {
    let paths = items(all?).map(|i| name(&i?, SIGDN_FILESYSPATH).map(PathBuf::from)).collect::<Option<Vec<_>>>()?;
    (!paths.is_empty()).then_some(paths)
}

/// What goes to the app when the paths don't fit on a command line, which ends at 32,767
/// characters: UTF-16, a NUL after each path and one more at the end, which tells it is whole.
pub fn list(paths: &[PathBuf]) -> Vec<u8> {
    let units = paths.iter().flat_map(|p| p.as_os_str().encode_wide().chain([0])).chain([0]);
    units.flat_map(u16::to_le_bytes).collect()
}

/// One app for the whole selection.
pub fn compress(exe: &Path, paths: &[PathBuf]) -> std::io::Result<()> {
    // with quotes and a space around each
    let length = exe.as_os_str().len() + paths.iter().map(|p| p.as_os_str().encode_wide().count() + 3).sum::<usize>();
    if length < 30_000 {
        return Command::new(exe).arg(Kind::Compress.flag()).args(paths).spawn().map(drop);
    }
    let mut app = Command::new(exe).arg("--compress-list").stdin(Stdio::piped()).spawn()?;
    // read as soon as it starts. Not on a thread: the process this is in may end after `Invoke`
    app.stdin.take().map_or(Ok(()), |mut to| to.write_all(&list(paths)))
}

fn icon() -> Result<PWSTR> {
    let exe = exe().ok_or(windows::core::Error::from(E_FAIL))?;
    dup(&format!("\"{}\",0", exe.display()))
}

fn state(kind: Kind, items: Ref<IShellItemArray>) -> Result<u32> {
    Ok(if items.as_ref().is_some_and(|i| suits(kind, i)) { ECS_ENABLED.0 } else { ECS_HIDDEN.0 } as u32)
}

/// The one entry in the menu, with the commands under it. Given several, Windows puts them under
/// an entry of its own, which has no icon.
#[implement(IExplorerCommand)]
struct Menu;

impl IExplorerCommand_Impl for Menu_Impl {
    fn GetTitle(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        dup("RaRix")
    }

    fn GetIcon(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        icon()
    }

    fn GetToolTip(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        Err(E_NOTIMPL.into())
    }

    fn GetCanonicalName(&self) -> Result<GUID> {
        Ok(CLSID_MENU)
    }

    fn GetState(&self, items: Ref<IShellItemArray>, _slow: BOOL) -> Result<u32> {
        // there whenever anything in it is, and compressing suits all that extracting does
        state(Kind::Compress, items)
    }

    fn Invoke(&self, _: Ref<IShellItemArray>, _: Ref<IBindCtx>) -> Result<()> {
        Ok(())
    }

    fn GetFlags(&self) -> Result<u32> {
        Ok(ECF_HASSUBCOMMANDS.0 as u32)
    }

    fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> {
        Ok(Verbs(AtomicUsize::new(0)).into())
    }
}

#[implement(IEnumExplorerCommand)]
struct Verbs(AtomicUsize);

impl IEnumExplorerCommand_Impl for Verbs_Impl {
    fn Next(&self, count: u32, out: *mut Option<IExplorerCommand>, fetched: *mut u32) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        let mut n = 0;
        while n < count {
            let Some(kind) = KINDS.get(self.0.load(Relaxed)) else { break };
            self.0.fetch_add(1, Relaxed);
            // SAFETY: Explorer passes an array of `count` slots, and `n` is below that.
            unsafe { out.add(n as usize).write(Some(Verb(*kind).into())) };
            n += 1;
        }
        if !fetched.is_null() {
            // SAFETY: checked non-null.
            unsafe { fetched.write(n) };
        }
        if n == count { S_OK } else { S_FALSE }
    }

    fn Skip(&self, count: u32) -> Result<()> {
        self.0.fetch_add(count.min(KINDS.len() as u32) as usize, Relaxed);
        Ok(())
    }

    fn Reset(&self) -> Result<()> {
        self.0.store(0, Relaxed);
        Ok(())
    }

    fn Clone(&self) -> Result<IEnumExplorerCommand> {
        Ok(Verbs(AtomicUsize::new(self.0.load(Relaxed))).into())
    }
}

#[implement(IExplorerCommand)]
struct Verb(Kind);

impl IExplorerCommand_Impl for Verb_Impl {
    fn GetTitle(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        dup(self.0.title(arabic()))
    }

    fn GetIcon(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        icon()
    }

    fn GetToolTip(&self, _: Ref<IShellItemArray>) -> Result<PWSTR> {
        Err(E_NOTIMPL.into())
    }

    fn GetCanonicalName(&self) -> Result<GUID> {
        Err(E_NOTIMPL.into())
    }

    fn GetState(&self, items: Ref<IShellItemArray>, _slow: BOOL) -> Result<u32> {
        state(self.0, items)
    }

    fn Invoke(&self, items: Ref<IShellItemArray>, _: Ref<IBindCtx>) -> Result<()> {
        let paths = selection(items.as_ref()).ok_or(windows::core::Error::from(E_FAIL))?;
        let exe = exe().ok_or(windows::core::Error::from(E_FAIL))?;
        // a failure to start leaves nothing to undo; Explorer has no place to show it
        if self.0 == Kind::Compress {
            let _ = compress(&exe, &paths);
            return Ok(());
        }
        for path in archives(paths) {
            let _ = Command::new(&exe).arg(self.0.flag()).arg(path).spawn();
        }
        Ok(())
    }

    fn GetFlags(&self) -> Result<u32> {
        Ok(ECF_DEFAULT.0 as u32)
    }

    fn EnumSubCommands(&self) -> Result<IEnumExplorerCommand> {
        Err(E_NOTIMPL.into())
    }
}

/// Makes the one command, or else the entry with all of them.
#[implement(IClassFactory)]
struct Factory(Option<Kind>);

impl IClassFactory_Impl for Factory_Impl {
    fn CreateInstance(&self, outer: Ref<IUnknown>, riid: *const GUID, ppv: *mut *mut core::ffi::c_void) -> Result<()> {
        if ppv.is_null() || riid.is_null() {
            return Err(E_POINTER.into());
        }
        // SAFETY: checked non-null; COM wants it cleared on failure.
        unsafe { ppv.write(std::ptr::null_mut()) };
        if outer.is_some() {
            return Err(CLASS_E_NOAGGREGATION.into());
        }
        let cmd: IExplorerCommand = self.0.map_or_else(|| Menu.into(), |k| Verb(k).into());
        // SAFETY: `riid` and `ppv` are valid per the checks above.
        unsafe { cmd.query(riid, ppv) }.ok()
    }

    fn LockServer(&self, _: BOOL) -> Result<()> {
        Ok(())
    }
}

/// COM entry point.
///
/// # Safety
/// Called by COM with valid pointers.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllGetClassObject(rclsid: *const GUID, riid: *const GUID, ppv: *mut *mut core::ffi::c_void) -> HRESULT {
    if rclsid.is_null() || riid.is_null() || ppv.is_null() {
        return E_POINTER;
    }
    // SAFETY: checked non-null; COM wants `*ppv` cleared on failure.
    unsafe { ppv.write(std::ptr::null_mut()) };
    // SAFETY: a non-null pointer from COM to a GUID.
    let factory: IClassFactory = match unsafe { *rclsid } {
        CLSID_MENU => Factory(None),
        CLSID_COMPRESS => Factory(Some(Kind::Compress)),
        _ => return CLASS_E_CLASSNOTAVAILABLE,
    }
    .into();
    // SAFETY: valid per the checks above.
    unsafe { factory.query(riid, ppv) }
}

/// The objects keep no global state, but staying loaded is cheap and saves a reload per menu.
///
/// # Safety
/// No pointers involved.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows::Win32::UI::Shell::{Common::ITEMIDLIST, ILCreateFromPathW, ILFree, SHCreateShellItemArrayFromIDLists};

    #[test]
    fn one_launch_per_archive() {
        let v = |a: &[&str]| a.iter().map(PathBuf::from).collect::<Vec<_>>();
        assert_eq!(archives(v(&[r"C:\a.part1.rar", r"C:\a.part2.rar", r"C:\a.part3.rar"])), v(&[r"C:\a.part1.rar"]));
        assert_eq!(archives(v(&[r"C:\b.7z.001", r"C:\b.7z.002", r"C:\c.zip"])), v(&[r"C:\b.7z.001", r"C:\c.zip"]));
        assert_eq!(archives(v(&[r"C:\a.part2.rar"])), v(&[r"C:\a.part2.rar"]));
        assert_eq!(archives(v(&[r"C:\2024.rar", r"C:\x.001.zip"])), v(&[r"C:\2024.rar", r"C:\x.001.zip"]));
        let many: Vec<PathBuf> = (0..40).map(|i| format!(r"C:\{i}.zip").into()).collect();
        assert_eq!(archives(many).len(), MAX_LAUNCHES);
    }

    /// The app reads it (`app/src/main.rs`).
    #[test]
    fn long_selections_go_as_a_list() {
        assert_eq!(list(&["a".into(), "ب".into()]), b"a\0\0\0\x28\x06\0\0\0\0");
    }

    /// A folder of its own for a test.
    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rarix shell {name} {}", std::process::id()));
        std::fs::create_dir_all(&d).expect("temp folder");
        // the name in full, as Explorer gives it: the temp folder can be a short one (`RUNNER~1`)
        let full = std::fs::canonicalize(&d).expect("temp folder");
        full.to_str().and_then(|p| p.strip_prefix(r"\\?\")).map_or(d, PathBuf::from)
    }

    fn select(paths: &[PathBuf]) -> IShellItemArray {
        // SAFETY: test thread in an STA, like Explorer's; the array keeps its own copies of the lists.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let ids: Vec<*const ITEMIDLIST> = paths.iter().map(|p| ILCreateFromPathW(&HSTRING::from(p.as_os_str())).cast_const()).collect();
            let all = SHCreateShellItemArrayFromIDLists(&ids).expect("array");
            ids.iter().for_each(|&i| ILFree(Some(i)));
            all
        }
    }

    fn command(class: &GUID) -> IExplorerCommand {
        let mut ppv = std::ptr::null_mut();
        // SAFETY: the way COM calls it; the factory is owned here.
        unsafe {
            DllGetClassObject(class, &IClassFactory::IID, &mut ppv).ok().expect("factory");
            IClassFactory::from_raw(ppv).CreateInstance(None).expect("command")
        }
    }

    fn text(p: PWSTR) -> String {
        // SAFETY: a CoTaskMem string from the command, copied then freed.
        unsafe {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as *const _));
            s
        }
    }

    /// The titles shown for a selection.
    fn shown(menu: &IExplorerCommand, all: &IShellItemArray) -> Vec<String> {
        // SAFETY: live interfaces on the thread they were made on.
        unsafe {
            if menu.GetState(all, false).expect("state") == ECS_HIDDEN.0 as u32 {
                return Vec::new();
            }
            let (verbs, mut out) = (menu.EnumSubCommands().expect("commands"), Vec::new());
            loop {
                let mut one = [None];
                if verbs.Next(&mut one, None) != S_OK {
                    return out;
                }
                let verb = one[0].take().expect("command");
                if verb.GetState(all, false).expect("state") == ECS_ENABLED.0 as u32 {
                    out.push(text(verb.GetTitle(all).expect("title")));
                }
            }
        }
    }

    /// Through the exported entry point, the way COM reaches it for Explorer.
    #[test]
    fn commands_answer_explorer() {
        let d = folder("menu");
        let file = |n: &str| {
            std::fs::write(d.join(n), b"x").expect("temp file");
            d.join(n)
        };
        let [rar, zip, seven, plain] = ["ملف.rar", "b.ZIP", "c.7z", "d.txt"].map(file);
        let [sub, zip_folder] = ["sub", "folder.zip"].map(|n| {
            std::fs::create_dir_all(d.join(n)).expect("folder");
            d.join(n)
        });
        let menu = command(&CLSID_MENU);
        let all = KINDS.map(|k| k.title(arabic()).to_string());
        let only = &all[2..];
        assert_eq!(shown(&menu, &select(std::slice::from_ref(&rar))), all);
        assert_eq!(shown(&menu, &select(&[rar.clone(), zip.clone(), seven])), all);
        assert_eq!(shown(&menu, &select(&[rar.clone(), plain.clone()])), only);
        assert_eq!(shown(&menu, &select(&[zip.clone(), sub.clone()])), only);
        assert_eq!(shown(&menu, &select(&[zip, zip_folder.clone()])), only);
        assert_eq!(shown(&menu, &select(&[zip_folder])), only);
        assert_eq!(shown(&menu, &select(&[plain.clone(), sub.clone()])), only);
        // a drive, and This PC, which has no path
        assert!(shown(&menu, &select(&["C:\\".into()])).is_empty());
        assert!(shown(&menu, &select(&["::{20D04FE0-3AEA-1069-A2D8-08002B30309D}".into()])).is_empty());
        let chosen = select(&[plain.clone(), sub.clone()]);
        assert_eq!(selection(Some(&chosen)), Some(vec![plain, sub]));
        // SAFETY: as in `shown`.
        unsafe {
            assert_eq!(text(menu.GetTitle(&chosen).expect("title")), "RaRix");
            assert!(text(menu.GetIcon(&chosen).expect("icon")).ends_with("rarix.exe\",0"));
            assert_eq!(menu.GetState(None, true).expect("state"), ECS_HIDDEN.0 as u32);
            assert_eq!(menu.GetFlags().expect("flags"), ECF_HASSUBCOMMANDS.0 as u32);
            // the one of the classic menu
            let one = command(&CLSID_COMPRESS);
            assert_eq!([text(one.GetTitle(&chosen).expect("title"))], only);
            assert_eq!(one.GetState(&chosen, true).expect("state"), ECS_ENABLED.0 as u32);
            assert_eq!(one.GetFlags().expect("flags"), ECF_DEFAULT.0 as u32);
            let mut ppv = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&GUID::zeroed(), &IClassFactory::IID, &mut ppv), CLASS_E_CLASSNOTAVAILABLE);
        }
        let _ = std::fs::remove_dir_all(d);
    }

    /// The menu waits for the answers.
    #[test]
    fn quick_on_huge_selections() {
        let d = folder("many");
        let paths: Vec<PathBuf> = (0..1000).map(|i| d.join(format!("{i}.zip"))).collect();
        paths.iter().for_each(|p| std::fs::write(p, b"").expect("temp file"));
        let (menu, all) = (command(&CLSID_MENU), select(&paths));
        let began = std::time::Instant::now();
        assert_eq!(shown(&menu, &all).len(), 3);
        let took = began.elapsed();
        println!("{took:?}");
        let _ = std::fs::remove_dir_all(d);
        assert!(took.as_millis() < 1000, "{took:?}");
    }

    #[test]
    fn same_types_everywhere() {
        let (installer, app, settings) = (include_str!("../../app/windows/hooks.nsh"), include_str!("../../app/src/main.rs"), include_str!("../../app/src/settings.rs"));
        let list = ARCHIVES.map(|x| format!("\"{x}\"")).join(", ");
        assert!(app.contains(&list) && settings.contains(&list));
        let each = installer.lines().filter_map(|l| l.trim().strip_prefix("!insertmacro ${MACRO} ")).collect::<Vec<_>>();
        assert_eq!(each.join(", "), list);
    }

    #[test]
    fn manifest_matches() {
        let m = include_str!("../../app/windows/shell/AppxManifest.xml");
        // the class itself, and once for each type; `*` has the archives in it, so that a type of
        // their own would show the entry twice
        assert_eq!(m.to_uppercase().matches(&format!("{CLSID_MENU:?}")).count(), 1 + m.matches("<desktop5:ItemType").count());
        let types: Vec<&str> = m.split("<desktop5:ItemType Type=\"").skip(1).filter_map(|s| s.split('"').next()).collect();
        assert_eq!(types, ["*", "Directory"]);
        // a new version makes Windows register the package afresh
        assert!(m.contains(concat!("Version=\"", env!("CARGO_PKG_VERSION"), ".0\"")));
        assert!(include_str!("../../app/windows/hooks.nsh").contains(&format!("\"{{{CLSID_COMPRESS:?}}}\"")));
    }

    /// The Store's package is another one, of the whole app.
    #[test]
    fn store_manifest_matches() {
        let m = include_str!("../../app/windows/store/AppxManifest.xml");
        let menu = |m: &str| m.split_once("<desktop4:Extension").and_then(|(_, s)| s.split_once("</Extensions>")).map(|(s, _)| s.split_whitespace().collect::<String>());
        assert_eq!(menu(m), menu(include_str!("../../app/windows/shell/AppxManifest.xml")));
        let types: Vec<&str> = m.split("<uap:FileType>.").skip(1).filter_map(|s| s.split('<').next()).collect();
        assert_eq!(types, ARCHIVES);
        let (major, rest) = env!("CARGO_PKG_VERSION").split_once('.').expect("version");
        assert!(m.contains(&format!("Version=\"{}.{rest}.0\"", major.parse::<u32>().expect("number") + 1)));
    }
}
