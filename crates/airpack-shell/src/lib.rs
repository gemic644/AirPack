//! Classic Windows Explorer context-menu commands for AirPack.
//!
//! The DLL implements `IExplorerCommand` once per command. `airpack integrate` registers the
//! classes under the current user's `Software\Classes` as `ExplorerCommandHandler` verbs on
//! archive file types and directories. These appear under Windows 11's "Show more options"
//! menu, need no package identity, MSIX or certificate, and can compute labels from the
//! selected file (for example `解压到 "archive\"`).
//!
//! Nothing here runs on other platforms.

use std::path::Path;

/// The archive suffixes that get AirPack context-menu commands.
pub const ARCHIVE_EXTENSIONS: &[&str] = &[
    "7z", "zip", "ipa", "ipsw", "rar", "tar", "gz", "tgz", "bz2", "tbz2", "tbz", "xz", "txz",
    "zst", "tzst", "cpio", "rpm", "iso", "cab",
];

/// One context-menu command implemented by the DLL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandKind {
    /// Open the archive in the AirPack desktop application.
    Open,
    /// Pick a destination folder and extract the archive there.
    ExtractTo,
    /// Extract the archive beside itself.
    ExtractHere,
    /// Extract into a folder named after the archive.
    ExtractToNamed,
    /// Test every entry of the archive.
    Test,
    /// Add the selected folder to a `.7z` archive.
    Add7z,
    /// Add the selected folder to a `.zip` archive.
    AddZip,
}

/// Whether a command applies to archive files or directories.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Registered on the archive extensions in [`ARCHIVE_EXTENSIONS`].
    Archive,
    /// Registered on `Directory` (folders).
    Directory,
}

/// Static description of one command. `guid` is both the COM class id and the identity
/// returned by `IExplorerCommand::GetCanonicalName`.
#[derive(Clone, Copy, Debug)]
pub struct CommandSpec {
    /// Which action the command runs.
    pub kind: CommandKind,
    /// Registry key name under `shell`.
    pub verb: &'static str,
    /// COM class id as a `u128` in `GUID::from_u128` order.
    pub guid: u128,
    /// Menu title used as a fallback and in the registry; the DLL may compute a dynamic title.
    pub title: &'static str,
    /// Which shell items the command is registered on.
    pub scope: Scope,
}

/// Every command the shell DLL implements.
pub const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        kind: CommandKind::Open,
        verb: "AirPack.10.Open",
        guid: 0xd98085ce_41d0_4321_a8a4_448b759dc2a6,
        title: "用 AirPack 打开",
        scope: Scope::Archive,
    },
    CommandSpec {
        kind: CommandKind::ExtractTo,
        verb: "AirPack.20.ExtractTo",
        guid: 0xa2ff4b70_63ba_4cf7_81f6_ffe54892c88e,
        title: "解压到...",
        scope: Scope::Archive,
    },
    CommandSpec {
        kind: CommandKind::ExtractHere,
        verb: "AirPack.30.ExtractHere",
        guid: 0x6150667a_9b39_4784_b74b_c70041a49430,
        title: "解压到当前文件夹",
        scope: Scope::Archive,
    },
    CommandSpec {
        kind: CommandKind::ExtractToNamed,
        verb: "AirPack.40.ExtractNamed",
        guid: 0x966aed94_6685_4b3c_a571_bb4af4eca184,
        title: "解压到同名文件夹",
        scope: Scope::Archive,
    },
    CommandSpec {
        kind: CommandKind::Test,
        verb: "AirPack.50.Test",
        guid: 0xeb04be15_1ecc_405f_a289_8b88619846d5,
        title: "测试归档",
        scope: Scope::Archive,
    },
    CommandSpec {
        kind: CommandKind::Add7z,
        verb: "AirPack.10.Add7z",
        guid: 0x8438c444_7dc1_46d7_a698_e2aad9a536fe,
        title: "添加到 7z 归档",
        scope: Scope::Directory,
    },
    CommandSpec {
        kind: CommandKind::AddZip,
        verb: "AirPack.20.AddZip",
        guid: 0x5e96449d_981d_4246_ae56_395eecc4135e,
        title: "添加到 zip 归档",
        scope: Scope::Directory,
    },
];

/// Looks up the static spec for `kind`.
pub fn spec(kind: CommandKind) -> &'static CommandSpec {
    COMMANDS
        .iter()
        .find(|spec| spec.kind == kind)
        .expect("every CommandKind has a spec")
}

/// Formats a class id as the braced string Windows registry expects.
pub fn clsid_text(guid: u128) -> String {
    format!(
        "{{{:08x}-{:04x}-{:04x}-{:04x}-{:012x}}}",
        (guid >> 96) as u32,
        (guid >> 80) as u16,
        (guid >> 64) as u16,
        (guid >> 48) as u16,
        guid & 0xffff_ffff_ffff
    )
}

/// Whether `path` has one of the archive suffixes.
pub fn is_archive(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ARCHIVE_EXTENSIONS
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
}

/// The folder name used by "extract to <name>": the file name without its archive suffix.
///
/// Compound suffixes such as `.tar.gz` and `.cpio.gz` and split-volume `.001` tails are
/// stripped, so `photos.tar.gz` becomes `photos`, `initrd.cpio.gz` becomes `initrd` and
/// `backup.7z.001` becomes `backup`.
pub fn archive_stem(path: &Path) -> String {
    let mut name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "archive".into());
    if name.len() > 4 && name[name.len() - 4..].eq_ignore_ascii_case(".001") {
        name.truncate(name.len() - 4);
    }
    let mut stem = Path::new(&name)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.clone());
    if Path::new(&stem)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("tar") || ext.eq_ignore_ascii_case("cpio"))
        && let Some(inner) = Path::new(&stem).file_stem()
    {
        stem = inner.to_string_lossy().into_owned();
    }
    if stem.is_empty() {
        "archive".into()
    } else {
        stem
    }
}

#[cfg(windows)]
pub mod win {
    //! The in-process COM server loaded by Explorer.

    use std::ffi::c_void;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::ptr::null_mut;

    use windows::Win32::Foundation::{E_INVALIDARG, E_NOTIMPL, E_POINTER, HMODULE};
    use windows::Win32::System::Com::{
        CoTaskMemAlloc, CoTaskMemFree, IClassFactory, IClassFactory_Impl,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleExW};
    use windows::Win32::System::Threading::CREATE_NO_WINDOW;
    use windows::Win32::UI::Shell::{
        ECF_DEFAULT, ECS_ENABLED, ECS_HIDDEN, IExplorerCommand, IShellItemArray, SIGDN_FILESYSPATH,
    };
    use windows::core::{BOOL, GUID, HRESULT, IUnknown, Interface, PCWSTR, PWSTR, Ref, implement};

    use super::{COMMANDS, CommandKind, archive_stem, is_archive, spec};

    fn dup(text: &str) -> windows::core::Result<PWSTR> {
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = wide.len() * 2;
        let memory = unsafe { CoTaskMemAlloc(bytes) } as *mut u16;
        if memory.is_null() {
            return Err(windows::core::Error::from(
                windows::Win32::Foundation::E_OUTOFMEMORY,
            ));
        }
        unsafe { std::ptr::copy_nonoverlapping(wide.as_ptr(), memory, wide.len()) };
        Ok(PWSTR::from_raw(memory))
    }

    /// The folder the DLL lives in, where the AirPack executables are installed.
    fn install_dir() -> PathBuf {
        unsafe {
            let mut module = HMODULE(null_mut());
            let address = DllGetClassObject as *const () as *const u16;
            if GetModuleHandleExW(
                0x0000_0004, // GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                PCWSTR::from_raw(address),
                &mut module,
            )
            .is_err()
            {
                return PathBuf::from(".");
            }
            let mut buffer = [0u16; 1024];
            let length = GetModuleFileNameW(Some(module), &mut buffer) as usize;
            let path = String::from_utf16_lossy(&buffer[..length.min(buffer.len())]);
            PathBuf::from(path)
                .parent()
                .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
        }
    }

    fn paths_of(array: Ref<IShellItemArray>) -> Vec<PathBuf> {
        let Ok(array) = array.ok() else {
            return Vec::new();
        };
        let count = unsafe { array.GetCount() }.unwrap_or(0);
        let mut out = Vec::new();
        for index in 0..count {
            let Ok(item) = (unsafe { array.GetItemAt(index) }) else {
                continue;
            };
            let Ok(name) = (unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }) else {
                continue;
            };
            let text = String::from_utf16_lossy(unsafe { name.as_wide() });
            unsafe { CoTaskMemFree(Some(name.0 as *const c_void)) };
            if !text.is_empty() {
                out.push(PathBuf::from(text));
            }
        }
        out
    }

    fn archives_of(array: Ref<IShellItemArray>) -> Vec<PathBuf> {
        paths_of(array)
            .into_iter()
            .filter(|path| is_archive(path))
            .collect()
    }

    fn enabled(kind: CommandKind, array: Ref<IShellItemArray>) -> bool {
        let paths = paths_of(array);
        let archives = paths.iter().filter(|path| is_archive(path)).count();
        match kind {
            CommandKind::Open | CommandKind::ExtractHere | CommandKind::Test => archives > 0,
            CommandKind::ExtractTo | CommandKind::ExtractToNamed => {
                archives == 1 && paths.len() == 1
            }
            CommandKind::Add7z | CommandKind::AddZip => {
                matches!(paths.as_slice(), [dir] if dir.is_dir())
            }
        }
    }

    fn spawn_cli(cli: &Path, args: &[&std::ffi::OsStr]) {
        let mut command = std::process::Command::new(cli);
        command.args(args).creation_flags(CREATE_NO_WINDOW.0);
        let _ = command.spawn();
    }

    fn run(kind: CommandKind, array: Ref<IShellItemArray>) {
        let cli = install_dir().join("airpack.exe");
        let gui = install_dir().join("airpack-app.exe");
        let paths = paths_of(array);
        let archives: Vec<PathBuf> = paths
            .iter()
            .filter(|path| is_archive(path))
            .cloned()
            .collect();
        match kind {
            CommandKind::Open => {
                for path in &archives {
                    let _ = std::process::Command::new(&gui).arg(path).spawn();
                }
            }
            CommandKind::ExtractTo => {
                if let [path] = archives.as_slice() {
                    spawn_cli(
                        &cli,
                        &[
                            std::ffi::OsStr::new("x"),
                            path.as_os_str(),
                            std::ffi::OsStr::new("-ask"),
                        ],
                    );
                }
            }
            CommandKind::ExtractHere => {
                for path in &archives {
                    spawn_cli(&cli, &[std::ffi::OsStr::new("x"), path.as_os_str()]);
                }
            }
            CommandKind::ExtractToNamed => {
                if let [path] = archives.as_slice() {
                    spawn_cli(
                        &cli,
                        &[
                            std::ffi::OsStr::new("x"),
                            path.as_os_str(),
                            std::ffi::OsStr::new("-sub"),
                        ],
                    );
                }
            }
            CommandKind::Test => {
                for path in &archives {
                    spawn_cli(&cli, &[std::ffi::OsStr::new("t"), path.as_os_str()]);
                }
            }
            CommandKind::Add7z | CommandKind::AddZip => {
                let suffix = if kind == CommandKind::Add7z {
                    ".7z"
                } else {
                    ".zip"
                };
                if let [dir] = paths.as_slice()
                    && dir.is_dir()
                {
                    let mut archive = dir.as_os_str().to_owned();
                    archive.push(suffix);
                    let archive = PathBuf::from(archive);
                    spawn_cli(
                        &cli,
                        &[
                            std::ffi::OsStr::new("a"),
                            archive.as_os_str(),
                            dir.as_os_str(),
                        ],
                    );
                }
            }
        }
    }

    #[implement(IExplorerCommand)]
    struct Command {
        kind: CommandKind,
    }

    impl Command {
        fn title(&self, items: Ref<IShellItemArray>) -> windows::core::Result<PWSTR> {
            if self.kind == CommandKind::ExtractToNamed {
                let archives = archives_of(items);
                if let [path] = archives.as_slice() {
                    return dup(&format!("解压到 \"{}\\\"", archive_stem(path)));
                }
            }
            dup(spec(self.kind).title)
        }
    }

    #[allow(non_snake_case)]
    impl windows::Win32::UI::Shell::IExplorerCommand_Impl for Command_Impl {
        fn GetTitle(&self, items: Ref<IShellItemArray>) -> windows::core::Result<PWSTR> {
            self.title(items)
        }
        fn GetIcon(&self, _items: Ref<IShellItemArray>) -> windows::core::Result<PWSTR> {
            dup(&install_dir().join("airpack-app.exe").display().to_string())
        }
        fn GetToolTip(&self, _items: Ref<IShellItemArray>) -> windows::core::Result<PWSTR> {
            Err(E_NOTIMPL.into())
        }
        fn GetCanonicalName(&self) -> windows::core::Result<GUID> {
            Ok(GUID::from_u128(spec(self.kind).guid))
        }
        fn GetState(&self, items: Ref<IShellItemArray>, _slow: BOOL) -> windows::core::Result<u32> {
            Ok(if enabled(self.kind, items) {
                ECS_ENABLED.0 as u32
            } else {
                ECS_HIDDEN.0 as u32
            })
        }
        fn Invoke(
            &self,
            items: Ref<IShellItemArray>,
            _ctx: Ref<windows::Win32::System::Com::IBindCtx>,
        ) -> windows::core::Result<()> {
            run(self.kind, items);
            Ok(())
        }
        fn GetFlags(&self) -> windows::core::Result<u32> {
            Ok(ECF_DEFAULT.0 as u32)
        }
        fn EnumSubCommands(
            &self,
        ) -> windows::core::Result<windows::Win32::UI::Shell::IEnumExplorerCommand> {
            Err(E_NOTIMPL.into())
        }
    }

    #[implement(IClassFactory)]
    struct Factory {
        kind: CommandKind,
    }

    #[allow(non_snake_case)]
    impl IClassFactory_Impl for Factory_Impl {
        fn CreateInstance(
            &self,
            outer: Ref<IUnknown>,
            riid: *const GUID,
            object: *mut *mut c_void,
        ) -> windows::core::Result<()> {
            if !outer.is_null() {
                return Err(windows::Win32::Foundation::CLASS_E_NOAGGREGATION.into());
            }
            if riid.is_null() || object.is_null() {
                return Err(E_INVALIDARG.into());
            }
            let command: IExplorerCommand = Command { kind: self.kind }.into();
            unsafe { command.query(riid, object) }.ok()
        }

        fn LockServer(&self, _lock: BOOL) -> windows::core::Result<()> {
            Ok(())
        }
    }

    /// COM entry point: hands out a class factory for the command with this CLSID.
    ///
    /// # Safety
    ///
    /// Called by COM with valid out-pointers; the caller owns the returned interface.
    #[unsafe(no_mangle)]
    pub unsafe extern "system" fn DllGetClassObject(
        clsid: *const GUID,
        riid: *const GUID,
        object: *mut *mut c_void,
    ) -> HRESULT {
        if object.is_null() {
            return E_POINTER;
        }
        unsafe { *object = null_mut() };
        if clsid.is_null() || riid.is_null() {
            return E_INVALIDARG;
        }
        let Some(spec) = COMMANDS
            .iter()
            .find(|spec| unsafe { *clsid } == GUID::from_u128(spec.guid))
        else {
            return HRESULT(0x8004_0111u32 as i32); // CLASS_E_CLASSNOTAVAILABLE
        };
        let factory: IClassFactory = Factory { kind: spec.kind }.into();
        unsafe { factory.query(riid, object) }
    }

    /// COM entry point: the DLL stays loaded for the life of the shell process.
    #[unsafe(no_mangle)]
    pub extern "system" fn DllCanUnloadNow() -> HRESULT {
        HRESULT(1) // S_FALSE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_archive_suffixes() {
        assert_eq!(archive_stem(Path::new("a.zip")), "a");
        assert_eq!(archive_stem(Path::new("a.7z")), "a");
        assert_eq!(archive_stem(Path::new("photos.tar.gz")), "photos");
        assert_eq!(archive_stem(Path::new("photos.tar.bz2")), "photos");
        assert_eq!(archive_stem(Path::new("photos.cpio.gz")), "photos");
        assert_eq!(archive_stem(Path::new("initrd.cpio.zst")), "initrd");
        assert_eq!(archive_stem(Path::new("photos.tgz")), "photos");
        assert_eq!(archive_stem(Path::new("backup.7z.001")), "backup");
        assert_eq!(archive_stem(Path::new("pkg.rpm")), "pkg");
        assert_eq!(archive_stem(Path::new("no-suffix")), "no-suffix");
    }

    #[test]
    fn recognizes_archive_extensions() {
        assert!(is_archive(Path::new("a.ZIP")));
        assert!(is_archive(Path::new("a.tar.gz")));
        assert!(is_archive(Path::new("a.iso")));
        assert!(is_archive(Path::new("a.rpm")));
        assert!(is_archive(Path::new("a.cpio")));
        assert!(is_archive(Path::new("a.cpio.gz")));
        assert!(is_archive(Path::new("a.ipa")));
        assert!(is_archive(Path::new("a.IPSW")));
        assert!(!is_archive(Path::new("a.txt")));
    }

    #[test]
    fn class_ids_are_unique_and_braced() {
        let mut ids: Vec<String> = COMMANDS.iter().map(|spec| clsid_text(spec.guid)).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), COMMANDS.len());
        assert!(
            ids.iter()
                .all(|id| id.starts_with('{') && id.ends_with('}'))
        );
    }
}
