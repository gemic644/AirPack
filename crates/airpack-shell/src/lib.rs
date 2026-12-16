//! Windows 11 Explorer context-menu commands.
//!
//! The DLL implements `IExplorerCommand` twice: one class extracts selected archives in place,
//! the other adds a selected folder to a 7z archive. The MSIX manifest (see `packaging/`)
//! registers both classes as surrogate COM servers and associates them with `*` and
//! `Directory` shell items, which puts them in the Windows 11 top-level menu.
//!
//! Nothing here runs on other platforms.

/// CLSID of the "extract here" command, as text for the manifest and scripts.
pub const EXTRACT_CLSID: &str = "6d3a7e2c-6f4b-4b7a-9c1d-2e3f4a5b6c70";
/// CLSID of the "add to 7z" command, as text for the manifest and scripts.
pub const ADD_CLSID: &str = "7e4b8f3d-7a5c-4c8b-ad2e-3f4a5b6c7d81";

#[cfg(windows)]
pub mod win {
    //! The Windows implementation.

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

    use super::{ADD_CLSID, EXTRACT_CLSID};

    const EXTRACT: GUID = GUID::from_u128(0x6d3a7e2c_6f4b_4b7a_9c1d_2e3f4a5b6c70);
    const ADD: GUID = GUID::from_u128(0x7e4b8f3d_7a5c_4c8b_ad2e_3f4a5b6c7d81);

    const ARCHIVE_SUFFIXES: &[&str] = &[
        "7z", "zip", "ipa", "ipsw", "rar", "tar", "gz", "tgz", "bz2", "tbz2", "tbz", "xz", "txz",
        "zst", "tzst", "cpio", "rpm", "iso", "cab",
    ];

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

    fn is_archive(path: &Path) -> bool {
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| ARCHIVE_SUFFIXES.contains(&e.to_ascii_lowercase().as_str()))
            .unwrap_or(false)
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

    fn enabled(kind: u8, array: Ref<IShellItemArray>) -> bool {
        let paths = paths_of(array);
        if kind == 0 {
            paths.iter().any(|p| is_archive(p))
        } else {
            paths.len() == 1 && paths[0].is_dir()
        }
    }

    fn run(kind: u8, array: Ref<IShellItemArray>) {
        let paths = paths_of(array);
        let cli = install_dir().join("airpack.exe");
        if kind == 0 {
            for path in paths.iter().filter(|p| is_archive(p)) {
                let _ = std::process::Command::new(&cli)
                    .arg("x")
                    .arg(path)
                    .creation_flags(CREATE_NO_WINDOW.0)
                    .spawn();
            }
        } else if let [dir] = paths.as_slice()
            && dir.is_dir()
        {
            let mut archive = dir.as_os_str().to_owned();
            archive.push(".7z");
            let _ = std::process::Command::new(&cli)
                .arg("a")
                .arg(&archive)
                .arg(dir)
                .creation_flags(CREATE_NO_WINDOW.0)
                .spawn();
        }
    }

    #[implement(IExplorerCommand)]
    struct ExtractCommand;
    #[implement(IExplorerCommand)]
    struct AddCommand;

    macro_rules! command_impl {
        ($name:ident, $impl:ident, $kind:literal, $title:literal) => {
            impl $name {
                fn title() -> windows::core::Result<PWSTR> {
                    dup($title)
                }
                fn state(array: Ref<IShellItemArray>) -> windows::core::Result<u32> {
                    Ok(if enabled($kind, array) {
                        ECS_ENABLED.0 as u32
                    } else {
                        ECS_HIDDEN.0 as u32
                    })
                }
                fn invoke(array: Ref<IShellItemArray>) -> windows::core::Result<()> {
                    run($kind, array);
                    Ok(())
                }
            }

            #[allow(non_snake_case)]
            impl windows::Win32::UI::Shell::IExplorerCommand_Impl for $impl {
                fn GetTitle(&self, _items: Ref<IShellItemArray>) -> windows::core::Result<PWSTR> {
                    $name::title()
                }
                fn GetIcon(&self, _items: Ref<IShellItemArray>) -> windows::core::Result<PWSTR> {
                    dup(&install_dir().join("airpack-app.exe").display().to_string())
                }
                fn GetToolTip(&self, _items: Ref<IShellItemArray>) -> windows::core::Result<PWSTR> {
                    Err(E_NOTIMPL.into())
                }
                fn GetCanonicalName(&self) -> windows::core::Result<GUID> {
                    Ok(GUID::zeroed())
                }
                fn GetState(
                    &self,
                    items: Ref<IShellItemArray>,
                    _slow: BOOL,
                ) -> windows::core::Result<u32> {
                    $name::state(items)
                }
                fn Invoke(
                    &self,
                    items: Ref<IShellItemArray>,
                    _ctx: Ref<windows::Win32::System::Com::IBindCtx>,
                ) -> windows::core::Result<()> {
                    $name::invoke(items)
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
        };
    }

    command_impl!(
        ExtractCommand,
        ExtractCommand_Impl,
        0,
        "用 AirPack 解压到此处"
    );
    command_impl!(AddCommand, AddCommand_Impl, 1, "添加到 7z 归档");

    #[implement(IClassFactory)]
    struct Factory {
        kind: u8,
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
            let command: IExplorerCommand = if self.kind == 0 {
                ExtractCommand.into()
            } else {
                AddCommand.into()
            };
            unsafe { command.query(riid, object) }.ok()
        }

        fn LockServer(&self, _lock: BOOL) -> windows::core::Result<()> {
            Ok(())
        }
    }

    /// COM entry point: hands out a class factory for either command.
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
        let kind = if unsafe { *clsid } == EXTRACT {
            0
        } else if unsafe { *clsid } == ADD {
            1
        } else {
            return HRESULT(0x8004_0111u32 as i32); // CLASS_E_CLASSNOTAVAILABLE
        };
        let factory: IClassFactory = Factory { kind }.into();
        unsafe { factory.query(riid, object) }
    }

    /// COM entry point: the DLL stays loaded for the life of the shell process.
    #[unsafe(no_mangle)]
    pub extern "system" fn DllCanUnloadNow() -> HRESULT {
        HRESULT(1) // S_FALSE
    }

    /// The CLSID GUIDs, for the probe and tests.
    pub const EXTRACT_GUID: GUID = EXTRACT;
    /// The "add to 7z" CLSID GUID.
    pub const ADD_GUID: GUID = ADD;
    /// The CLSID strings, for the manifest.
    pub const EXTRACT_TEXT: &str = EXTRACT_CLSID;
    /// The "add to 7z" CLSID string.
    pub const ADD_TEXT: &str = ADD_CLSID;
}
