//! Per-user installation: copy the programs into a stable folder and register the shell verbs.

use std::path::{Path, PathBuf};
use std::process::Command;

use airpack_core::{Error, Result};

fn names() -> (&'static str, &'static str) {
    if cfg!(windows) {
        ("airpack.exe", "airpack-app.exe")
    } else {
        ("airpack", "airpack-app")
    }
}

/// The folder AirPack is installed into. `AIRPACK_INSTALL_DIR` overrides it, for tests and
/// portable setups.
pub fn install_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("AIRPACK_INSTALL_DIR") {
        return Ok(PathBuf::from(dir));
    }
    #[cfg(windows)]
    {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .ok_or_else(|| Error::NotSupported("LOCALAPPDATA is not set".into()))?;
        Ok(base.join("Programs").join("AirPack"))
    }
    #[cfg(not(windows))]
    {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| Error::NotSupported("HOME is not set".into()))?;
        Ok(home.join(".local/share/airpack"))
    }
}

fn copy_executable(from: &Path, to: &Path) -> Result<()> {
    std::fs::copy(from, to).map_err(|e| Error::io(to, e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(to, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| Error::io(to, e))?;
    }
    Ok(())
}

/// Installs the running CLI and the GUI beside it, then registers the shell integration.
pub fn install() -> Result<PathBuf> {
    let (cli_name, gui_name) = names();
    let dir = install_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| Error::io(&dir, e))?;

    let cli = std::env::current_exe().map_err(|e| Error::io("<current executable>", e))?;
    let gui = if let Some(path) = std::env::var_os("AIRPACK_GUI_SOURCE") {
        PathBuf::from(path)
    } else {
        let sibling = cli.with_file_name(gui_name);
        if !sibling.exists() {
            return Err(Error::NotSupported(format!(
                "{} is not next to {}; set AIRPACK_GUI_SOURCE",
                gui_name,
                cli.display()
            )));
        }
        sibling
    };

    let target_cli = dir.join(cli_name);
    let target_gui = dir.join(gui_name);
    if !same_file(&cli, &target_cli) {
        copy_executable(&cli, &target_cli)?;
    }
    if !same_file(&gui, &target_gui) {
        copy_executable(&gui, &target_gui)?;
    }
    #[cfg(windows)]
    {
        let shell = cli.with_file_name("airpack_shell.dll");
        if shell.exists() {
            let target_shell = dir.join("airpack_shell.dll");
            if !same_file(&shell, &target_shell) {
                copy_executable(&shell, &target_shell)?;
            }
        }
    }

    let status = Command::new(&target_cli)
        .arg("integrate")
        .current_dir(&dir)
        .status()
        .map_err(|e| Error::io(&target_cli, e))?;
    if !status.success() {
        return Err(Error::NotSupported("shell integration failed".into()));
    }
    Ok(dir)
}

/// Removes the installation and its shell integration.
pub fn uninstall() -> Result<()> {
    let (cli_name, _) = names();
    let dir = install_dir()?;
    let installed_cli = dir.join(cli_name);
    let cli = if installed_cli.exists() {
        installed_cli
    } else {
        std::env::current_exe().map_err(|e| Error::io("<current executable>", e))?
    };
    let _ = Command::new(&cli).arg("unintegrate").status();

    if !dir.exists() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        std::fs::remove_dir_all(&dir).map_err(|e| Error::io(&dir, e))?;
    }
    #[cfg(windows)]
    {
        // The running CLI may live in this folder and cannot delete itself, so let cmd.exe
        // wait for the process to exit and remove the folder.
        let current = std::env::current_exe().ok();
        let inside = current
            .as_ref()
            .and_then(|p| p.parent())
            .is_some_and(|p| same_file(p, &dir));
        if inside {
            use std::os::windows::process::CommandExt;
            let script = format!(
                "ping -n 3 127.0.0.1 >nul & rmdir /s /q \"{}\"",
                dir.display()
            );
            let _ = Command::new("cmd")
                .args(["/C", &script])
                .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
                .spawn();
        } else {
            std::fs::remove_dir_all(&dir).map_err(|e| Error::io(&dir, e))?;
        }
    }
    Ok(())
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}
