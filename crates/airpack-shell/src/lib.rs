//! Classic Windows Explorer context-menu commands for AirPack.
//!
//! The DLL implements `IExplorerCommand`: one parent command per shell item type exposes the
//! AirPack submenu through `EnumSubCommands`, and one child command handles each action.
//! `airpack integrate` registers the parent classes under the current user's
//! `Software\Classes` as `ExplorerCommandHandler` verbs on every file (`*`) and on directories.
//! These appear under Windows 11's "Show more options" menu, need no package identity, MSIX or
//! certificate, and can compute labels from the selected file (for example `解压到 "archive\"`).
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
    /// Add the selected folder to a `.7z` archive.
    Add7z,
    /// Add the selected folder to a `.zip` archive.
    AddZip,
    /// Open AirPack's compression panel with the selected files or folders.
    Compress,
}

/// Where a submenu is registered in the Explorer registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    /// Registered on all files (`*`).
    File,
    /// Registered on `Directory` (folders).
    Directory,
}

/// Title of the submenu that holds every AirPack command.
pub const MENU_TITLE: &str = "AirPack";

/// Static description of the submenu registered for one [`Scope`].
#[derive(Clone, Copy, Debug)]
pub struct MenuSpec {
    /// Which shell items the submenu is registered on.
    pub scope: Scope,
    /// Registry key name under `shell`.
    pub verb: &'static str,
    /// COM class id as a `u128` in `GUID::from_u128` order.
    pub guid: u128,
    /// Submenu title used as a fallback and in the registry.
    pub title: &'static str,
}

/// Every submenu the shell DLL implements.
pub const MENUS: &[MenuSpec] = &[
    MenuSpec {
        scope: Scope::File,
        verb: "AirPack",
        guid: 0x23273a81_8ecf_4365_9ff1_879d62a8ceb0,
        title: MENU_TITLE,
    },
    MenuSpec {
        scope: Scope::Directory,
        verb: "AirPack",
        guid: 0xa2351a77_cc42_4179_8f84_843cb531a573,
        title: MENU_TITLE,
    },
];

/// Looks up the submenu spec for `scope`.
pub fn menu(scope: Scope) -> &'static MenuSpec {
    MENUS
        .iter()
        .find(|menu| menu.scope == scope)
        .expect("every Scope has a menu")
}

/// Static description of one submenu command. `guid` is both the COM class id and the identity
/// returned by `IExplorerCommand::GetCanonicalName`.
#[derive(Clone, Copy, Debug)]
pub struct CommandSpec {
    /// Which action the command runs.
    pub kind: CommandKind,
    /// COM class id as a `u128` in `GUID::from_u128` order.
    pub guid: u128,
    /// Menu title used as a fallback and in the registry; the DLL may compute a dynamic title.
    pub title: &'static str,
}

/// Every command the shell DLL implements.
pub const COMMANDS: &[CommandSpec] = &[
    CommandSpec {
        kind: CommandKind::Open,
        guid: 0xd98085ce_41d0_4321_a8a4_448b759dc2a6,
        title: "用 AirPack 打开",
    },
    CommandSpec {
        kind: CommandKind::ExtractTo,
        guid: 0xa2ff4b70_63ba_4cf7_81f6_ffe54892c88e,
        title: "解压到...",
    },
    CommandSpec {
        kind: CommandKind::ExtractHere,
        guid: 0x6150667a_9b39_4784_b74b_c70041a49430,
        title: "解压到当前文件夹",
    },
    CommandSpec {
        kind: CommandKind::ExtractToNamed,
        guid: 0x966aed94_6685_4b3c_a571_bb4af4eca184,
        title: "解压到同名文件夹",
    },
    CommandSpec {
        kind: CommandKind::Add7z,
        guid: 0x8438c444_7dc1_46d7_a698_e2aad9a536fe,
        title: "添加到 7z 归档",
    },
    CommandSpec {
        kind: CommandKind::AddZip,
        guid: 0x5e96449d_981d_4246_ae56_395eecc4135e,
        title: "添加到 zip 归档",
    },
    CommandSpec {
        kind: CommandKind::Compress,
        guid: 0x9c1f5e2a_7b3d_4a6e_8f10_2d4c6b8e0a13,
        title: "添加到压缩文件…",
    },
];

/// Looks up the static spec for `kind`.
pub fn spec(kind: CommandKind) -> &'static CommandSpec {
    COMMANDS
        .iter()
        .find(|spec| spec.kind == kind)
        .expect("every CommandKind has a spec")
}

/// The 48-bit suffix identifying a release in its CLSIDs, packed from `YYYY.MMDD.N`.
pub fn version_bits(version: &str) -> u128 {
    let mut parts = version.split('.');
    let mut next = || {
        parts
            .next()
            .and_then(|part| part.trim().trim_start_matches('v').parse::<u128>().ok())
            .unwrap_or(0)
            & 0xffff
    };
    let year = next();
    let month_day = next();
    let sequence = next();
    (year << 32) | (month_day << 16) | sequence
}

/// A menu's CLSID for `version`: its fresh class id so Explorer does not reuse a loaded older
/// release after an update.
pub fn menu_guid_for(scope: Scope, version: &str) -> u128 {
    (menu(scope).guid & !0xffff_ffff_ffff) | version_bits(version)
}

/// A command's CLSID for `version`.
pub fn command_guid_for(kind: CommandKind, version: &str) -> u128 {
    (spec(kind).guid & !0xffff_ffff_ffff) | version_bits(version)
}

/// The current release's menu CLSID for `scope`.
pub fn menu_guid(scope: Scope) -> u128 {
    menu_guid_for(scope, env!("CARGO_PKG_VERSION"))
}

/// The current release's command CLSID for `kind`.
pub fn command_guid(kind: CommandKind) -> u128 {
    command_guid_for(kind, env!("CARGO_PKG_VERSION"))
}

/// The filename of the current release's shell extension DLL.
pub fn dll_name() -> String {
    dll_name_for(env!("CARGO_PKG_VERSION"))
}

/// The filename of `version`'s shell extension DLL.
pub fn dll_name_for(version: &str) -> String {
    format!("airpack_shell-{version}.dll")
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
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicIsize, Ordering};

    use windows::Win32::Foundation::{E_INVALIDARG, E_NOTIMPL, E_POINTER, HMODULE, S_FALSE, S_OK};
    use windows::Win32::System::Com::{
        CoTaskMemAlloc, CoTaskMemFree, IClassFactory, IClassFactory_Impl,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleExW};
    use windows::Win32::System::Threading::CREATE_NO_WINDOW;
    use windows::Win32::UI::Shell::{
        ECF_DEFAULT, ECF_HASSUBCOMMANDS, ECS_ENABLED, ECS_HIDDEN, IEnumExplorerCommand,
        IEnumExplorerCommand_Impl, IExplorerCommand, IShellItemArray, SIGDN_FILESYSPATH,
    };
    use windows::core::{BOOL, GUID, HRESULT, IUnknown, Interface, PCWSTR, PWSTR, Ref, implement};

    use super::{
        COMMANDS, CommandKind, MENUS, Scope, archive_stem, command_guid, is_archive, menu,
        menu_guid, spec,
    };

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

    fn enabled(kind: CommandKind, paths: &[PathBuf]) -> bool {
        let archives = paths.iter().filter(|path| is_archive(path)).count();
        match kind {
            CommandKind::Open | CommandKind::ExtractHere => archives > 0,
            CommandKind::ExtractTo | CommandKind::ExtractToNamed => {
                archives == 1 && paths.len() == 1
            }
            CommandKind::Add7z | CommandKind::AddZip | CommandKind::Compress => !paths.is_empty(),
        }
    }

    fn menu_enabled(array: Ref<IShellItemArray>) -> bool {
        let paths = paths_of(array);
        COMMANDS.iter().any(|spec| enabled(spec.kind, &paths))
    }

    /// Where a quick "add to archive" goes: next to the selected item, named after it, or
    /// after the shared folder for several items. A name that is one of the selected files is
    /// skipped so an archive is never asked to add itself.
    fn archive_destination(paths: &[PathBuf], suffix: &str) -> Option<PathBuf> {
        let first = paths.first()?;
        let parent = first.parent().filter(|path| !path.as_os_str().is_empty());
        let stem = if paths.len() == 1 {
            let is_dir = std::fs::metadata(first)
                .map(|meta| meta.is_dir())
                .unwrap_or(false);
            if is_dir {
                first.file_name()?.to_os_string()
            } else {
                first
                    .file_stem()
                    .or_else(|| first.file_name())
                    .map(|name| name.to_os_string())?
            }
        } else {
            parent
                .and_then(Path::file_name)
                .map(|name| name.to_os_string())
                .or_else(|| first.file_stem().map(|name| name.to_os_string()))
                .unwrap_or_else(|| std::ffi::OsString::from("archive"))
        };
        let mut index = 1u32;
        loop {
            let mut name = stem.clone();
            if index > 1 {
                name.push(format!(" ({index})"));
            }
            name.push(suffix);
            let candidate = parent
                .map(|parent| parent.join(&name))
                .unwrap_or_else(|| PathBuf::from(&name));
            if !paths.iter().any(|path| path == &candidate) {
                return Some(candidate);
            }
            index += 1;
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
            CommandKind::Add7z | CommandKind::AddZip => {
                let suffix = if kind == CommandKind::Add7z {
                    ".7z"
                } else {
                    ".zip"
                };
                if let Some(archive) = archive_destination(&paths, suffix) {
                    let mut args: Vec<std::ffi::OsString> =
                        vec![std::ffi::OsString::from("a"), archive.into_os_string()];
                    args.extend(paths.iter().map(|path| path.as_os_str().to_os_string()));
                    let args: Vec<&std::ffi::OsStr> =
                        args.iter().map(std::ffi::OsString::as_os_str).collect();
                    spawn_cli(&cli, &args);
                }
            }
            CommandKind::Compress => {
                let _ = std::process::Command::new(&gui)
                    .arg("--compress")
                    .args(&paths)
                    .spawn();
            }
        }
    }

    #[derive(Clone, Copy)]
    enum Role {
        Menu(Scope),
        Item(CommandKind),
    }

    /// Live COM objects in this DLL, so `DllCanUnloadNow` can let Explorer unload an old copy
    /// once the menu closes instead of pinning it for the life of the process.
    static LIVE_OBJECTS: AtomicIsize = AtomicIsize::new(0);

    struct Live;

    impl Live {
        fn new() -> Self {
            LIVE_OBJECTS.fetch_add(1, Ordering::SeqCst);
            Self
        }
    }

    impl Drop for Live {
        fn drop(&mut self) {
            LIVE_OBJECTS.fetch_sub(1, Ordering::SeqCst);
        }
    }

    #[implement(IExplorerCommand)]
    struct Command {
        role: Role,
        _live: Live,
    }

    impl Command {
        fn new(role: Role) -> Self {
            Self {
                role,
                _live: Live::new(),
            }
        }

        fn title(&self, items: Ref<IShellItemArray>) -> windows::core::Result<PWSTR> {
            match self.role {
                Role::Menu(scope) => dup(menu(scope).title),
                Role::Item(CommandKind::ExtractToNamed) => {
                    let archives = archives_of(items);
                    if let [path] = archives.as_slice() {
                        return dup(&format!("解压到 \"{}\\\"", archive_stem(path)));
                    }
                    dup(spec(CommandKind::ExtractToNamed).title)
                }
                Role::Item(kind) => dup(spec(kind).title),
            }
        }

        fn canonical_name(&self) -> u128 {
            match self.role {
                Role::Menu(scope) => menu_guid(scope),
                Role::Item(kind) => command_guid(kind),
            }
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
            Ok(GUID::from_u128(self.canonical_name()))
        }
        fn GetState(&self, items: Ref<IShellItemArray>, _slow: BOOL) -> windows::core::Result<u32> {
            let enabled = match self.role {
                Role::Menu(_) => menu_enabled(items),
                Role::Item(kind) => enabled(kind, &paths_of(items)),
            };
            Ok(if enabled {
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
            if let Role::Item(kind) = self.role {
                run(kind, items);
            }
            Ok(())
        }
        fn GetFlags(&self) -> windows::core::Result<u32> {
            Ok(match self.role {
                Role::Menu(_) => (ECF_DEFAULT.0 | ECF_HASSUBCOMMANDS.0) as u32,
                Role::Item(_) => ECF_DEFAULT.0 as u32,
            })
        }
        fn EnumSubCommands(&self) -> windows::core::Result<IEnumExplorerCommand> {
            match self.role {
                Role::Menu(_) => {
                    let kinds = COMMANDS.iter().map(|spec| spec.kind).collect();
                    Ok(SubCommands::new(kinds, 0).into())
                }
                Role::Item(_) => Err(E_NOTIMPL.into()),
            }
        }
    }

    #[implement(IEnumExplorerCommand)]
    struct SubCommands {
        kinds: Vec<CommandKind>,
        index: Mutex<usize>,
        _live: Live,
    }

    impl SubCommands {
        fn new(kinds: Vec<CommandKind>, index: usize) -> Self {
            Self {
                kinds,
                index: Mutex::new(index),
                _live: Live::new(),
            }
        }
    }

    #[allow(non_snake_case)]
    impl IEnumExplorerCommand_Impl for SubCommands_Impl {
        fn Next(
            &self,
            celt: u32,
            puicommand: *mut Option<IExplorerCommand>,
            pceltfetched: *mut u32,
        ) -> HRESULT {
            let mut index = self
                .index
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut fetched = 0;
            if !puicommand.is_null() {
                while fetched < celt {
                    let Some(&kind) = self.kinds.get(*index) else {
                        break;
                    };
                    let command: IExplorerCommand = Command::new(Role::Item(kind)).into();
                    unsafe { puicommand.add(fetched as usize).write(Some(command)) };
                    *index += 1;
                    fetched += 1;
                }
            }
            if !pceltfetched.is_null() {
                unsafe { *pceltfetched = fetched };
            }
            if fetched == celt { S_OK } else { S_FALSE }
        }

        fn Skip(&self, celt: u32) -> windows::core::Result<()> {
            let mut index = self
                .index
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *index = (*index).saturating_add(celt as usize).min(self.kinds.len());
            Ok(())
        }

        fn Reset(&self) -> windows::core::Result<()> {
            *self
                .index
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = 0;
            Ok(())
        }

        fn Clone(&self) -> windows::core::Result<IEnumExplorerCommand> {
            let index = *self
                .index
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            Ok(SubCommands::new(self.kinds.clone(), index).into())
        }
    }

    #[implement(IClassFactory)]
    struct Factory {
        role: Role,
        _live: Live,
    }

    impl Factory {
        fn new(role: Role) -> Self {
            Self {
                role,
                _live: Live::new(),
            }
        }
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
            let command: IExplorerCommand = Command::new(self.role).into();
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
        let role = MENUS
            .iter()
            .find(|menu| unsafe { *clsid } == GUID::from_u128(menu_guid(menu.scope)))
            .map(|menu| Role::Menu(menu.scope))
            .or_else(|| {
                COMMANDS
                    .iter()
                    .find(|spec| unsafe { *clsid } == GUID::from_u128(command_guid(spec.kind)))
                    .map(|spec| Role::Item(spec.kind))
            });
        let Some(role) = role else {
            return HRESULT(0x8004_0111u32 as i32); // CLASS_E_CLASSNOTAVAILABLE
        };
        let factory: IClassFactory = Factory::new(role).into();
        unsafe { factory.query(riid, object) }
    }

    /// COM entry point: the DLL can unload when no command objects are alive.
    #[unsafe(no_mangle)]
    pub extern "system" fn DllCanUnloadNow() -> HRESULT {
        if LIVE_OBJECTS.load(Ordering::SeqCst) == 0 {
            S_OK
        } else {
            S_FALSE
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn text(value: PWSTR) -> String {
            let text = String::from_utf16_lossy(unsafe { value.as_wide() });
            unsafe { CoTaskMemFree(Some(value.0 as *const c_void)) };
            text
        }

        fn title(command: &IExplorerCommand) -> String {
            text(unsafe { command.GetTitle(None) }.unwrap())
        }

        fn children(command: &IExplorerCommand) -> Vec<IExplorerCommand> {
            let flags = unsafe { command.GetFlags() }.unwrap();
            assert_eq!(
                flags & ECF_HASSUBCOMMANDS.0 as u32,
                ECF_HASSUBCOMMANDS.0 as u32
            );
            let enumerator = unsafe { command.EnumSubCommands() }.unwrap();
            let mut out = Vec::new();
            loop {
                let mut batch = [None, None, None];
                let mut fetched = 0;
                let hr = unsafe { enumerator.Next(&mut batch, Some(&mut fetched)) };
                assert!(hr == S_OK || hr == S_FALSE);
                for item in batch.into_iter().take(fetched as usize) {
                    out.push(item.expect("fetched command"));
                }
                if fetched < 3 {
                    break;
                }
            }
            out
        }

        #[test]
        fn file_menu_lists_every_command() {
            let command: IExplorerCommand = Command::new(Role::Menu(Scope::File)).into();
            assert_eq!(title(&command), crate::MENU_TITLE);
            assert_eq!(
                unsafe { command.GetCanonicalName() }.unwrap(),
                GUID::from_u128(menu_guid(Scope::File))
            );
            let items = children(&command);
            let titles: Vec<String> = items.iter().map(title).collect();
            assert_eq!(
                titles,
                [
                    "用 AirPack 打开",
                    "解压到...",
                    "解压到当前文件夹",
                    "解压到同名文件夹",
                    "添加到 7z 归档",
                    "添加到 zip 归档",
                    "添加到压缩文件…",
                ]
            );
            let names: Vec<GUID> = items
                .iter()
                .map(|item| unsafe { item.GetCanonicalName() }.unwrap())
                .collect();
            assert_eq!(
                names,
                [
                    GUID::from_u128(command_guid(CommandKind::Open)),
                    GUID::from_u128(command_guid(CommandKind::ExtractTo)),
                    GUID::from_u128(command_guid(CommandKind::ExtractHere)),
                    GUID::from_u128(command_guid(CommandKind::ExtractToNamed)),
                    GUID::from_u128(command_guid(CommandKind::Add7z)),
                    GUID::from_u128(command_guid(CommandKind::AddZip)),
                    GUID::from_u128(command_guid(CommandKind::Compress)),
                ]
            );
            for item in &items {
                assert_eq!(unsafe { item.GetFlags() }.unwrap(), ECF_DEFAULT.0 as u32);
                assert!(unsafe { item.EnumSubCommands() }.is_err());
            }
        }

        #[test]
        fn directory_menu_lists_the_same_commands() {
            let command: IExplorerCommand = Command::new(Role::Menu(Scope::Directory)).into();
            assert_eq!(title(&command), crate::MENU_TITLE);
            let items = children(&command);
            let titles: Vec<String> = items.iter().map(title).collect();
            assert_eq!(titles.len(), COMMANDS.len());
            assert!(titles.contains(&"添加到压缩文件…".to_string()));
        }

        #[test]
        fn files_offer_archive_and_compression_commands() {
            let exe = vec![PathBuf::from(r"C:\dir\app.exe")];
            assert!(enabled(CommandKind::Add7z, &exe));
            assert!(enabled(CommandKind::AddZip, &exe));
            assert!(enabled(CommandKind::Compress, &exe));
            assert!(!enabled(CommandKind::Open, &exe));
            assert!(!enabled(CommandKind::ExtractTo, &exe));
            let dest = archive_destination(&exe, ".7z").unwrap();
            assert!(dest.ends_with("app.7z"), "{}", dest.display());

            let archive = vec![PathBuf::from(r"C:\dir\a.zip")];
            assert!(enabled(CommandKind::Open, &archive));
            assert!(enabled(CommandKind::ExtractTo, &archive));
            let dest = archive_destination(&archive, ".7z").unwrap();
            assert!(dest.ends_with("a.7z"), "{}", dest.display());
        }

        #[test]
        fn enumerator_can_skip_copy_and_reset() {
            let command: IExplorerCommand = Command::new(Role::Menu(Scope::File)).into();
            let enumerator = unsafe { command.EnumSubCommands() }.unwrap();
            let mut first = [None];
            assert_eq!(unsafe { enumerator.Next(&mut first, None) }, S_OK);
            unsafe { enumerator.Skip(1) }.unwrap();
            let copy = unsafe { enumerator.Clone() }.unwrap();
            let mut third = [None];
            assert_eq!(unsafe { copy.Next(&mut third, None) }, S_OK);
            unsafe { enumerator.Reset() }.unwrap();
            let mut again = [None];
            assert_eq!(unsafe { enumerator.Next(&mut again, None) }, S_OK);
            assert_eq!(
                unsafe { third[0].as_ref().unwrap().GetTitle(None) }
                    .map(text)
                    .unwrap(),
                "解压到当前文件夹"
            );
            assert_eq!(
                unsafe { again[0].as_ref().unwrap().GetTitle(None) }
                    .map(text)
                    .unwrap(),
                "用 AirPack 打开"
            );
        }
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
        let mut ids: Vec<String> = MENUS
            .iter()
            .map(|menu| clsid_text(menu_guid(menu.scope)))
            .chain(
                COMMANDS
                    .iter()
                    .map(|spec| clsid_text(command_guid(spec.kind))),
            )
            .collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), MENUS.len() + COMMANDS.len());
        assert!(
            ids.iter()
                .all(|id| id.starts_with('{') && id.ends_with('}'))
        );
    }

    #[test]
    fn menus_cover_every_scope() {
        for scope in [Scope::File, Scope::Directory] {
            assert_eq!(menu(scope).scope, scope);
        }
        assert!(
            COMMANDS
                .iter()
                .any(|spec| spec.kind == CommandKind::Compress)
        );
    }

    #[test]
    fn release_version_changes_class_ids_and_dll_name() {
        let bits = version_bits("2026.1218.7");
        assert_eq!(bits, (2026 << 32) | (1218 << 16) | 7);
        assert_ne!(
            menu_guid_for(Scope::File, "2026.1218.6"),
            menu_guid_for(Scope::File, "2026.1218.7")
        );
        assert_ne!(
            command_guid_for(CommandKind::Compress, "2026.1218.6"),
            command_guid_for(CommandKind::Compress, "2026.1218.7")
        );
        assert_eq!(dll_name_for("2026.1218.7"), "airpack_shell-2026.1218.7.dll");
    }
}
