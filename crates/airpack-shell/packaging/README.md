# Windows 11 top-level context menu

The DLL implements `IExplorerCommand`; the MSIX gives AirPack package identity and registers
the commands with `windows.comServer` and `windows.fileExplorerContextMenus`, so they appear in
the Windows 11 top-level menu rather than under "Show more options".

## Build on Windows

Requirements: Rust toolchain, Windows 10/11 SDK (`MakeAppx.exe`, `SignTool.exe`), and cargo on
`PATH`. The script finds the SDK tools under `Windows Kits\10\bin` when they are not on `PATH`.

```powershell
powershell -ExecutionPolicy Bypass -File crates\airpack-shell\packaging\build-msix.ps1 -Sign
```

That builds the release binaries, lays out the package, signs it with a self-signed
certificate, and prints the install command. In an elevated PowerShell, import
`out\AirPack.cer` into the local machine's Trusted People store, then run
`Add-AppxPackage out\AirPack.msix`:

```powershell
Import-Certificate -FilePath out\AirPack.cer -CertStoreLocation Cert:\LocalMachine\TrustedPeople
Add-AppxPackage out\AirPack.msix
```

Developer Mode can install an unsigned package with `Add-AppxPackage -AllowUnsigned`. Pass
`-OutDir <dir>` to write the outputs somewhere other than `out`.

The release workflow (`.github/workflows/release.yml`) runs this script with `-Sign` and publishes
the versioned `.msix` and `.cer`. The package version comes from `AppxManifest.xml`, which
`scripts/set-version.ps1` updates from the release tag (three numeric parts plus `.0`). For public
distribution, sign with a trusted code-signing certificate whose Subject matches the manifest's
`Publisher` instead of the self-signed certificate.

## What is registered

| Selection | Command | CLSID |
|---|---|---|
| Files (`*`) | 用 AirPack 解压到此处 | `6d3a7e2c-…-2e3f4a5b6c70` |
| Folders (`Directory`) | 添加到 7z 归档 | `7e4b8f3d-…-3f4a5b6c7d81` |

The commands run `airpack.exe` from the package folder without a console window. `GetState`
hides the extract command unless an archive is selected, and hides the add command unless one
folder is selected.

## Testing status

The COM DLL builds for `x86_64-pc-windows-gnu` and its `DllGetClassObject` / class factory /
`IExplorerCommand` path runs under Wine (`airpack-shell-probe`). The MSIX package itself must be
built and installed on Windows 11: Wine does not implement MSIX activation or the Windows 11
context menu, so this repository cannot verify the menu end to end on Linux.

The classic per-user registry verbs from `airpack integrate` remain available as a fallback.
