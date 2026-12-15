//! Loads the shell DLL and asks its class factory for the extract command. Used under Wine.

#[cfg(windows)]
fn main() {
    use std::ffi::c_void;
    use windows::Win32::System::Com::IClassFactory;
    use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    use windows::Win32::UI::Shell::IExplorerCommand;
    use windows::core::{GUID, Interface, PCWSTR};

    let path = std::env::args().nth(1).expect("path to airpack-shell.dll");
    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let module = LoadLibraryW(PCWSTR::from_raw(wide.as_ptr())).expect("load library");
        let function = GetProcAddress(module, windows::core::s!("DllGetClassObject"))
            .expect("DllGetClassObject");
        type GetClassObject = unsafe extern "system" fn(
            *const GUID,
            *const GUID,
            *mut *mut c_void,
        ) -> windows::core::HRESULT;
        let get_class_object: GetClassObject = std::mem::transmute(function);
        let mut factory = std::ptr::null_mut();
        let hr = get_class_object(
            &airpack_shell::win::EXTRACT_GUID,
            &IClassFactory::IID,
            &mut factory,
        );
        assert!(hr.is_ok(), "DllGetClassObject failed: {hr:?}");
        let factory = IClassFactory::from_raw(factory);
        let command: IExplorerCommand = factory.CreateInstance(None).expect("CreateInstance");
        let flags = command.GetFlags().expect("GetFlags");
        let canonical = command.GetCanonicalName().expect("GetCanonicalName");
        println!("flags={flags} canonical={canonical:?}");
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("the shell DLL is Windows-only");
}
